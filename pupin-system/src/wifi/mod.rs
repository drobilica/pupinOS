//! The Wi-Fi engine: the radio, networks in range, connecting and forgetting through
//! NetworkManager, and turning the radio off a while after the screen goes off.

mod conf;
mod nmcli;

use crate::jobs::Jobs;
use crate::rtnetlink::Rtnetlink;
use crate::screen::Screen;
use conf::{Conf, DEFAULT_IDLE_OFF};
use nmcli::{Backend, Nmcli};
use prost::Message;
use pupin_engine::api::wifi::{self as api, Done, Happened, Job, Op, State};
use pupin_engine::{Engine, FailureCode, Outcome, Refusal};
use std::collections::VecDeque;
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

const STATE_DIR: &str = "/var/lib/pupin-system";
const NET_DIR: &str = "/sys/class/net";
/// More waiting jobs than this are refused as busy.
const MAX_JOBS: usize = 4;
/// A link change is read this long after it, once things settle.
const SETTLE: Duration = Duration::from_secs(1);
/// At the idle-off time, traffic is measured over this long before the radio goes off.
const TRAFFIC_LOOK: Duration = Duration::from_secs(60);
/// More than this in one look counts as Wi-Fi in use (an estimate; idle chatter is far less).
const TRAFFIC_IN_USE: u64 = 256 * 1024;
/// After turning the radio on, the device takes a few seconds before it lists networks.
const RADIO_TRIES: usize = 5;
const RADIO_STEP: Duration = Duration::from_secs(1);

enum Task {
    /// nmcli's `--rescan`: yes, no or auto.
    Read(&'static str),
    Radio(bool),
    Connect(String, Option<String>),
    Forget(String),
    Reset,
}

impl Task {
    fn job(&self) -> (Job, String) {
        match self {
            Task::Read("yes") => (Job::Scanning, String::new()),
            Task::Read(_) => (Job::Reading, String::new()),
            Task::Radio(true) => (Job::TurningOn, String::new()),
            Task::Radio(false) => (Job::TurningOff, String::new()),
            Task::Connect(ssid, _) => (Job::Connecting, ssid.clone()),
            Task::Forget(ssid) => (Job::Forgetting, ssid.clone()),
            Task::Reset => (Job::Resetting, String::new()),
        }
    }
}

struct Finished {
    result: Result<(), String>,
    state: Result<State, String>,
}

/// Does the task, then reads the state it left.
fn work(b: &dyn Backend, task: Task) -> Finished {
    let result = match &task {
        Task::Read(_) => Ok(()),
        Task::Radio(on) => b.set_radio(*on),
        Task::Connect(ssid, pw) => b.connect(ssid, pw.as_deref()),
        Task::Forget(ssid) => b.forget(ssid),
        Task::Reset => b.forget_all(),
    };
    let rescan = match task {
        Task::Read(r) => r,
        Task::Radio(true) => "yes",
        _ => "no",
    };
    let mut state = b.read(rescan);
    if matches!(task, Task::Radio(true)) && result.is_ok() {
        for _ in 0..RADIO_TRIES {
            if state.as_ref().is_ok_and(|s| s.ready && !s.networks.is_empty()) {
                break;
            }
            std::thread::sleep(RADIO_STEP);
            state = b.read("yes");
        }
    }
    Finished { result: result.map_err(|e| e.to_string()), state: state.map_err(|e| e.to_string()) }
}

pub struct WifiEngine {
    conf: Conf,
    net_dir: PathBuf,
    screen: Rc<Screen>,
    jobs: Jobs<Task, Finished>,
    /// What the worker has in hand, oldest first.
    queue: VecDeque<(Job, String)>,
    state: State,
    /// `state` matches NetworkManager: read while changes were being watched, none missed.
    trusted: bool,
    changes: Option<Rtnetlink>,
    read_at: Option<Instant>,
    /// Something changed while the screen was off; read when it lights.
    stale: bool,
    last_control: Instant,
    /// Interface bytes counted when the idle-off time came.
    traffic: Option<(Instant, u64)>,
}

impl WifiEngine {
    pub fn system(screen: Rc<Screen>) -> WifiEngine {
        WifiEngine::new(Path::new(STATE_DIR), Path::new(NET_DIR), Box::new(Nmcli::default()), screen)
    }

    fn new(dir: &Path, net_dir: &Path, backend: Box<dyn Backend>, screen: Rc<Screen>) -> WifiEngine {
        let jobs = Jobs::start(move |task| work(&*backend, task)).unwrap_or_else(|e| crate::fail(&format!("wifi: {e}")));
        let conf = Conf::at(dir);
        let state = State { idle_off_s: conf.idle_off(), idled: conf.idled(), ..State::default() };
        let now = Instant::now();
        WifiEngine { conf, net_dir: net_dir.to_path_buf(), screen, jobs, queue: VecDeque::new(), state, trusted: false, changes: None, read_at: None, stale: false, last_control: now, traffic: None }
    }

    fn push(&mut self, task: Task) -> Result<(), Refusal> {
        if self.jobs.queued() >= MAX_JOBS {
            return Err(Refusal::new(FailureCode::Busy, "Wi-Fi is busy"));
        }
        self.queue.push_back(task.job());
        self.jobs.push(task);
        self.show_job();
        Ok(())
    }

    fn show_job(&mut self) {
        let (job, ssid) = self.queue.front().cloned().unwrap_or((Job::None, String::new()));
        self.state.job = job as i32;
        self.state.job_ssid = ssid;
    }

    fn reading(&self) -> bool {
        self.queue.iter().any(|(j, _)| matches!(j, Job::Reading | Job::Scanning))
    }

    fn set_idled(&mut self, idled: bool) {
        self.state.idled = idled;
        self.conf.set_idled(idled);
    }

    fn change(&mut self, op: Op, now: Instant) -> Result<(), Refusal> {
        if !matches!(op, Op::Get(_) | Op::Refresh(_)) {
            self.last_control = now;
        }
        match op {
            Op::Get(_) if self.trusted || !self.queue.is_empty() => Ok(()),
            Op::Get(_) | Op::Refresh(_) if self.reading() => Ok(()),
            Op::Get(_) | Op::Refresh(_) => self.push(Task::Read("auto")),
            Op::Scan(_) => self.push(Task::Read("yes")),
            Op::SetRadio(r) => {
                self.push(Task::Radio(r.on))?;
                if self.state.idled {
                    self.set_idled(false);
                }
                Ok(())
            }
            Op::Connect(c) => {
                let known = self.state.networks.iter().find(|n| n.ssid == c.ssid);
                if known.is_some_and(|n| n.enterprise) {
                    return Err(Refusal::bad_request("802.1X networks need more than a password"));
                }
                let wep = known.is_some_and(|n| n.wep);
                if c.password.as_deref().is_some_and(|pw| !api::password_ok(pw, wep)) {
                    return Err(Refusal::bad_request(if wep { "a WEP key is 5 or 13 characters, or 10 or 26 hex digits" } else { "a Wi-Fi password is 8 to 63 characters" }));
                }
                self.push(Task::Connect(c.ssid, c.password))
            }
            Op::Forget(f) => self.push(Task::Forget(f.ssid)),
            Op::SetIdleOff(s) => self.set_idle_off(s.seconds),
            Op::Reset(_) => {
                self.push(Task::Reset)?;
                self.set_idle_off(DEFAULT_IDLE_OFF)
            }
        }
    }

    fn set_idle_off(&mut self, seconds: u32) -> Result<(), Refusal> {
        self.conf.set_idle_off(seconds).map_err(|e| Refusal::new(FailureCode::Unknown, format!("wifi.conf: {e}")))?;
        self.state.idle_off_s = seconds;
        Ok(())
    }

    /// Takes a fresh reading; the engine's own fields stay.
    fn adopt(&mut self, read: State) {
        self.state = State { idle_off_s: self.state.idle_off_s, idled: self.state.idled, ..read };
        self.trusted = self.changes.is_some();
        self.show_job();
    }

    fn finish(&mut self, f: Finished) -> Vec<u8> {
        let (job, ssid) = self.queue.pop_front().unwrap_or((Job::None, String::new()));
        let error = f.result.err().or_else(|| f.state.as_ref().err().cloned()).unwrap_or_default();
        match f.state {
            Ok(s) => self.adopt(s),
            Err(e) => {
                eprintln!("pupin-system: wifi: {e}");
                self.trusted = false;
                self.show_job();
            }
        }
        api::event(Happened::Done(Done { job: job as i32, ssid, error }))
    }

    /// When the radio goes off for idleness, if it is to.
    fn idle_due(&self) -> Option<Instant> {
        let s = &self.state;
        (self.screen.off() && s.idle_off_s > 0 && s.present && s.radio && !s.idled).then(|| self.screen.since().max(self.last_control) + Duration::from_secs(s.idle_off_s.into()))
    }

    fn traffic_bytes(&self) -> u64 {
        let stats = self.net_dir.join(&self.state.device).join("statistics");
        ["rx_bytes", "tx_bytes"].iter().filter_map(|f| std::fs::read_to_string(stats.join(f)).ok()?.trim().parse::<u64>().ok()).sum()
    }

    /// The radio goes off once the screen has been off for the idle-off time and Wi-Fi carried
    /// little for a minute; it comes back when the screen lights.
    fn idle(&mut self, now: Instant) {
        if self.state.idled {
            if self.screen.lit() && self.push(Task::Radio(true)).is_ok() {
                self.set_idled(false);
            }
            return;
        }
        if self.idle_due().is_none_or(|due| now < due) {
            self.traffic = None;
            return;
        }
        let bytes = self.traffic_bytes();
        match self.traffic {
            None => self.traffic = Some((now, bytes)),
            Some((t, b)) if now >= t + TRAFFIC_LOOK => {
                if bytes.saturating_sub(b) <= TRAFFIC_IN_USE && self.push(Task::Radio(false)).is_ok() {
                    self.traffic = None;
                    self.set_idled(true);
                } else {
                    self.traffic = Some((now, bytes));
                }
            }
            Some(_) => {}
        }
    }
}

impl Engine for WifiEngine {
    fn name(&self) -> &'static str {
        api::NAME
    }

    fn needs_control(&self, call: &[u8]) -> bool {
        api::needs_control(call)
    }

    fn handle(&mut self, call: &[u8], now: Instant) -> Result<Outcome, Refusal> {
        let op = api::decode(call).ok_or_else(|| Refusal::bad_request("not a wifi call"))?;
        let before = self.state.clone();
        self.change(op, now)?;
        let changed = (self.state != before).then(|| api::event(Happened::State(self.state.clone())));
        Ok(Outcome { reply: self.state.encode_to_vec(), events: changed.into_iter().collect() })
    }

    fn fds(&self) -> Vec<RawFd> {
        [Some(self.jobs.as_raw_fd()), self.changes.as_ref().map(|c| c.as_raw_fd())].into_iter().flatten().collect()
    }

    fn deadline(&self) -> Option<Instant> {
        let radio_back = self.state.idled && self.screen.lit() && self.jobs.queued() < MAX_JOBS;
        let wake = ((self.stale && !self.screen.off()) || radio_back).then(|| self.screen.since());
        let idle = self.idle_due().map(|due| self.traffic.map_or(due, |(t, _)| due.max(t + TRAFFIC_LOOK)));
        [self.read_at, wake, idle].into_iter().flatten().min()
    }

    fn watched(&mut self, anyone: bool) {
        self.changes = if anyone { Rtnetlink::open().map_err(|e| eprintln!("pupin-system: wifi: rtnetlink: {e}")).ok() } else { None };
        self.trusted = false;
        self.read_at = None;
        self.stale = false;
    }

    fn ready(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let before = self.state.clone();
        let done: Vec<Vec<u8>> = self.jobs.finished().into_iter().map(|f| self.finish(f)).collect();
        if self.changes.as_ref().is_some_and(|c| c.changed()) {
            self.trusted = false;
            if self.screen.off() {
                self.stale = true;
            } else {
                self.read_at.get_or_insert(now + SETTLE);
            }
        }
        if self.stale && !self.screen.off() {
            self.stale = false;
            self.read_at.get_or_insert(now);
        }
        if self.read_at.is_some_and(|t| now >= t) {
            self.read_at = if self.queue.is_empty() && self.push(Task::Read("no")).is_ok() { None } else { Some(now + SETTLE) };
        }
        self.idle(now);
        let state = (self.state != before).then(|| api::event(Happened::State(self.state.clone())));
        state.into_iter().chain(done).collect()
    }

    fn busy(&self) -> bool {
        !self.queue.is_empty() || self.state.idled || self.read_at.is_some() || self.idle_due().is_some()
    }
}

#[cfg(test)]
mod tests;
