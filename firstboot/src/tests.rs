use crate::imager::{Password, User, Wifi, parse};
use crate::plan::{Action, Context, build, hosts_with};

const USER_DATA: &str = r#"#cloud-config
manage_resolv_conf: false

hostname: my-zero
manage_etc_hosts: true
packages:
- avahi-daemon
apt:
  preserve_sources_list: true
timezone: Europe/Berlin
keyboard:
  model: pc105
  layout: "us"
user:
  name: alice
  shell: /bin/bash
  lock_passwd: false
  passwd: $5$salt$hashhashhash
ssh_pwauth: true
runcmd:
  - [ systemctl, enable, --now, ssh ]
"#;

const NETWORK: &str = r#"network:
  version: 2
  ethernets:
    eth0:
      dhcp4: true
      optional: true
  wifis:
    wlan0:
      dhcp4: true
      regulatory-domain: "de"
      access-points:
        "Home Net;5G":
          password: "s3cret pass"
      optional: true
"#;

const KEYS_ONLY: &str = r#"#cloud-config
hostname: k
users:
  - name: bob
    lock_passwd: true
    ssh_authorized_keys:
      - ssh-ed25519 AAAAkey bob@pc
"#;

fn ctx_run<F: FnOnce(&mut Context)>(f: F) {
    let zone = |tz: &str| tz == "Europe/Berlin";
    let locale = |l: &str| l == "de_DE.UTF-8";
    let mut uuid = || "11111111-2222-4333-8444-555555555555".to_string();
    let users = |n: &str| ["root", "pupin", "avahi"].contains(&n);
    let groups = |n: &str| ["root", "pupin", "audio"].contains(&n);
    let mut ctx = Context {
        default_user: "pupin",
        hosts: "127.0.0.1\tlocalhost\n127.0.1.1\tpupin-zero\n::1\tip6-localhost\n",
        zoneinfo_exists: &zone,
        user_exists: &users,
        group_exists: &groups,
        locale_supported: &locale,
        uuid: &mut uuid,
    };
    f(&mut ctx)
}

#[test]
fn parses_imager_files() {
    let s = parse(USER_DATA, Some(NETWORK)).unwrap();
    assert_eq!(s.hostname.as_deref(), Some("my-zero"));
    assert_eq!(s.timezone.as_deref(), Some("Europe/Berlin"));
    assert_eq!(
        s.user,
        Some(User {
            name: Some("alice".into()),
            password: Some(Password::Hash("$5$salt$hashhashhash".into())),
            lock_passwd: false,
            keys: vec![],
        })
    );
    assert!(s.ssh_pwauth);
    assert!(s.enable_ssh);
    assert_eq!(s.regdom.as_deref(), Some("DE"));
    assert_eq!(s.wifi, vec![Wifi { ssid: "Home Net;5G".into(), password: Some("s3cret pass".into()), hidden: false }]);
}

#[test]
fn keys_only_user_list() {
    let s = parse(KEYS_ONLY, None).unwrap();
    let u = s.user.as_ref().unwrap();
    assert_eq!(u.name.as_deref(), Some("bob"));
    assert!(u.lock_passwd);
    assert_eq!(u.keys, vec!["ssh-ed25519 AAAAkey bob@pc".to_string()]);
    assert!(s.enable_ssh);
    assert!(!s.ssh_pwauth);
}

#[test]
fn no_ssh_without_credentials() {
    let s = parse("#cloud-config\nhostname: x\n", None).unwrap();
    assert!(!s.enable_ssh);
    assert!(s.user.is_none());
}

#[test]
fn locked_password_does_not_enable_ssh() {
    let s = parse("#cloud-config\nssh_pwauth: true\nuser:\n  name: carl\n  passwd: $5$x\n", None).unwrap();
    assert!(!s.enable_ssh);
}

#[test]
fn plan_renames_user_and_sets_everything() {
    let s = parse(USER_DATA, Some(NETWORK)).unwrap();
    ctx_run(|ctx| {
        let (a, skipped) = build(&s, ctx);
        assert!(skipped.is_empty(), "{skipped:?}");
        let has_run = |cmd: &[&str]| a.iter().any(|x| matches!(x, Action::Run(v) | Action::Critical(v) if v == &cmd.iter().map(|s| s.to_string()).collect::<Vec<_>>()));
        assert!(has_run(&["usermod", "-l", "alice", "-d", "/home/alice", "-m", "pupin"]));
        assert!(has_run(&["groupmod", "-n", "alice", "pupin"]));
        assert!(has_run(&["systemctl", "enable", "ssh.service"]));
        assert!(a.contains(&Action::RunInput(vec!["chpasswd".into(), "-e".into()], "alice:$5$salt$hashhashhash\n".into())));
        assert!(a.contains(&Action::Symlink { target: "/usr/share/zoneinfo/Europe/Berlin".into(), path: "/etc/localtime".into() }));
        assert!(!a.iter().any(|x| matches!(x, Action::Write { path, .. } if path == "/etc/ssh/sshd_config.d/10-pupinos.conf")));
        let wifi = a.iter().find_map(|x| match x {
            Action::Write { path, content, mode } if path.starts_with("/etc/NetworkManager/") => Some((path, content, *mode)),
            _ => None,
        });
        let (path, content, mode) = wifi.unwrap();
        assert_eq!(path, "/etc/NetworkManager/system-connections/Home_Net_5G.nmconnection");
        assert_eq!(mode, 0o600);
        assert!(content.contains("ssid=Home Net\\;5G\n"));
        assert!(content.contains("psk=s3cret pass\n"));
        assert!(a.contains(&Action::Write {
            path: "/etc/modprobe.d/cfg80211-regdom.conf".into(),
            content: "options cfg80211 ieee80211_regdom=DE\n".into(),
            mode: 0o644,
        }));
    });
}

#[test]
fn keys_only_disables_password_login() {
    let s = parse(KEYS_ONLY, None).unwrap();
    ctx_run(|ctx| {
        let (a, _) = build(&s, ctx);
        assert!(a.iter().any(|x| matches!(x, Action::Write { path, content, .. }
            if path == "/etc/ssh/sshd_config.d/10-pupinos.conf" && content.contains("PasswordAuthentication no"))));
        assert!(a.iter().any(|x| matches!(x, Action::Write { path, mode: 0o600, .. } if path == "/home/bob/.ssh/authorized_keys")));
        assert!(!a.iter().any(|x| matches!(x, Action::RunInput(..))));
    });
}

#[test]
fn rejects_bad_values() {
    let s = parse(
        "#cloud-config\nhostname: bad_host!\ntimezone: ../../etc/passwd\nlocale: xx_XX\nuser:\n  name: Root Toor\n",
        Some("network:\n  wifis:\n    wlan0:\n      regulatory-domain: XYZ\n"),
    )
    .unwrap();
    ctx_run(|ctx| {
        let (a, skipped) = build(&s, ctx);
        assert_eq!(skipped.len(), 5, "{skipped:?}");
        assert!(a.is_empty(), "{a:?}");
    });
}

#[test]
fn hosts_line_replaced() {
    let h = hosts_with("127.0.0.1\tlocalhost\n127.0.1.1\told\n::1\tx\n", "new");
    assert_eq!(h, "127.0.0.1\tlocalhost\n127.0.1.1\tnew\n::1\tx\n");
    let h = hosts_with("127.0.0.1 localhost\n", "n");
    assert_eq!(h, "127.0.0.1 localhost\n127.0.1.1\tn\n");
}

#[test]
fn empty_and_malformed() {
    assert!(parse("", None).unwrap().user.is_none());
    assert!(parse("user: [unclosed", None).is_err());
}

#[test]
fn taken_names_are_not_used() {
    for name in ["root", "avahi", "audio"] {
        let s = parse(&format!("#cloud-config\nuser:\n  name: {name}\n  lock_passwd: false\n  passwd: $5$x$y\n"), None).unwrap();
        ctx_run(|ctx| {
            let (a, skipped) = build(&s, ctx);
            assert_eq!(skipped.len(), 1, "{name}: {skipped:?}");
            assert!(!a.iter().any(|x| matches!(x, Action::Critical(_))), "{name}");
            assert!(!a.iter().any(|x| matches!(x, Action::Write { path, .. } if path.starts_with("/etc/sudoers.d"))), "{name}");
            assert!(a.contains(&Action::RunInput(vec!["chpasswd".into(), "-e".into()], "pupin:$5$x$y\n".into())), "{name}");
        });
    }
}

#[test]
fn rerun_after_rename_keeps_new_user() {
    let s = parse(USER_DATA, None).unwrap();
    let zone = |_: &str| true;
    let locale = |_: &str| false;
    let users = |n: &str| n == "alice";
    let groups = |n: &str| n == "alice";
    let mut uuid = || String::new();
    let mut ctx = Context {
        default_user: "pupin",
        hosts: "",
        zoneinfo_exists: &zone,
        user_exists: &users,
        group_exists: &groups,
        locale_supported: &locale,
        uuid: &mut uuid,
    };
    let (a, skipped) = build(&s, &mut ctx);
    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(!a.iter().any(|x| matches!(x, Action::Critical(_))));
    assert!(a.contains(&Action::RunInput(vec!["chpasswd".into(), "-e".into()], "alice:$5$salt$hashhashhash\n".into())));
}

#[test]
fn multiline_password_rejected() {
    let s = parse("#cloud-config\nuser:\n  name: pupin\n  lock_passwd: false\n  plain_text_passwd: \"a\\nroot:x\"\n", None).unwrap();
    ctx_run(|ctx| {
        let (a, skipped) = build(&s, ctx);
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert!(!a.iter().any(|x| matches!(x, Action::RunInput(..))));
    });
}

#[test]
fn hostname_set_without_hostname_binary() {
    let s = parse("#cloud-config\nhostname: box\n", None).unwrap();
    ctx_run(|ctx| {
        let (a, _) = build(&s, ctx);
        assert!(a.contains(&Action::Run(vec!["sysctl".into(), "-q".into(), "kernel.hostname=box".into()])));
    });
}
