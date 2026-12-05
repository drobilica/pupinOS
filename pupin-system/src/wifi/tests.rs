use super::nmcli::{self, Backend};
use super::{MAX_JOBS, TRAFFIC_LOOK, WifiEngine};
use crate::screen::Screen;
use prost::Message;
use pupin_engine::api::display::Light;
use pupin_engine::api::wifi::{self as api, Ap, Connect, Done, Event, Get, Happened, Job, Op, Reset, Scan, SetIdleOff, SetRadio, State};
use pupin_engine::{Engine, FailureCode};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Nm {
    radio: bool,
    saved: Vec<String>,
    active: String,
    calls: Vec<String>,
    /// Jobs wait while this is set.
    hold: bool,
    fail_read: bool,
}

#[derive(Clone)]
struct FakeNm(Arc<Mutex<Nm>>);

impl FakeNm {
    fn new() -> FakeNm {
        FakeNm(Arc::new(Mutex::new(Nm { radio: true, saved: vec!["home".into()], active: "home".into(), ..Nm::default() })))
    }

    fn nm(&self) -> std::sync::MutexGuard<'_, Nm> {
        self.0.lock().unwrap()
    }

    fn act(&self, call: String) {
        while self.nm().hold {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.nm().calls.push(call);
    }
}

impl Backend for FakeNm {
    fn read(&self, rescan: &str) -> std::io::Result<State> {
        self.act(format!("read {rescan}"));
        let nm = self.nm();
        if nm.fail_read {
            return Err(std::io::Error::other("NetworkManager is not running"));
        }
        let ap = |ssid: &str, security: &str| Ap { bssid: format!("02:00:00:00:00:{:02x}", ssid.len()), ssid: ssid.into(), signal: 60, security: security.into(), active: nm.radio && nm.active == ssid, ..Ap::default() };
        let aps = if nm.radio { vec![ap("home", "WPA2"), ap("Cafe", ""), ap("Corp", "WPA2 802.1X")] } else { Vec::new() };
        let saved: Vec<(String, String)> = nm.saved.iter().map(|s| (s.clone(), format!("uuid-{s}"))).collect();
        let networks = nmcli::networks(&aps, &saved);
        let connected = if nm.radio { nm.active.clone() } else { String::new() };
        Ok(State { present: true, radio: nm.radio, ready: nm.radio, device: "wlan0".into(), connected, aps, networks, ..State::default() })
    }

    fn set_radio(&self, on: bool) -> std::io::Result<()> {
        self.act(format!("radio {on}"));
        self.nm().radio = on;
        Ok(())
    }

    fn connect(&self, ssid: &str, password: Option<&str>) -> std::io::Result<()> {
        self.act(format!("connect {ssid}"));
        if password == Some("wrongpass") {
            return Err(std::io::Error::other("Secrets were required, but not provided."));
        }
        let mut nm = self.nm();
        nm.active = ssid.into();
        if !nm.saved.iter().any(|s| s == ssid) {
            nm.saved.push(ssid.into());
        }
        Ok(())
    }

    fn forget(&self, ssid: &str) -> std::io::Result<()> {
        self.act(format!("forget {ssid}"));
        self.nm().saved.retain(|s| s != ssid);
        Ok(())
    }

    fn forget_all(&self) -> std::io::Result<()> {
        self.act("forget all".into());
        self.nm().saved.clear();
        Ok(())
    }
}

struct T {
    e: WifiEngine,
    nm: FakeNm,
    screen: Rc<Screen>,
    dir: PathBuf,
}

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pupin-system-wifi-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("net/wlan0/statistics")).unwrap();
    set_bytes(&d, 1000);
    d
}

fn set_bytes(d: &Path, n: u64) {
    std::fs::write(d.join("net/wlan0/statistics/rx_bytes"), format!("{n}\n")).unwrap();
    std::fs::write(d.join("net/wlan0/statistics/tx_bytes"), "0\n").unwrap();
}

fn engine_in(d: PathBuf, nm: FakeNm) -> T {
    let screen = Screen::new(Instant::now());
    let mut e = WifiEngine::new(&d, &d.join("net"), Box::new(nm.clone()), screen.clone());
    e.watched(true);
    T { e, nm, screen, dir: d }
}

fn engine(tag: &str) -> T {
    engine_in(dir(tag), FakeNm::new())
}

impl T {
    fn call(&mut self, op: Op) -> Result<State, FailureCode> {
        self.e.handle(&api::call(op), Instant::now()).map(|o| State::decode(o.reply.as_slice()).unwrap()).map_err(|r| r.code)
    }

    /// Runs `ready` at `now` until the worker is done.
    fn settle(&mut self, now: Instant) -> Vec<Happened> {
        let mut events = Vec::new();
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            events.extend(self.e.ready(now));
            if self.e.jobs.queued() == 0 || Instant::now() > until {
                break;
            }
            let mut fds = [libc::pollfd { fd: self.e.jobs.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
            // SAFETY: polling the engine's own eventfd for a moment.
            unsafe { libc::poll(fds.as_mut_ptr(), 1, 50) };
        }
        events.iter().map(|e| Event::decode(e.as_slice()).unwrap().happened.unwrap()).collect()
    }
}

fn dones(events: &[Happened]) -> Vec<Done> {
    events.iter().filter_map(|h| if let Happened::Done(d) = h { Some(d.clone()) } else { None }).collect()
}

fn connect(ssid: &str, pw: Option<&str>) -> Op {
    Op::Connect(Connect { ssid: ssid.into(), password: pw.map(String::from) })
}

#[test]
fn a_cold_get_reads_and_then_the_cache_answers() {
    let mut t = engine("get");
    let s = t.call(Op::Get(Get {})).unwrap();
    assert_eq!(s.job(), Job::Reading, "the reply says a read is on its way");
    let events = t.settle(Instant::now());
    assert!(matches!(&events[0], Happened::State(s) if s.connected == "home" && s.job() == Job::None && s.networks.len() == 3), "{events:?}");
    assert_eq!(dones(&events), [Done { job: Job::Reading as i32, ssid: String::new(), error: String::new() }]);
    assert_eq!(t.call(Op::Get(Get {})).unwrap().job(), Job::None, "trusted while changes are watched");
    assert_eq!(t.nm.nm().calls, ["read auto"]);
    t.e.watched(false);
    assert_eq!(t.call(Op::Get(Get {})).unwrap().job(), Job::Reading, "no longer trusted");
}

#[test]
fn jobs_queue_and_report_how_they_went() {
    let mut t = engine("queue");
    t.nm.nm().hold = true;
    let s = t.call(connect("Cafe", None)).unwrap();
    assert_eq!((s.job(), s.job_ssid.as_str()), (Job::Connecting, "Cafe"));
    t.call(connect("home", Some("wrongpass"))).unwrap();
    for _ in 2..MAX_JOBS {
        t.call(Op::Scan(Scan {})).unwrap();
    }
    assert_eq!(t.call(Op::Scan(Scan {})).unwrap_err(), FailureCode::Busy);
    assert!(t.e.busy());
    t.nm.nm().hold = false;
    let done = dones(&t.settle(Instant::now()));
    assert_eq!(done.len(), MAX_JOBS);
    assert_eq!((done[0].job(), done[0].ssid.as_str(), done[0].error.as_str()), (Job::Connecting, "Cafe", ""));
    assert!(done[1].error.contains("Secrets"));
    assert_eq!(done[2].job(), Job::Scanning);
    assert!(!t.e.busy());
    assert_eq!(t.call(Op::Get(Get {})).unwrap().connected, "Cafe");
}

#[test]
fn connects_the_engine_cannot_make_are_refused_at_once() {
    let mut t = engine("refuse");
    t.call(Op::Get(Get {})).unwrap();
    t.settle(Instant::now());
    assert_eq!(t.call(connect("Corp", Some("long enough"))).unwrap_err(), FailureCode::BadRequest);
    assert_eq!(t.call(connect("home", Some("short"))).unwrap_err(), FailureCode::BadRequest);
    assert_eq!(t.nm.nm().calls, ["read auto"]);
}

#[test]
fn the_radio_goes_off_after_the_screen_and_back_on_with_it() {
    let mut t = engine("idle");
    t.call(Op::SetIdleOff(SetIdleOff { seconds: 30 })).unwrap();
    t.call(Op::Get(Get {})).unwrap();
    t.settle(Instant::now());
    let t0 = Instant::now() + Duration::from_secs(1);
    t.screen.set(Light::Off, t0);
    let due = t0 + Duration::from_secs(30);
    assert_eq!(t.e.deadline(), Some(due));
    assert!(t.e.busy(), "the host stays up for the deadline");
    t.e.ready(due);
    assert_eq!(t.e.deadline(), Some(due + TRAFFIC_LOOK), "a minute of traffic is measured first");
    set_bytes(&t.dir, 1000 + 512 * 1024);
    t.e.ready(due + TRAFFIC_LOOK);
    assert_eq!(t.e.deadline(), Some(due + TRAFFIC_LOOK * 2), "busy Wi-Fi stays on");
    let off_at = due + TRAFFIC_LOOK * 2;
    let events = t.settle(off_at);
    assert!(events.iter().any(|h| matches!(h, Happened::State(s) if !s.radio && s.idled)), "{events:?}");
    assert!(t.dir.join("wifi.idled").exists(), "remembered across restarts");
    assert!(t.e.busy());
    let wake = off_at + Duration::from_secs(5);
    t.screen.set(Light::On, wake);
    assert!(t.e.deadline().is_some_and(|d| d <= wake), "the wake is acted on at once");
    let events = t.settle(wake);
    assert!(events.iter().any(|h| matches!(h, Happened::State(s) if s.radio && !s.idled)), "{events:?}");
    assert!(!t.dir.join("wifi.idled").exists());
    let radio: Vec<String> = t.nm.nm().calls.iter().filter(|c| c.starts_with("radio")).cloned().collect();
    assert_eq!(radio, ["radio false", "radio true"]);
}

#[test]
fn a_radio_turned_off_by_hand_stays_off() {
    let mut t = engine("by-hand");
    t.call(Op::Get(Get {})).unwrap();
    t.settle(Instant::now());
    t.call(Op::SetRadio(SetRadio { on: false })).unwrap();
    t.settle(Instant::now());
    t.screen.set(Light::Off, Instant::now());
    assert_eq!(t.e.deadline(), None);
    t.screen.set(Light::On, Instant::now());
    t.settle(Instant::now());
    assert!(!t.nm.nm().radio);
    assert!(!t.e.busy());
}

#[test]
fn a_restart_while_idled_brings_the_radio_back() {
    let d = dir("marker");
    std::fs::write(d.join("wifi.idled"), "").unwrap();
    let nm = FakeNm::new();
    nm.nm().radio = false;
    let mut t = engine_in(d, nm);
    assert!(t.e.busy() && t.e.deadline().is_none(), "waits to hear the screen is on");
    t.screen.set(Light::On, Instant::now());
    t.settle(Instant::now());
    assert!(t.nm.nm().radio);
    assert!(!t.dir.join("wifi.idled").exists());
}

#[test]
fn a_wake_inside_the_traffic_look_starts_the_count_again() {
    let mut t = engine("rewake");
    t.call(Op::SetIdleOff(SetIdleOff { seconds: 300 })).unwrap();
    t.call(Op::Get(Get {})).unwrap();
    t.settle(Instant::now());
    let t0 = Instant::now() + Duration::from_secs(1);
    t.screen.set(Light::Off, t0);
    let due = t0 + Duration::from_secs(300);
    t.e.ready(due);
    t.screen.set(Light::On, due + Duration::from_secs(10));
    t.screen.set(Light::Off, due + Duration::from_secs(20));
    let later = due + TRAFFIC_LOOK;
    t.e.ready(later);
    assert_eq!(t.e.deadline(), Some(due + Duration::from_secs(320)), "a fresh idle-off time, not a deadline in the past");
    assert!(t.nm.nm().radio);
}

#[test]
fn a_failed_read_says_why() {
    let mut t = engine("failed-read");
    t.nm.nm().calls.clear();
    t.e.jobs.push(super::Task::Read("no"));
    t.e.queue.push_back((Job::Reading, String::new()));
    t.nm.nm().fail_read = true;
    let done = dones(&t.settle(Instant::now()));
    assert_eq!(done[0].error, "NetworkManager is not running");
}

#[test]
fn idle_off_is_kept_and_reset_restores_it() {
    let mut t = engine("conf");
    t.call(Op::SetIdleOff(SetIdleOff { seconds: 600 })).unwrap();
    let mut again = engine_in(t.dir.clone(), t.nm.clone());
    assert_eq!(again.call(Op::Get(Get {})).unwrap().idle_off_s, 600);
    again.settle(Instant::now());
    let s = again.call(Op::Reset(Reset {})).unwrap();
    assert_eq!((s.idle_off_s, s.job()), (1800, Job::Resetting));
    again.settle(Instant::now());
    assert!(again.nm.nm().saved.is_empty());
}

#[test]
fn nmcli_lines_become_access_points_and_networks() {
    assert_eq!(nmcli::terse(r"*:Cafe\: Free:72:WPA2"), ["*", "Cafe: Free", "72", "WPA2"]);
    let list = "*:AA\\:BB\\:CC\\:DD\\:EE\\:01:home-ap:6:2437 MHz:65:WPA2 WPA3\n :AA\\:BB\\:CC\\:DD\\:EE\\:02:home-ap:36:5180 MHz:70:WPA2\n :AA\\:BB\\:CC\\:DD\\:EE\\:03::11:2462 MHz:30:WPA2\n :AA\\:BB\\:CC\\:DD\\:EE\\:04:Cafe\\: Free:1:2412 MHz:40:--\n :AA\\:BB\\:CC\\:DD\\:EE\\:05:Corp:11:2462 MHz:60:WPA2 802.1X\n";
    let aps = nmcli::parse_aps(list);
    assert_eq!(aps.len(), 5, "hidden ones count as access points");
    assert_eq!((aps[0].bssid.as_str(), aps[0].channel, aps[0].freq_mhz, aps[0].active), ("AA:BB:CC:DD:EE:01", 6, 2437, true));
    assert_eq!(aps[3].security, "", "open");
    assert_eq!(nmcli::parse_aps(" :AA\\:BB:x:6:2437 MHz:65:WPA2:40 MHz\n")[0].width_mhz, 40);
    assert!(nmcli::parse_aps(" :a:x:6:2437 MHz:65:WPA2:40 MHz:extra\n").is_empty());
    let n = nmcli::networks(&aps, &[("Cafe: Free".into(), "u1".into())]);
    let names: Vec<&str> = n.iter().map(|n| n.ssid.as_str()).collect();
    assert_eq!(names, ["home-ap", "Cafe: Free", "Corp"]);
    assert!(n[0].active && n[0].signal == 70 && !n[0].saved && n[1].saved && !n[1].secure && n[2].enterprise);
    assert_eq!(nmcli::parse_saved("preconfigured:1111:802-11-wireless\nWired connection 1:2222:802-3-ethernet\nCafe\\: x:3333:802-11-wireless\n"), ["1111", "3333"]);
    assert_eq!(nmcli::value("Cafe\\: Free\n"), "Cafe: Free");
    assert_eq!(nmcli::parse_device("eth0:ethernet:connected\nwlan0:wifi:disconnected\n"), Some(("wlan0".into(), "disconnected".into())));
}

/// The real nmcli backend against samples/fake-nmcli.
fn fake_nmcli(tag: &str) -> (nmcli::Nmcli, PathBuf) {
    let d = dir(&format!("nmcli-{tag}"));
    let wrapper = d.join("nmcli");
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/fake-nmcli");
    std::fs::write(&wrapper, format!("#!/bin/sh\nPUPIN_FAKE_NMCLI={} exec {} \"$@\"\n", d.join("state").display(), fake.display())).unwrap();
    std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    (nmcli::Nmcli::new(crate::tool::Tool::at(&wrapper)), d)
}

#[test]
fn the_nmcli_backend_reads_connects_and_forgets() {
    let (nm, d) = fake_nmcli("backend");
    let s = nm.read("auto").unwrap();
    assert_eq!((s.present, s.radio, s.device.as_str(), s.connected.as_str(), s.ip.as_str()), (true, true, "wlan0", "home-ap", "192.168.1.23"));
    assert_eq!(s.aps.len(), 4);
    assert_eq!((s.aps[1].ssid.as_str(), s.aps[1].freq_mhz, s.aps[1].security.as_str(), s.aps[1].width_mhz), ("Cafe: Free", 2412, "", 20));
    let names: Vec<&str> = s.networks.iter().map(|n| n.ssid.as_str()).collect();
    assert_eq!(names, ["home-ap", "Office", "Cafe: Free"]);
    assert!(nm.connect("Office", Some("wrongpass")).unwrap_err().to_string().contains("Secrets were required"));
    nm.connect("Office", Some("right-one")).unwrap();
    assert_eq!(nm.read("no").unwrap().connected, "Office");
    let calls = std::fs::read_to_string(d.join("state/calls")).unwrap();
    assert!(!calls.contains("right-one") && !calls.contains("wrongpass"), "passwords go on stdin only");
    nm.connect("home-ap", None).unwrap();
    assert!(calls.lines().count() < std::fs::read_to_string(d.join("state/calls")).unwrap().lines().count());
    assert!(std::fs::read_to_string(d.join("state/calls")).unwrap().contains("connection up uuid 7d3c1c52-0001"), "a saved network uses its profile");
    nm.forget("Office").unwrap();
    assert!(!nm.read("no").unwrap().networks.iter().any(|n| n.ssid == "Office" && n.saved));
    nm.set_radio(false).unwrap();
    let off = nm.read("no").unwrap();
    assert!(!off.radio && !off.ready && off.networks.is_empty());
    nm.forget_all().unwrap();
    nm.set_radio(true).unwrap();
    assert!(nm.read("no").unwrap().networks.iter().all(|n| !n.saved));
    std::fs::write(d.join("state/old"), "").unwrap();
    let old = nm.read("no").unwrap();
    assert!(old.aps.len() == 4 && old.aps.iter().all(|a| a.width_mhz == 0), "an nmcli without BANDWIDTH still lists");
}
