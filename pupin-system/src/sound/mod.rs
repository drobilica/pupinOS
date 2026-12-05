//! The sound engine: the default output's volume and mute through PipeWire. It runs in the
//! session host (`pupin-system --session`) as the device user, whose PipeWire it is.

mod pactl;
mod wpctl;

use crate::jobs::Jobs;
use pactl::{Bell, Pactl};
use prost::Message;
use pupin_engine::api::sound::{self as api, Done, Happened, Mute, Op, State};
use pupin_engine::{Engine, FailureCode, Outcome, Refusal};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use wpctl::{Backend, Reading, Wpctl};

/// More waiting changes than this are refused as busy.
const MAX_JOBS: usize = 8;
/// A change PipeWire tells of is read this long after, once things settle.
const SETTLE: Duration = Duration::from_millis(300);
/// When the bell cannot start (PipeWire not up yet), it is tried again after these, then left
/// until the next call or watcher.
const BELL_RETRIES: [Duration; 4] = [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(10), Duration::from_secs(30)];

enum Task {
    /// True when a client asked for it, so it ends with a Done.
    Read(bool),
    SetVolume(u32),
    Step(bool),
    SetMute(Mute),
}

struct Finished {
    asked: bool,
    result: Result<(), String>,
    /// None when more tasks were waiting: the last one reads.
    reading: Option<Result<Reading, String>>,
}

/// Does the task, then reads the state it left unless another task is already waiting.
fn work(b: &dyn Backend, task: Task, waiting: &AtomicUsize) -> Finished {
    let asked = !matches!(task, Task::Read(false));
    let result = match task {
        Task::Read(_) => Ok(()),
        Task::SetVolume(pct) => b.set_volume(pct),
        Task::Step(up) => b.step(up),
        Task::SetMute(mode) => b.set_mute(mode),
    };
    let last = waiting.fetch_sub(1, Ordering::SeqCst) == 1;
    let reading = last.then(|| b.read().map_err(|e| e.to_string()));
    Finished { asked, result: result.map_err(|e| e.to_string()), reading }
}

type OpenBell = Box<dyn Fn() -> io::Result<Box<dyn Bell>>>;

pub struct SoundEngine {
    jobs: Jobs<Task, Finished>,
    waiting: Arc<AtomicUsize>,
    /// Calls by clients not finished yet; they make the state busy.
    asked: usize,
    state: State,
    /// `state` matches PipeWire: read while the bell rang for every change since.
    trusted: bool,
    open_bell: OpenBell,
    bell: Option<Box<dyn Bell>>,
    watched: bool,
    read_at: Option<Instant>,
    /// The next try to start the bell.
    retry_at: Option<Instant>,
    /// Starts since the bell last rang that failed or stopped at once.
    bell_failures: usize,
}

impl SoundEngine {
    pub fn session() -> SoundEngine {
        SoundEngine::new(Box::new(Wpctl::default()), Box::new(|| Pactl::open().map(|p| Box::new(p) as Box<dyn Bell>)))
    }

    fn new(backend: Box<dyn Backend>, open_bell: OpenBell) -> SoundEngine {
        let waiting = Arc::new(AtomicUsize::new(0));
        let counter = waiting.clone();
        let jobs = Jobs::start(move |task| work(&*backend, task, &counter)).unwrap_or_else(|e| crate::fail(&format!("sound: {e}")));
        SoundEngine { jobs, waiting, asked: 0, state: State::default(), trusted: false, open_bell, bell: None, watched: false, read_at: None, retry_at: None, bell_failures: 0 }
    }

    fn push(&mut self, task: Task) -> Result<(), Refusal> {
        if self.jobs.queued() >= MAX_JOBS {
            return Err(Refusal::new(FailureCode::Busy, "sound is busy"));
        }
        if !matches!(task, Task::Read(false)) {
            self.asked += 1;
        }
        self.waiting.fetch_add(1, Ordering::SeqCst);
        self.jobs.push(task);
        self.state.busy = self.asked > 0;
        Ok(())
    }

    fn change(&mut self, op: Op) -> Result<(), Refusal> {
        match op {
            Op::Get(_) if self.trusted || self.asked > 0 => Ok(()),
            Op::Get(_) => self.push(Task::Read(true)),
            Op::SetVolume(v) if v.pct > 100 => Err(Refusal::bad_request("the volume is 0 to 100")),
            Op::SetVolume(v) => self.push(Task::SetVolume(v.pct)),
            Op::Step(s) => self.push(Task::Step(s.up)),
            Op::SetMute(m) => self.push(Task::SetMute(m.mode())),
        }
    }

    fn finish(&mut self, f: Finished) -> Option<Vec<u8>> {
        match f.reading {
            Some(Ok(r)) => {
                (self.state.available, self.state.volume, self.state.muted, self.state.output) = (true, r.volume, r.muted, r.output);
                self.state.problem.clear();
                self.trusted = self.bell.is_some();
            }
            Some(Err(why)) => {
                (self.state.available, self.state.problem) = (false, why);
                self.trusted = false;
            }
            None => {}
        }
        if f.asked {
            self.asked -= 1;
        }
        self.state.busy = self.asked > 0;
        f.asked.then(|| api::event(Happened::Done(Done { error: f.result.err().unwrap_or_default() })))
    }

    fn ring_bell(&mut self, now: Instant) {
        self.retry_at = None;
        match (self.open_bell)() {
            Ok(bell) => {
                self.bell = Some(bell);
                self.read_at.get_or_insert(now);
            }
            Err(e) => {
                if self.bell_failures == 0 {
                    eprintln!("pupin-system: sound: pactl: {e}");
                }
                self.bell_failed(now);
            }
        }
    }

    /// A start that failed, or a bell that stopped before it rang (PipeWire not up): try again
    /// later, a few times.
    fn bell_failed(&mut self, now: Instant) {
        self.bell = None;
        self.trusted = false;
        self.retry_at = BELL_RETRIES.get(self.bell_failures).map(|wait| now + *wait);
        self.bell_failures += 1;
    }
}

impl Engine for SoundEngine {
    fn name(&self) -> &'static str {
        api::NAME
    }

    fn needs_control(&self, call: &[u8]) -> bool {
        api::needs_control(call)
    }

    fn handle(&mut self, call: &[u8], now: Instant) -> Result<Outcome, Refusal> {
        let op = api::decode(call).ok_or_else(|| Refusal::bad_request("not a sound call"))?;
        if self.watched && self.bell.is_none() && self.retry_at.is_none() {
            self.bell_failures = 0;
            self.ring_bell(now);
        }
        let before = self.state.clone();
        self.change(op)?;
        let changed = (self.state != before).then(|| api::event(Happened::State(self.state.clone())));
        Ok(Outcome { reply: self.state.encode_to_vec(), events: changed.into_iter().collect() })
    }

    fn fds(&self) -> Vec<RawFd> {
        [Some(self.jobs.as_raw_fd()), self.bell.as_ref().map(|b| b.fd())].into_iter().flatten().collect()
    }

    fn deadline(&self) -> Option<Instant> {
        [self.read_at, self.retry_at].into_iter().flatten().min()
    }

    fn watched(&mut self, anyone: bool) {
        self.watched = anyone;
        self.trusted = false;
        self.read_at = None;
        self.retry_at = None;
        self.bell_failures = 0;
        self.bell = None;
        if anyone {
            self.ring_bell(Instant::now());
        }
    }

    fn ready(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let before = self.state.clone();
        let done: Vec<Vec<u8>> = self.jobs.finished().into_iter().filter_map(|f| self.finish(f)).collect();
        match self.bell.as_mut().map(|b| b.rung()) {
            Some(Some(true)) => {
                self.bell_failures = 0;
                self.trusted = false;
                self.read_at.get_or_insert(now + SETTLE);
            }
            Some(None) => self.bell_failed(now),
            Some(Some(false)) | None => {}
        }
        if self.retry_at.is_some_and(|t| now >= t) {
            self.ring_bell(now);
        }
        if self.read_at.is_some_and(|t| now >= t) {
            self.read_at = None;
            let _ = self.push(Task::Read(false));
        }
        let state = (self.state != before).then(|| api::event(Happened::State(self.state.clone())));
        state.into_iter().chain(done).collect()
    }

    fn busy(&self) -> bool {
        self.jobs.queued() > 0 || self.read_at.is_some() || self.retry_at.is_some()
    }
}

#[cfg(test)]
mod tests;
