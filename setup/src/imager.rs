use yaml_rust2::{Yaml, YamlLoader};

#[derive(Debug, Default, PartialEq)]
pub struct Settings {
    pub hostname: Option<String>,
    pub timezone: Option<String>,
    pub locale: Option<String>,
    pub user: Option<User>,
    pub ssh_pwauth: bool,
    pub enable_ssh: bool,
    pub wifi: Vec<Wifi>,
    pub regdom: Option<String>,
}

#[derive(Debug, Default, PartialEq)]
pub struct User {
    pub name: Option<String>,
    pub password: Option<Password>,
    pub lock_passwd: bool,
    pub keys: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub enum Password {
    Hash(String),
    Plain(String),
}

#[derive(Debug, PartialEq)]
pub struct Wifi {
    pub ssid: String,
    pub password: Option<String>,
    pub hidden: bool,
}

fn load(text: &str, what: &str) -> Result<Yaml, String> {
    let mut docs = YamlLoader::load_from_str(text).map_err(|e| format!("{what}: {e}"))?;
    Ok(if docs.is_empty() { Yaml::Null } else { docs.swap_remove(0) })
}

fn text(y: &Yaml) -> Option<String> {
    match y {
        Yaml::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Yaml::Integer(i) => Some(i.to_string()),
        Yaml::Real(r) => Some(r.clone()),
        _ => None,
    }
}

fn flag(y: &Yaml) -> Option<bool> {
    match y {
        Yaml::Boolean(b) => Some(*b),
        Yaml::String(s) => match s.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" => Some(true),
            "false" | "no" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn strings(y: &Yaml) -> Vec<String> {
    match y {
        Yaml::Array(a) => a.iter().filter_map(text).collect(),
        other => text(other).into_iter().collect(),
    }
}

fn parse_user(u: &Yaml, top_keys: &[String]) -> User {
    let password = text(&u["hashed_passwd"])
        .or_else(|| text(&u["passwd"]))
        .map(Password::Hash)
        .or_else(|| text(&u["plain_text_passwd"]).map(Password::Plain));
    let mut keys = strings(&u["ssh_authorized_keys"]);
    keys.extend(top_keys.iter().cloned());
    User {
        name: text(&u["name"]),
        password,
        lock_passwd: flag(&u["lock_passwd"]).unwrap_or(true),
        keys,
    }
}

fn mentions_ssh(cmd: &Yaml) -> bool {
    let words: Vec<String> = match cmd {
        Yaml::Array(a) => a.iter().filter_map(text).collect(),
        other => text(other).map(|s| s.split_whitespace().map(str::to_string).collect()).unwrap_or_default(),
    };
    words.iter().any(|w| w == "enable") && words.iter().any(|w| w == "ssh" || w == "ssh.service")
}

pub fn parse(user_data: &str, network_config: Option<&str>) -> Result<Settings, String> {
    let ud = load(user_data, "user-data")?;
    let mut s = Settings {
        hostname: text(&ud["hostname"]),
        timezone: text(&ud["timezone"]),
        locale: text(&ud["locale"]),
        ssh_pwauth: flag(&ud["ssh_pwauth"]).unwrap_or(false),
        ..Settings::default()
    };

    let top_keys = strings(&ud["ssh_authorized_keys"]);
    let user = if !ud["user"].is_badvalue() && !ud["user"].is_null() {
        Some(parse_user(&ud["user"], &top_keys))
    } else if let Yaml::Array(list) = &ud["users"] {
        list.iter()
            .find(|u| matches!(u, Yaml::Hash(_)))
            .map(|u| parse_user(u, &top_keys))
    } else if !top_keys.is_empty() {
        Some(User { keys: top_keys.clone(), lock_passwd: true, ..User::default() })
    } else {
        None
    };
    s.user = user;

    let runcmd_ssh = match &ud["runcmd"] {
        Yaml::Array(cmds) => cmds.iter().any(mentions_ssh),
        _ => false,
    };
    let has_keys = s.user.as_ref().is_some_and(|u| !u.keys.is_empty());
    let has_password = s.user.as_ref().is_some_and(|u| u.password.is_some() && !u.lock_passwd);
    s.enable_ssh = runcmd_ssh || has_keys || (s.ssh_pwauth && has_password);

    if let Some(nc) = network_config {
        let nc = load(nc, "network-config")?;
        let net = if nc["network"].is_badvalue() { &nc } else { &nc["network"] };
        if let Yaml::Hash(ifaces) = &net["wifis"] {
            for (_, iface) in ifaces {
                if s.regdom.is_none() {
                    s.regdom = text(&iface["regulatory-domain"]).map(|r| r.to_ascii_uppercase());
                }
                if let Yaml::Hash(aps) = &iface["access-points"] {
                    for (ssid, ap) in aps {
                        let Some(ssid) = text(ssid) else { continue };
                        s.wifi.push(Wifi {
                            ssid,
                            password: text(&ap["password"]),
                            hidden: flag(&ap["hidden"]).unwrap_or(false),
                        });
                    }
                }
            }
        }
    }
    Ok(s)
}

pub fn valid_user_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub fn valid_hostname(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

pub fn valid_timezone(tz: &str) -> bool {
    !tz.is_empty()
        && !tz.starts_with('/')
        && tz.split('/').all(|p| !p.is_empty() && p != ".." && p != ".")
        && tz.chars().all(|c| c.is_ascii_alphanumeric() || "/_-+".contains(c))
}

pub fn valid_regdom(r: &str) -> bool {
    r.len() == 2 && r.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
