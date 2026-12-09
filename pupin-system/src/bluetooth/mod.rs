//! The Bluetooth engine: the radio, devices nearby and paired, pairing with its code prompts,
//! connecting and forgetting, and watching for item trackers, through BlueZ.

mod bluez;
mod props;
mod trackers;
mod tracker_sound;

use bluez::{Bluez, BluezThread, Cmd, News, Reply, Task};
use prost::Message;
use props::Adapter;
use pupin_engine::api::bluetooth::{self as api, Device, Done, Happened, Job, Op, Prompt, PromptKind, Signal, State, TrackerKind};
use pupin_engine::{Engine, FailureCode, Outcome, Refusal};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::os::fd::RawFd;
use std::time::{Duration, Instant};
use trackers::{Book, Heard};

/// More waiting jobs than this are refused as busy.
const MAX_JOBS: usize = 4;
const SCAN_DEFAULT: u32 = 10;
const SCAN_MAX: u32 = 60;
/// Device list and signal changes go out at most this often.
const COALESCE: Duration = Duration::from_secs(1);
/// The located device's readings go out at most this often.
const SIGNAL_GAP: Duration = Duration::from_millis(250);
const ENDED_FOR_PAIRING: &str = "ended for a pairing or connect";

struct Queued {
    job: Job,
    address: String,
    task: Task,
    /// Answers the pairing prompt ahead, for scripts.
    answer: Option<Reply>,
}

struct Running {
    job: Job,
    address: String,
    answer: Option<Reply>,
}

struct Known {
    device: Device,
    /// BlueZ still has it; found ones stay listed until the next scan.
    present: bool,
    separation_seen: Option<Instant>,
}

pub struct BluetoothEngine {
    bluez: Box<dyn Bluez>,
    open: bool,
    watched: bool,
    /// The snapshot asked for when the link opened has not come yet.
    reading: bool,
    adapter: Option<Adapter>,
    devices: BTreeMap<String, Known>,
    /// Found in the current or last scan.
    found: HashSet<String>,
    queue: VecDeque<Queued>,
    running: Option<Running>,
    scan_until: Option<Instant>,
    watch_until: Option<Instant>,
    /// The trackers heard while the host lives.
    book: Book,
    /// The address or tracker id a watch locates.
    locate: String,
    signal_sent: Option<Instant>,
    sound_after: Option<Instant>,
    /// When the last call or news came: the state's times count to it, so time passing alone
    /// sends no state event.
    as_of: Instant,
    prompt: Option<Prompt>,
    /// The state watchers last got.
    sent: State,
    /// A coalesced state event is due then.
    send_at: Option<Instant>,
    /// Dones and other events that go out at once.
    urgent: Vec<Vec<u8>>,
}

impl BluetoothEngine {
    pub fn system() -> BluetoothEngine {
        BluetoothEngine::new(Box::new(BluezThread::start().unwrap_or_else(|e| crate::fail(&format!("bluetooth: {e}")))))
    }

    fn new(bluez: Box<dyn Bluez>) -> BluetoothEngine {
        BluetoothEngine {
            bluez,
            open: false,
            watched: false,
            reading: false,
            adapter: None,
            devices: BTreeMap::new(),
            found: HashSet::new(),
            queue: VecDeque::new(),
            running: None,
            scan_until: None,
            watch_until: None,
            book: Book::default(),
            locate: String::new(),
            signal_sent: None,
            sound_after: None,
            as_of: Instant::now(),
            prompt: None,
            sent: State::default(),
            send_at: None,
            urgent: Vec::new(),
        }
    }

    fn open(&mut self) {
        if !self.open {
            self.open = true;
            self.reading = true;
            self.bluez.send(Cmd::Open);
        }
    }

    fn state(&self) -> State {
        let (job, job_address) = match (&self.running, self.reading) {
            (Some(r), _) => (r.job, r.address.clone()),
            (None, true) => (Job::Reading, String::new()),
            (None, false) => (Job::None, String::new()),
        };
        let mut devices: Vec<Device> = self.devices.values().map(|k| k.device.clone()).collect();
        devices.sort_by_key(|d| (!d.paired, std::cmp::Reverse(d.rssi.unwrap_or(i32::MIN)), d.address.clone()));
        let a = self.adapter.clone().unwrap_or_default();
        State {
            present: self.adapter.is_some(),
            radio: a.powered,
            address: a.address,
            name: a.name,
            scanning: self.scan_until.is_some(),
            job: job as i32,
            job_address,
            prompt: self.prompt.clone(),
            devices,
            watch_secs_left: self.watch_until.map_or(0, |t| t.saturating_duration_since(self.as_of).as_secs_f32().ceil() as u32),
            trackers: self.book.present(self.as_of),
            tracker_sound_supported: true,
            tracker_sound_address: self.sound_ready_address(self.as_of).unwrap_or_default(),
        }
    }

    fn done(&mut self, job: Job, address: String, error: String) {
        self.urgent.push(api::event(Happened::Done(Done { job: job as i32, address, error, ..Done::default() })));
    }

    fn enqueue(&mut self, job: Job, address: String, task: Task, answer: Option<Reply>) -> Result<(), Refusal> {
        if self.queue.len() >= MAX_JOBS {
            return Err(Refusal::new(FailureCode::Busy, "Bluetooth is busy"));
        }
        self.queue.push_back(Queued { job, address, task, answer });
        Ok(())
    }

    fn start_next(&mut self) {
        if self.running.is_some() {
            return;
        }
        let Some(q) = self.queue.pop_front() else { return };
        if matches!(q.task, Task::TrackerSound(_, _)) {
            self.stop_scan();
            self.stop_watch("");
        } else if matches!(q.task, Task::Pair(_) | Task::Connect(_)) {
            self.stop_scan();
            self.stop_watch(ENDED_FOR_PAIRING);
        }
        self.bluez.send(Cmd::Run(q.task));
        self.running = Some(Running { job: q.job, address: q.address, answer: q.answer });
    }

    /// A pairing or connect has the radio; a scan would only slow it down.
    fn radio_taken(&self) -> bool {
        self.running.iter().map(|r| r.job).chain(self.queue.iter().map(|q| q.job)).any(|j| matches!(j, Job::Pairing | Job::Connecting | Job::TrackerSound))
    }

    fn can_listen(&self) -> Result<(), Refusal> {
        if !self.reading && !self.adapter.as_ref().is_some_and(|a| a.powered) {
            return Err(Refusal::bad_request("Bluetooth is off"));
        }
        if self.radio_taken() {
            return Err(Refusal::new(FailureCode::Busy, "Bluetooth is pairing or connecting"));
        }
        Ok(())
    }

    fn start_scan(&mut self, seconds: u32, now: Instant) -> Result<(), Refusal> {
        self.can_listen()?;
        let seconds = if seconds == 0 { SCAN_DEFAULT } else { seconds.min(SCAN_MAX) };
        if self.scan_until.is_none() {
            self.devices.retain(|_, k| k.present);
            self.found.clear();
            self.bluez.send(Cmd::Scan(true));
        }
        self.scan_until = Some(now + Duration::from_secs(seconds.into()));
        Ok(())
    }

    fn stop_scan(&mut self) {
        if self.scan_until.take().is_some() {
            self.bluez.send(Cmd::Scan(false));
            self.done(Job::Scanning, String::new(), String::new());
        }
    }

    /// Watches for trackers; one running is extended, never shortened, and takes the new device
    /// to locate.
    fn start_watch(&mut self, w: api::Watch, now: Instant) -> Result<(), Refusal> {
        self.can_listen()?;
        let seconds = if w.seconds == 0 { api::WATCH_SECS } else { w.seconds.min(api::WATCH_MAX_SECS) };
        if self.watch_until.is_none() {
            self.bluez.send(Cmd::Watch(true));
        }
        let until = now + Duration::from_secs(seconds.into());
        self.watch_until = Some(self.watch_until.map_or(until, |t| t.max(until)));
        (self.locate, self.signal_sent) = (w.locate, None);
        Ok(())
    }

    /// Ends a watch: its Done carries the trackers heard; the book stays for the next watch.
    fn stop_watch(&mut self, error: &str) {
        if self.watch_until.take().is_some() {
            self.bluez.send(Cmd::Watch(false));
            self.locate.clear();
            let trackers = self.book.present(self.as_of);
            self.urgent.push(api::event(Happened::Done(Done { job: Job::Watching as i32, error: error.into(), trackers, ..Done::default() })));
        }
    }

    /// A device's advert, while watching: trackers into the book, the located one's signal out.
    fn heard(&mut self, d: &Device, now: Instant) {
        let (Some(_), Some(rssi)) = (self.watch_until, d.rssi) else { return };
        if d.tracker() != TrackerKind::None {
            let h = Heard { address: &d.address, name: &d.name, rssi, kind: d.tracker(), separated: d.separated };
            if let Some(t) = self.book.hear(&h, now) {
                self.urgent.push(api::event(Happened::Tracker(t)));
            }
        }
        let located = !self.locate.is_empty() && (self.locate == d.address || self.book.resolve(&self.locate) == d.address);
        if located && self.signal_sent.is_none_or(|t| now >= t + SIGNAL_GAP) {
            self.signal_sent = Some(now);
            let id = self.book.id_of(&d.address).unwrap_or(&d.address).to_string();
            self.urgent.push(api::event(Happened::Signal(Signal { id, address: d.address.clone(), rssi })));
        }
    }

    fn sound_deadline(&self, address: &str, now: Instant) -> Option<Instant> {
        let current = self.devices.get(address)?;
        let selected = !self.locate.is_empty() && (self.locate == address || self.book.id_of(address) == Some(self.locate.as_str()));
        if !selected || !current.present || current.device.connected || current.device.paired
            || current.device.separated != Some(true) || !self.book.sound_target(address, now)
            || self.watch_until.is_none_or(|until| now >= until) || self.running.is_some()
            || !self.queue.is_empty() || self.sound_after.is_some_and(|t| now < t)
        {
            return None;
        }
        current.separation_seen.map(|seen| seen + Duration::from_secs(10)).filter(|deadline| now < *deadline)
    }

    fn sound_ready_address(&self, now: Instant) -> Option<String> {
        let mut eligible = self.devices.keys().filter(|address| self.sound_deadline(address, now).is_some());
        let only = eligible.next()?;
        eligible.next().is_none().then(|| only.clone())
    }

    fn tracker_sound(&mut self, address: String, now: Instant) -> Result<(), Refusal> {
        self.can_listen()?;
        let Some(deadline) = self.sound_deadline(&address, now).filter(|_| self.sound_ready_address(now).as_deref() == Some(address.as_str())) else {
            return Err(Refusal::bad_request("tracker is not ready to beep"));
        };
        self.sound_after = Some(now + Duration::from_secs(60));
        self.enqueue(Job::TrackerSound, address.clone(), Task::TrackerSound(address, deadline), None)
    }

    fn change(&mut self, op: Op, now: Instant) -> Result<(), Refusal> {
        match op {
            Op::Get(_) => Ok(()),
            Op::Scan(s) => self.start_scan(s.seconds, now),
            Op::StopScan(_) => {
                self.stop_scan();
                self.stop_watch("");
                Ok(())
            }
            Op::Watch(w) => self.start_watch(w, now),
            Op::TrackerSound(request) => self.tracker_sound(request.address, now),
            Op::SetRadio(r) => self.enqueue(if r.on { Job::TurningOn } else { Job::TurningOff }, String::new(), Task::Radio(r.on), None),
            Op::Pair(p) => {
                let answer = if p.confirm { Some(Reply::Yes) } else { p.code.map(Reply::Code) };
                self.enqueue(Job::Pairing, p.address.clone(), Task::Pair(p.address), answer)
            }
            Op::Answer(a) => {
                if self.prompt.as_ref().is_none_or(|p| p.kind() == PromptKind::Show) {
                    return Err(Refusal::bad_request("nothing to answer"));
                }
                let reply = match (a.accept, a.code) {
                    (false, _) => Reply::No,
                    (true, code) if code.is_empty() => Reply::Yes,
                    (true, code) => Reply::Code(code),
                };
                self.bluez.send(Cmd::Answer(reply));
                self.prompt = None;
                Ok(())
            }
            Op::Connect(c) => self.enqueue(Job::Connecting, c.address.clone(), Task::Connect(c.address), None),
            Op::Disconnect(d) => self.enqueue(Job::Disconnecting, d.address.clone(), Task::Disconnect(d.address), None),
            Op::Forget(f) => self.enqueue(Job::Forgetting, f.address.clone(), Task::Forget(f.address), None),
            Op::Reset(_) => self.enqueue(Job::Resetting, String::new(), Task::Reset, None),
        }
    }

    /// Takes the BlueZ thread's news; true when watchers should hear at once.
    fn take(&mut self, news: News, now: Instant) -> bool {
        match news {
            News::Snapshot(adapter, devices) => {
                self.adapter = adapter;
                self.devices = devices.into_iter().map(|d| (d.address.clone(), Known { device: d, present: true, separation_seen: None })).collect();
                if std::mem::take(&mut self.reading) {
                    self.done(Job::Reading, String::new(), String::new());
                }
                true
            }
            News::Adapter(a) => {
                if !a.powered {
                    self.devices.retain(|_, k| k.present);
                    self.found.clear();
                    self.stop_scan();
                    self.stop_watch("Bluetooth is off");
                }
                self.adapter = Some(a);
                true
            }
            News::Device { device: d, heard, separation_at } => {
                if heard {
                    self.heard(&d, now);
                }
                let link_changed = self.devices.get(&d.address).is_some_and(|k| (k.device.paired, k.device.connected) != (d.paired, d.connected));
                if self.scan_until.is_some() {
                    self.found.insert(d.address.clone());
                }
                let separation_seen = if d.separated != Some(true) {
                    None
                } else if heard && separation_at.is_some() {
                    separation_at
                } else {
                    self.devices.get(&d.address).and_then(|k| k.separation_seen)
                };
                self.devices.insert(d.address.clone(), Known { device: d, present: true, separation_seen });
                link_changed
            }
            News::Removed(address) => {
                match self.devices.get_mut(&address) {
                    Some(k) if self.found.contains(&address) => {
                        let d = &mut k.device;
                        (d.paired, d.connected, d.trusted, d.rssi) = (false, false, false, None);
                        k.present = false;
                        k.separation_seen = None;
                    }
                    _ => drop(self.devices.remove(&address)),
                }
                true
            }
            News::ScanFailed(why) => {
                if self.scan_until.take().is_some() {
                    self.done(Job::Scanning, String::new(), why.clone());
                }
                if self.watch_until.is_some() {
                    self.stop_watch(&why);
                }
                true
            }
            News::Prompt(mut p) => {
                p.name = self.devices.get(&p.address).map(|k| k.device.name.clone()).unwrap_or_default();
                let ahead = self.running.as_ref().and_then(|r| r.answer.clone());
                match (ahead, p.kind()) {
                    (Some(Reply::Yes), PromptKind::Confirm) => self.bluez.send(Cmd::Answer(Reply::Yes)),
                    (Some(Reply::Code(c)), PromptKind::EnterPin | PromptKind::EnterPasskey) => self.bluez.send(Cmd::Answer(Reply::Code(c))),
                    _ => self.prompt = Some(p),
                }
                true
            }
            News::PromptGone => {
                self.prompt = None;
                true
            }
            News::Done(result) => {
                if let Some(r) = self.running.take() {
                    self.prompt = None;
                    self.done(r.job, r.address, result.err().unwrap_or_default());
                }
                true
            }
            News::Lost(why) => {
                eprintln!("pupin-system: bluetooth: {why}");
                self.open = false;
                self.adapter = None;
                self.devices.clear();
                self.prompt = None;
                self.found.clear();
                if self.scan_until.take().is_some() {
                    self.done(Job::Scanning, String::new(), why.clone());
                }
                self.stop_watch(&why);
                self.book = Book::default();
                if std::mem::take(&mut self.reading) {
                    self.done(Job::Reading, String::new(), why.clone());
                }
                let failed: Vec<(Job, String)> = self.running.take().map(|r| (r.job, r.address)).into_iter().chain(self.queue.drain(..).map(|q| (q.job, q.address))).collect();
                for (job, address) in failed {
                    self.done(job, address, why.clone());
                }
                true
            }
        }
    }

    /// Nobody watches and nothing runs: the bus link goes, and BlueZ forgets our scan and agent.
    fn close_when_idle(&mut self) {
        if self.open && !self.watched && !self.busy() {
            self.open = false;
            self.bluez.send(Cmd::Close);
        }
    }

    /// A state event now when it matters at once, else within a second; then the Dones.
    fn events(&mut self, urgent: bool, now: Instant) -> Vec<Vec<u8>> {
        let state = self.state();
        let mut events = Vec::new();
        if state != self.sent {
            if urgent || self.send_at.is_some_and(|t| now >= t) {
                events.push(api::event(Happened::State(state.clone())));
                self.sent = state;
                self.send_at = None;
            } else {
                self.send_at.get_or_insert(now + COALESCE);
            }
        } else {
            self.send_at = None;
        }
        events.append(&mut self.urgent);
        events
    }
}

impl Engine for BluetoothEngine {
    fn name(&self) -> &'static str {
        api::NAME
    }

    fn needs_control(&self, call: &[u8]) -> bool {
        api::needs_control(call)
    }

    fn requires_device_user(&self, call: &[u8]) -> bool {
        matches!(api::decode(call), Some(Op::TrackerSound(_)))
    }

    fn handle(&mut self, call: &[u8], now: Instant) -> Result<Outcome, Refusal> {
        let op = api::decode(call).ok_or_else(|| Refusal::bad_request("not a bluetooth call"))?;
        self.as_of = now;
        self.open();
        self.change(op, now)?;
        self.start_next();
        let events = self.events(true, now);
        Ok(Outcome { reply: self.state().encode_to_vec(), events })
    }

    fn fds(&self) -> Vec<RawFd> {
        vec![self.bluez.fd()]
    }

    fn deadline(&self) -> Option<Instant> {
        let ready_expires = self.sound_ready_address(self.as_of).and_then(|address| self.sound_deadline(&address, self.as_of));
        let cooldown = self.sound_after.filter(|until| self.watch_until.is_some() && *until > self.as_of);
        [self.scan_until, self.watch_until, self.send_at, ready_expires, cooldown].into_iter().flatten().min()
    }

    fn watched(&mut self, anyone: bool) {
        self.watched = anyone;
        if anyone {
            self.open();
        }
        self.close_when_idle();
    }

    fn ready(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let previous_ready = self.sound_ready_address(self.as_of);
        self.as_of = now;
        let mut urgent = self.sound_ready_address(now) != previous_ready;
        for news in self.bluez.news() {
            self.as_of = now;
            urgent |= self.take(news, now);
        }
        if self.scan_until.is_some_and(|t| now >= t) {
            self.as_of = now;
            self.stop_scan();
            urgent = true;
        }
        if self.watch_until.is_some_and(|t| now >= t) {
            self.as_of = now;
            self.stop_watch("");
            urgent = true;
        }
        self.start_next();
        let events = self.events(urgent, now);
        self.close_when_idle();
        events
    }

    fn busy(&self) -> bool {
        self.reading || self.running.is_some() || !self.queue.is_empty() || self.scan_until.is_some() || self.watch_until.is_some() || self.prompt.is_some() || self.send_at.is_some()
    }
}

#[cfg(test)]
mod tests;
