use super::pactl::Bell;
use super::wpctl::{Backend, Reading};
use super::{BELL_RETRIES, MAX_JOBS, SETTLE, SoundEngine};
use prost::Message;
use pupin_engine::api::sound::{self as api, Event, Get, Happened, Mute, Op, SetMute, SetVolume, State, Step};
use pupin_engine::{Engine, FailureCode};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Out {
    volume: u32,
    muted: bool,
    calls: Vec<String>,
    /// Reads fail with this.
    gone: Option<String>,
    /// Calls wait while this is set.
    hold: bool,
}

#[derive(Clone)]
struct FakeWpctl(Arc<Mutex<Out>>);

impl FakeWpctl {
    fn out(&self) -> std::sync::MutexGuard<'_, Out> {
        self.0.lock().unwrap()
    }

    fn act(&self, call: String) {
        while self.out().hold {
            std::thread::sleep(Duration::from_millis(2));
        }
        self.out().calls.push(call);
    }
}

impl Backend for FakeWpctl {
    fn read(&self) -> io::Result<Reading> {
        self.act("read".into());
        let o = self.out();
        match &o.gone {
            Some(why) => Err(io::Error::other(why.clone())),
            None => Ok(Reading { volume: o.volume, muted: o.muted, output: "Built-in Audio Stereo".into() }),
        }
    }

    fn set_volume(&self, pct: u32) -> io::Result<()> {
        self.act(format!("volume {pct}"));
        self.out().volume = pct;
        Ok(())
    }

    fn step(&self, up: bool) -> io::Result<()> {
        self.act(format!("step {up}"));
        let mut o = self.out();
        o.volume = if up { (o.volume + 5).min(100) } else { o.volume.saturating_sub(5) };
        Ok(())
    }

    fn set_mute(&self, mode: Mute) -> io::Result<()> {
        self.act(format!("mute {mode:?}"));
        let mut o = self.out();
        o.muted = match mode {
            Mute::Off => false,
            Mute::On => true,
            Mute::Toggle => !o.muted,
        };
        Ok(())
    }
}

/// A bell whose rings the test queues: Some(true) a change, None stopped.
#[derive(Clone, Default)]
struct FakeBell(Rc<RefCell<(VecDeque<Option<bool>>, usize)>>);

impl Bell for FakeBell {
    fn fd(&self) -> RawFd {
        -1
    }

    fn rung(&mut self) -> Option<bool> {
        self.0.borrow_mut().0.pop_front().unwrap_or(Some(false))
    }
}

struct T {
    e: SoundEngine,
    w: FakeWpctl,
    bell: FakeBell,
    /// The bell fails to start while this is set.
    no_pactl: Rc<RefCell<bool>>,
}

fn engine() -> T {
    let w = FakeWpctl(Arc::new(Mutex::new(Out { volume: 60, ..Out::default() })));
    let bell = FakeBell::default();
    let no_pactl = Rc::new(RefCell::new(false));
    let (b, n) = (bell.clone(), no_pactl.clone());
    let e = SoundEngine::new(
        Box::new(w.clone()),
        Box::new(move || {
            b.0.borrow_mut().1 += 1;
            if *n.borrow() { Err(io::Error::other("no pactl")) } else { Ok(Box::new(b.clone()) as Box<dyn Bell>) }
        }),
    );
    T { e, w, bell, no_pactl }
}

impl T {
    fn call(&mut self, op: Op) -> Result<State, FailureCode> {
        self.e.handle(&api::call(op), Instant::now()).map(|o| State::decode(o.reply.as_slice()).unwrap()).map_err(|r| r.code)
    }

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

fn states(events: &[Happened]) -> Vec<State> {
    events.iter().filter_map(|h| if let Happened::State(s) = h { Some(s.clone()) } else { None }).collect()
}

fn dones(events: &[Happened]) -> usize {
    events.iter().filter(|h| matches!(h, Happened::Done(_))).count()
}

#[test]
fn a_watcher_starts_the_bell_and_one_read_then_gets_are_free() {
    let mut t = engine();
    t.e.watched(true);
    let events = t.settle(Instant::now());
    assert!(matches!(&states(&events)[..], [s] if s.available && s.volume == 60 && s.output == "Built-in Audio Stereo"), "{events:?}");
    assert_eq!(dones(&events), 0, "nobody asked for that read");
    let s = t.call(Op::Get(Get {})).unwrap();
    assert!(!s.busy, "trusted while the bell listens");
    assert_eq!(t.w.out().calls, ["read"]);
}

#[test]
fn changes_end_with_a_done_and_held_keys_read_once() {
    let mut t = engine();
    t.e.watched(true);
    t.settle(Instant::now());
    t.w.out().hold = true;
    for _ in 0..3 {
        assert!(t.call(Op::Step(Step { up: true })).unwrap().busy);
    }
    t.w.out().hold = false;
    let events = t.settle(Instant::now());
    assert_eq!(dones(&events), 3);
    assert_eq!(states(&events).last().map(|s| (s.volume, s.busy)), Some((75, false)));
    assert_eq!(t.w.out().calls, ["read", "step true", "step true", "step true", "read"], "only the last step reads");
    t.call(Op::SetMute(SetMute { mode: Mute::Toggle as i32 })).unwrap();
    assert!(states(&t.settle(Instant::now())).iter().any(|s| s.muted));
    assert_eq!(t.call(Op::SetVolume(SetVolume { pct: 101 })).unwrap_err(), FailureCode::BadRequest);
    t.w.out().hold = true;
    for _ in 0..MAX_JOBS {
        t.call(Op::Step(Step { up: false })).unwrap();
    }
    assert_eq!(t.call(Op::Step(Step { up: false })).unwrap_err(), FailureCode::Busy);
    t.w.out().hold = false;
    t.settle(Instant::now());
}

#[test]
fn a_change_elsewhere_is_read_once_it_settles_and_told_only_when_different() {
    let mut t = engine();
    t.e.watched(true);
    t.settle(Instant::now());
    let t0 = Instant::now();
    t.bell.0.borrow_mut().0.push_back(Some(true));
    assert!(t.e.ready(t0).is_empty());
    assert_eq!(t.e.deadline(), Some(t0 + SETTLE));
    assert!(states(&t.settle(t0 + SETTLE)).is_empty(), "the same volume: nothing to tell");
    t.w.out().volume = 30;
    t.bell.0.borrow_mut().0.push_back(Some(true));
    t.e.ready(t0);
    let events = t.settle(t0 + SETTLE);
    assert_eq!(states(&events).iter().map(|s| s.volume).collect::<Vec<_>>(), [30]);
    assert_eq!(dones(&events), 0);
}

#[test]
fn without_pipewire_it_says_why_and_tries_the_bell_a_few_times() {
    let mut t = engine();
    *t.no_pactl.borrow_mut() = true;
    t.w.out().gone = Some("no sound output".into());
    let t0 = Instant::now();
    t.e.watched(true);
    let s = t.call(Op::Get(Get {})).unwrap();
    assert!(s.busy);
    let events = t.settle(Instant::now());
    assert!(matches!(&states(&events)[..], [s] if !s.available && s.problem == "no sound output"));
    let mut now = t0;
    for wait in BELL_RETRIES {
        now += wait + Duration::from_millis(1);
        t.e.ready(now);
    }
    assert_eq!(t.bell.0.borrow().1, 1 + BELL_RETRIES.len(), "a start and four retries");
    assert_eq!(t.e.deadline(), None, "then it stops trying");
    *t.no_pactl.borrow_mut() = false;
    t.w.out().gone = None;
    t.e.watched(true);
    assert!(states(&t.settle(Instant::now())).iter().any(|s| s.available), "a new watcher starts over");
    let stopped = Instant::now();
    for _ in 0..3 {
        t.bell.0.borrow_mut().0.push_back(None);
    }
    t.e.ready(stopped);
    let starts = t.bell.0.borrow().1;
    assert_eq!(t.e.deadline(), Some(stopped + BELL_RETRIES[0]), "a bell that stops waits before it starts again");
    t.e.ready(stopped + BELL_RETRIES[0]);
    assert_eq!(t.bell.0.borrow().1, starts + 1);
    t.e.ready(stopped + BELL_RETRIES[0]);
    assert_eq!(t.e.deadline(), Some(stopped + BELL_RETRIES[0] + BELL_RETRIES[1]), "and longer each time it stops at once");
}

#[test]
fn a_change_that_changes_nothing_still_settles() {
    let mut t = engine();
    t.w.out().volume = 100;
    t.e.watched(true);
    t.settle(Instant::now());
    assert!(t.call(Op::Step(Step { up: true })).unwrap().busy);
    let events = t.settle(Instant::now());
    assert!(matches!(&states(&events)[..], [s] if !s.busy && s.volume == 100), "{events:?}");
}
