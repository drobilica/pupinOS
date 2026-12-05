//! Wi-Fi through NetworkManager's `nmcli`. Every call blocks; the engine runs them on its
//! worker thread.

use crate::tool::Tool;
use pupin_engine::api::wifi::{Ap, Network, State};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(15);
const CONNECT_WAIT: &str = "40";
const CONNECT_LIMIT: Duration = Duration::from_secs(50);
const AP_FIELDS: &str = "IN-USE,BSSID,SSID,CHAN,FREQ,SIGNAL,SECURITY,BANDWIDTH";
/// For an nmcli without BANDWIDTH.
const OLD_AP_FIELDS: &str = "IN-USE,BSSID,SSID,CHAN,FREQ,SIGNAL,SECURITY";

pub trait Backend: Send {
    /// The device, the radio and what is in range; `rescan` is nmcli's: yes, no or auto.
    fn read(&self, rescan: &str) -> io::Result<State>;
    fn set_radio(&self, on: bool) -> io::Result<()>;
    /// A saved network connects with its saved password when none is given; a new password
    /// replaces its profile.
    fn connect(&self, ssid: &str, password: Option<&str>) -> io::Result<()>;
    /// Every saved profile with this SSID.
    fn forget(&self, ssid: &str) -> io::Result<()>;
    fn forget_all(&self) -> io::Result<()>;
}

/// `nmcli` from PATH, or `$PUPIN_NMCLI` (a fake, in tests).
pub struct Nmcli {
    tool: Tool,
    /// Set once nmcli refuses BANDWIDTH.
    without_width: AtomicBool,
}

impl Default for Nmcli {
    fn default() -> Self {
        Nmcli::new(Tool::find("PUPIN_NMCLI", "nmcli"))
    }
}

impl Nmcli {
    pub fn new(tool: Tool) -> Self {
        Nmcli { tool, without_width: AtomicBool::new(false) }
    }

    fn run(&self, args: &[&str]) -> io::Result<String> {
        self.tool.run(args, WAIT)
    }

    /// The access points; without their widths on an nmcli that has no BANDWIDTH.
    fn aps(&self, device: &str, rescan: &str) -> io::Result<String> {
        let list = |fields| self.run(&["-t", "-f", fields, "device", "wifi", "list", "ifname", device, "--rescan", rescan]);
        if self.without_width.load(Ordering::Relaxed) {
            return list(OLD_AP_FIELDS);
        }
        match list(AP_FIELDS) {
            Err(e) if e.to_string().contains("invalid field") => {
                self.without_width.store(true, Ordering::Relaxed);
                list(OLD_AP_FIELDS)
            }
            r => r,
        }
    }

    fn device(&self) -> io::Result<Option<(String, String)>> {
        Ok(parse_device(&self.run(&["-t", "-f", "DEVICE,TYPE,STATE", "device"])?))
    }

    /// Saved Wi-Fi profiles as (SSID, UUID).
    fn saved(&self) -> io::Result<Vec<(String, String)>> {
        Ok(parse_saved(&self.run(&["-t", "-f", "NAME,UUID,TYPE", "connection", "show"])?)
            .into_iter()
            .filter_map(|u| Some((value(&self.run(&["-t", "-g", "802-11-wireless.ssid", "connection", "show", "uuid", &u]).ok()?), u)))
            .collect())
    }
}

impl Backend for Nmcli {
    fn read(&self, rescan: &str) -> io::Result<State> {
        let radio = self.run(&["radio", "wifi"])?.trim() == "enabled";
        let Some((device, dev_state)) = self.device()? else { return Ok(State::default()) };
        let mut s = State { present: true, radio, ready: dev_state != "unavailable", device, ..State::default() };
        if !radio {
            return Ok(s);
        }
        let saved = self.saved()?;
        let list = if rescan == "yes" { self.aps(&s.device, "yes").or_else(|_| self.aps(&s.device, "no"))? } else { self.aps(&s.device, rescan)? };
        s.aps = parse_aps(&list);
        s.networks = networks(&s.aps, &saved);
        s.connected = s.networks.iter().find(|n| n.active).map(|n| n.ssid.clone()).unwrap_or_default();
        if dev_state == "connected" {
            let ip = self.run(&["-t", "-g", "IP4.ADDRESS", "device", "show", &s.device]).unwrap_or_default();
            s.ip = ip.split([' ', '|', '\n']).find(|a| !a.is_empty()).map(|a| a.split('/').next().unwrap_or(a).to_string()).unwrap_or_default();
        }
        Ok(s)
    }

    fn set_radio(&self, on: bool) -> io::Result<()> {
        self.run(&["radio", "wifi", if on { "on" } else { "off" }]).map(drop)
    }

    fn connect(&self, ssid: &str, password: Option<&str>) -> io::Result<()> {
        let (dev, _) = self.device()?.ok_or_else(|| io::Error::other("no Wi-Fi device"))?;
        let saved: Vec<String> = self.saved()?.into_iter().filter(|(s, _)| s == ssid).map(|(_, u)| u).collect();
        let connect = ["--ask", "-w", CONNECT_WAIT, "device", "wifi", "connect", ssid, "ifname", &dev];
        match (saved.first(), password) {
            (Some(uuid), None) => self.tool.run(&["-w", CONNECT_WAIT, "connection", "up", "uuid", uuid, "ifname", &dev], CONNECT_LIMIT),
            (None, None) => self.tool.run(&connect[1..], CONNECT_LIMIT),
            (_, Some(pw)) => {
                saved.iter().try_for_each(|u| self.run(&["connection", "delete", "uuid", u]).map(drop))?;
                self.tool.feed(&connect, CONNECT_LIMIT, format!("{pw}\n").as_bytes())
            }
        }
        .map(drop)
    }

    fn forget(&self, ssid: &str) -> io::Result<()> {
        self.saved()?.iter().filter(|(s, _)| s == ssid).try_for_each(|(_, u)| self.run(&["connection", "delete", "uuid", u]).map(drop))
    }

    fn forget_all(&self) -> io::Result<()> {
        self.saved()?.iter().try_for_each(|(_, u)| self.run(&["connection", "delete", "uuid", u]).map(drop))
    }
}

/// One line of `nmcli -t` output: fields split at ':', with `\:` and `\\` unescaped.
pub fn terse(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut it = line.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => out.last_mut().unwrap().extend(it.next()),
            ':' => out.push(String::new()),
            c => out.last_mut().unwrap().push(c),
        }
    }
    out
}

/// [`AP_FIELDS`] or [`OLD_AP_FIELDS`] lines, one access point each.
pub fn parse_aps(list: &str) -> Vec<Ap> {
    list.lines()
        .filter_map(|line| {
            let f = terse(line);
            let [used, bssid, ssid, chan, freq, signal, security, width @ ..] = f.as_slice() else { return None };
            if width.len() > 1 {
                return None;
            }
            let number = |s: &str| s.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
            Some(Ap {
                bssid: bssid.clone(),
                ssid: ssid.chars().filter(|c| !c.is_control()).collect(),
                channel: number(chan),
                freq_mhz: number(freq),
                signal: number(signal),
                security: if security.trim() == "--" { String::new() } else { security.trim().to_string() },
                active: used.trim() == "*",
                width_mhz: width.first().map_or(0, |w| number(w)),
            })
        })
        .collect()
}

/// One network per SSID with its strongest signal, hidden ones left out; the active one first,
/// then saved ones, then by signal.
pub fn networks(aps: &[Ap], saved: &[(String, String)]) -> Vec<Network> {
    let mut v: Vec<Network> = Vec::new();
    for ap in aps.iter().filter(|a| !a.ssid.is_empty()) {
        let n = Network {
            ssid: ap.ssid.clone(),
            signal: ap.signal,
            secure: !ap.security.is_empty(),
            wep: ap.security.contains("WEP"),
            enterprise: ap.security.contains("802.1X"),
            active: ap.active,
            saved: saved.iter().any(|(s, _)| *s == ap.ssid),
        };
        match v.iter_mut().find(|o| o.ssid == n.ssid) {
            Some(o) => {
                o.active |= n.active;
                o.signal = o.signal.max(n.signal);
                o.secure |= n.secure;
                o.wep |= n.wep;
                o.enterprise |= n.enterprise;
            }
            None => v.push(n),
        }
    }
    v.sort_by_key(|n| (!n.active, !n.saved, std::cmp::Reverse(n.signal)));
    v
}

/// The UUIDs of saved Wi-Fi connections, from `NAME,UUID,TYPE` lines.
pub fn parse_saved(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| match terse(l).as_slice() {
            [_, uuid, kind] if kind == "802-11-wireless" => Some(uuid.clone()),
            _ => None,
        })
        .collect()
}

/// A single value from `nmcli -t -g`, escaped or not.
pub fn value(text: &str) -> String {
    text.lines().next().map(|l| terse(l).join(":")).unwrap_or_default()
}

/// The first Wi-Fi device in `DEVICE,TYPE,STATE` lines, with its state.
pub fn parse_device(text: &str) -> Option<(String, String)> {
    text.lines().find_map(|l| match terse(l).as_slice() {
        [dev, kind, state] if kind == "wifi" => Some((dev.clone(), state.clone())),
        _ => None,
    })
}
