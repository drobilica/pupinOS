use crate::imager::{Password, Settings, valid_hostname, valid_regdom, valid_timezone, valid_user_name};

#[derive(Debug, PartialEq)]
pub enum Action {
    Write { path: String, content: String, mode: u32 },
    Symlink { target: String, path: String },
    Run(Vec<String>),
    Critical(Vec<String>),
    RunInput(Vec<String>, String),
}

pub struct Context<'a> {
    pub default_user: &'a str,
    pub hosts: &'a str,
    pub zoneinfo_exists: &'a dyn Fn(&str) -> bool,
    pub user_exists: &'a dyn Fn(&str) -> bool,
    pub group_exists: &'a dyn Fn(&str) -> bool,
    pub locale_supported: &'a dyn Fn(&str) -> bool,
    pub uuid: &'a mut dyn FnMut() -> String,
}

fn run(args: &[&str]) -> Action {
    Action::Run(args.iter().map(|s| s.to_string()).collect())
}

fn critical(args: &[&str]) -> Action {
    Action::Critical(args.iter().map(|s| s.to_string()).collect())
}

fn keyfile_name(ssid: &str) -> String {
    let safe: String = ssid
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    format!("{safe}.nmconnection")
}

fn keyfile_value(v: &str) -> String {
    let mut out = String::new();
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            ';' => out.push_str("\\;"),
            _ => out.push(c),
        }
    }
    out
}

pub fn hosts_with(hosts: &str, hostname: &str) -> String {
    let mut out: Vec<String> = hosts
        .lines()
        .filter(|l| !l.trim_start().starts_with("127.0.1.1"))
        .map(str::to_string)
        .collect();
    let at = out.iter().position(|l| l.trim_start().starts_with("127.0.0.1")).map_or(0, |i| i + 1);
    out.insert(at, format!("127.0.1.1\t{hostname}"));
    out.join("\n") + "\n"
}

pub fn build(s: &Settings, ctx: &mut Context) -> (Vec<Action>, Vec<String>) {
    let mut a = Vec::new();
    let mut skipped = Vec::new();

    if let Some(h) = &s.hostname {
        if valid_hostname(h) {
            a.push(Action::Write { path: "/etc/hostname".into(), content: format!("{h}\n"), mode: 0o644 });
            a.push(Action::Write { path: "/etc/hosts".into(), content: hosts_with(ctx.hosts, h), mode: 0o644 });
            a.push(run(&["sysctl", "-q", &format!("kernel.hostname={h}")]));
        } else {
            skipped.push(format!("hostname {h:?}"));
        }
    }

    if let Some(tz) = &s.timezone {
        if valid_timezone(tz) && (ctx.zoneinfo_exists)(tz) {
            a.push(Action::Symlink { target: format!("/usr/share/zoneinfo/{tz}"), path: "/etc/localtime".into() });
            a.push(Action::Write { path: "/etc/timezone".into(), content: format!("{tz}\n"), mode: 0o644 });
        } else {
            skipped.push(format!("timezone {tz:?}"));
        }
    }

    if let Some(loc) = &s.locale {
        let loc = if loc.contains('.') { loc.clone() } else { format!("{loc}.UTF-8") };
        if (ctx.locale_supported)(&loc) {
            a.push(Action::Write { path: "/etc/locale.gen".into(), content: format!("{loc} UTF-8\n"), mode: 0o644 });
            a.push(run(&["locale-gen"]));
            a.push(Action::Write { path: "/etc/locale.conf".into(), content: format!("LANG={loc}\n"), mode: 0o644 });
        } else {
            skipped.push(format!("locale {loc:?}"));
        }
    }

    let mut user = ctx.default_user.to_string();
    if let Some(u) = &s.user {
        if let Some(name) = u.name.as_ref().filter(|n| *n != ctx.default_user) {
            let old = ctx.default_user;
            let renamed = !(ctx.user_exists)(old) && (ctx.user_exists)(name);
            if !valid_user_name(name) {
                skipped.push(format!("user name {name:?}"));
            } else if !renamed && ((ctx.user_exists)(name) || (ctx.group_exists)(name)) {
                skipped.push(format!("user name {name:?} (already taken)"));
            } else {
                if !renamed {
                    a.push(critical(&["usermod", "-l", name, "-d", &format!("/home/{name}"), "-m", old]));
                    a.push(critical(&["groupmod", "-n", name, old]));
                }
                a.push(Action::Write {
                    path: "/etc/sudoers.d/010_pupinos-nopasswd".into(),
                    content: format!("{name} ALL=(ALL) NOPASSWD: ALL\n"),
                    mode: 0o440,
                });
                a.push(run(&["rm", "-f", "/etc/sudoers.d/010_rpi-nopasswd", &format!("/var/lib/systemd/linger/{old}")]));
                a.push(run(&["touch", &format!("/var/lib/systemd/linger/{name}")]));
                user = name.clone();
            }
        }
        match &u.password {
            Some(Password::Hash(h) | Password::Plain(h)) if !u.lock_passwd && h.contains(['\n', '\r']) => {
                skipped.push("password (contains a line break)".into())
            }
            Some(Password::Hash(h)) if !u.lock_passwd && h.contains(':') => skipped.push("password hash".into()),
            Some(Password::Hash(h)) if !u.lock_passwd => {
                a.push(Action::RunInput(vec!["chpasswd".into(), "-e".into()], format!("{user}:{h}\n")))
            }
            Some(Password::Plain(p)) if !u.lock_passwd => {
                a.push(Action::RunInput(vec!["chpasswd".into()], format!("{user}:{p}\n")))
            }
            _ => {}
        }
        if !u.keys.is_empty() {
            let home = format!("/home/{user}");
            a.push(run(&["install", "-d", "-m", "700", "-o", &user, "-g", &user, &format!("{home}/.ssh")]));
            a.push(Action::Write {
                path: format!("{home}/.ssh/authorized_keys"),
                content: u.keys.join("\n") + "\n",
                mode: 0o600,
            });
            a.push(run(&["chown", &format!("{user}:{user}"), &format!("{home}/.ssh/authorized_keys")]));
        }
    }

    if s.enable_ssh {
        if !s.ssh_pwauth {
            a.push(Action::Write {
                path: "/etc/ssh/sshd_config.d/10-pupinos.conf".into(),
                content: "PasswordAuthentication no\nKbdInteractiveAuthentication no\n".into(),
                mode: 0o644,
            });
        }
        a.push(run(&["systemctl", "enable", "ssh.service"]));
        a.push(run(&["systemctl", "start", "--no-block", "ssh.service"]));
    }

    for w in &s.wifi {
        let mut c = format!(
            "[connection]\nid={id}\nuuid={uuid}\ntype=wifi\nautoconnect=true\n\n[wifi]\nmode=infrastructure\nssid={id}\n",
            id = keyfile_value(&w.ssid),
            uuid = (ctx.uuid)(),
        );
        if w.hidden {
            c.push_str("hidden=true\n");
        }
        if let Some(p) = &w.password {
            c.push_str(&format!("\n[wifi-security]\nkey-mgmt=wpa-psk\npsk={}\n", keyfile_value(p)));
        }
        c.push_str("\n[ipv4]\nmethod=auto\n\n[ipv6]\nmethod=auto\n");
        a.push(Action::Write {
            path: format!("/etc/NetworkManager/system-connections/{}", keyfile_name(&w.ssid)),
            content: c,
            mode: 0o600,
        });
    }

    if let Some(r) = &s.regdom {
        if valid_regdom(r) {
            a.push(Action::Write {
                path: "/etc/modprobe.d/cfg80211-regdom.conf".into(),
                content: format!("options cfg80211 ieee80211_regdom={r}\n"),
                mode: 0o644,
            });
            a.push(run(&["iw", "reg", "set", r]));
        } else {
            skipped.push(format!("Wi-Fi country {r:?}"));
        }
    }

    (a, skipped)
}
