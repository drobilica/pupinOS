//! The power engine: the battery and its alarms, power off and reboot.

mod alarms;
mod gauge;
mod shutdown;

use crate::uevents::Uevents;
use alarms::Alarms;
use prost::Message;
use pupin_engine::api::power::{self as api, Happened, Op, Shutdown, State};
use pupin_engine::{Engine, FailureCode, Outcome, Refusal};
use shutdown::ShutdownJob;
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

/// How often the gauge is read while watched when its uevents cannot be had.
const READ_WITHOUT_UEVENTS: Duration = Duration::from_secs(60);

type ShutdownCommand = fn(Shutdown) -> Option<Command>;

pub struct PowerEngine {
    supplies: PathBuf,
    shutdown_command: ShutdownCommand,
    alarms: Alarms,
    state: State,
    uevents: Option<Uevents>,
    next_read: Option<Instant>,
    job: Option<ShutdownJob>,
}

impl Default for PowerEngine {
    fn default() -> Self {
        PowerEngine::new(PathBuf::from(gauge::SUPPLIES), shutdown::systemctl)
    }
}

impl PowerEngine {
    fn new(supplies: PathBuf, shutdown_command: ShutdownCommand) -> PowerEngine {
        PowerEngine { supplies, shutdown_command, alarms: Alarms::default(), state: State::default(), uevents: None, next_read: None, job: None }
    }

    /// Reads the gauge; the new state as an event when anything changed.
    fn refresh(&mut self, now: Instant) -> Option<Vec<u8>> {
        let battery = gauge::battery(&self.supplies);
        self.alarms.update(battery.as_ref(), now);
        if self.next_read.is_some() {
            self.next_read = Some(now + READ_WITHOUT_UEVENTS);
        }
        self.publish(State { battery, low: self.alarms.low, empty: self.alarms.empty, shutdown: self.state.shutdown })
    }

    fn publish(&mut self, state: State) -> Option<Vec<u8>> {
        (state != self.state).then(|| {
            self.state = state;
            api::event(Happened::State(self.state.clone()))
        })
    }

    fn publish_shutdown(&mut self, kind: Shutdown) -> Option<Vec<u8>> {
        self.publish(State { shutdown: kind as i32, ..self.state.clone() })
    }

    fn start_shutdown(&mut self, kind: Shutdown, now: Instant) -> Result<Outcome, Refusal> {
        match &self.job {
            Some(job) if job.kind != kind => return Err(Refusal::new(FailureCode::Busy, "another shutdown is under way")),
            Some(_) => {}
            None => {
                let command = (self.shutdown_command)(kind).ok_or_else(|| Refusal::bad_request("no such shutdown"))?;
                let job = ShutdownJob::start(kind, command, now).map_err(|e| Refusal::new(FailureCode::Unknown, format!("systemctl: {e}")))?;
                self.job = Some(job);
            }
        }
        let changed = self.publish_shutdown(kind);
        Ok(Outcome { reply: self.state.encode_to_vec(), events: changed.into_iter().collect() })
    }

    fn follow_job(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let Some(job) = self.job.as_mut() else { return Vec::new() };
        let Err(why) = job.progress(now) else { return Vec::new() };
        self.job = None;
        let mut events: Vec<Vec<u8>> = self.publish_shutdown(Shutdown::None).into_iter().collect();
        events.push(api::event(Happened::ShutdownFailed(why)));
        events
    }
}

impl Engine for PowerEngine {
    fn name(&self) -> &'static str {
        api::NAME
    }

    fn needs_control(&self, call: &[u8]) -> bool {
        api::needs_control(call)
    }

    fn handle(&mut self, call: &[u8], now: Instant) -> Result<Outcome, Refusal> {
        match api::decode(call).ok_or_else(|| Refusal::bad_request("not a power call"))? {
            Op::Get(_) => {
                let changed = self.refresh(now);
                Ok(Outcome { reply: self.state.encode_to_vec(), events: changed.into_iter().collect() })
            }
            Op::PowerOff(_) => self.start_shutdown(Shutdown::PowerOff, now),
            Op::Reboot(_) => self.start_shutdown(Shutdown::Reboot, now),
        }
    }

    fn fds(&self) -> Vec<RawFd> {
        self.uevents.iter().map(|u| u.as_raw_fd()).chain(self.job.as_ref().and_then(|j| j.fd())).collect()
    }

    fn deadline(&self) -> Option<Instant> {
        [self.next_read, self.alarms.deadline(), self.job.as_ref().map(|j| j.deadline())].into_iter().flatten().min()
    }

    fn watched(&mut self, anyone: bool) {
        self.uevents = None;
        self.next_read = None;
        if !anyone {
            return;
        }
        match Uevents::open() {
            Ok(u) => self.uevents = Some(u),
            Err(e) => {
                eprintln!("pupin-system: power: no uevents ({e}), reading the gauge every minute");
                self.next_read = Some(Instant::now() + READ_WITHOUT_UEVENTS);
            }
        }
    }

    fn ready(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let mut events = self.follow_job(now);
        let uevent = self.uevents.as_ref().is_some_and(|u| u.any_about("power_supply"));
        let due = [self.next_read, self.alarms.deadline()].into_iter().flatten().any(|t| now >= t);
        if uevent || due {
            events.extend(self.refresh(now));
        }
        events
    }

    fn busy(&self) -> bool {
        self.job.is_some()
    }
}

#[cfg(test)]
mod tests;
