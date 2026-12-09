use super::bluez::{Bluez, Cmd, News, Reply, Task};
use super::props::Adapter;
use super::{BluetoothEngine, MAX_JOBS};
use prost::Message;
use pupin_engine::api::bluetooth::{self as api, Answer, Connect, Device, Done, Event, Get, Happened, Job, Op, Pair, Prompt, PromptKind, Reset, Scan, Signal, StopScan, State, TrackerKind, Watch};
use pupin_engine::{Engine, FailureCode};
use std::cell::RefCell;
use std::os::fd::RawFd;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Stands in for the BlueZ thread: records commands, hands over scripted news.
#[derive(Clone, Default)]
struct Script(Rc<RefCell<(Vec<Cmd>, Vec<News>)>>);

impl Script {
    fn say(&self, news: News) {
        self.0.borrow_mut().1.push(news);
    }

    fn sent(&self) -> Vec<Cmd> {
        std::mem::take(&mut self.0.borrow_mut().0)
    }
}

impl Bluez for Script {
    fn send(&mut self, cmd: Cmd) {
        self.0.borrow_mut().0.push(cmd);
    }

    fn news(&mut self) -> Vec<News> {
        std::mem::take(&mut self.0.borrow_mut().1)
    }

    fn fd(&self) -> RawFd {
        -1
    }
}

const BUDS: &str = "AA:BB:CC:DD:EE:01";
const SPEAKER: &str = "AA:BB:CC:DD:EE:02";

fn dev(address: &str, name: &str, paired: bool, rssi: Option<i32>) -> Device {
    Device { address: address.into(), name: name.into(), paired, connected: paired, rssi, ..Device::default() }
}

fn adapter(powered: bool) -> Adapter {
    Adapter { address: "B8:27:EB:00:00:01".into(), name: "cardputer".into(), powered, discovering: false }
}

struct T {
    e: BluetoothEngine,
    bz: Script,
}

/// An engine with an open link and the Earbuds paired.
fn engine() -> T {
    let bz = Script::default();
    let mut e = BluetoothEngine::new(Box::new(bz.clone()));
    e.watched(true);
    bz.say(News::Snapshot(Some(adapter(true)), vec![dev(BUDS, "Earbuds", true, Some(-50))]));
    e.ready(Instant::now());
    assert_eq!(bz.sent(), [Cmd::Open]);
    T { e, bz }
}

impl T {
    fn call(&mut self, op: Op) -> Result<(State, Vec<Happened>), FailureCode> {
        let o = self.e.handle(&api::call(op), Instant::now()).map_err(|r| r.code)?;
        Ok((State::decode(o.reply.as_slice()).unwrap(), decode(&o.events)))
    }

    fn ready(&mut self, now: Instant) -> Vec<Happened> {
        decode(&self.e.ready(now))
    }
}

fn decode(events: &[Vec<u8>]) -> Vec<Happened> {
    events.iter().map(|e| Event::decode(e.as_slice()).unwrap().happened.unwrap()).collect()
}

fn dones(events: &[Happened]) -> Vec<Done> {
    events.iter().filter_map(|h| if let Happened::Done(d) = h { Some(d.clone()) } else { None }).collect()
}

fn pair(address: &str, confirm: bool, code: Option<&str>) -> Op {
    Op::Pair(Pair { address: address.into(), confirm, code: code.map(String::from) })
}

fn prompt(kind: PromptKind, code: &str) -> News {
    News::Prompt(Prompt { address: SPEAKER.into(), name: String::new(), kind: kind as i32, code: code.into() })
}

#[test]
fn the_first_snapshot_is_a_read_and_the_list_puts_paired_first() {
    let bz = Script::default();
    let mut e = BluetoothEngine::new(Box::new(bz.clone()));
    let reply = State::decode(e.handle(&api::call(Op::Get(Get {})), Instant::now()).unwrap().reply.as_slice()).unwrap();
    assert_eq!(reply.job(), Job::Reading);
    bz.say(News::Snapshot(Some(adapter(true)), vec![dev(SPEAKER, "Speaker", false, Some(-40)), dev(BUDS, "Earbuds", true, Some(-70))]));
    let events = decode(&e.ready(Instant::now()));
    let Happened::State(s) = &events[0] else { panic!("{events:?}") };
    let order: Vec<&str> = s.devices.iter().map(|d| d.address.as_str()).collect();
    assert_eq!(order, [BUDS, SPEAKER]);
    assert_eq!(dones(&events)[0].job(), Job::Reading);
    assert_eq!(bz.sent(), [Cmd::Open, Cmd::Close], "nobody watches: the link closes once the read is in");
}

#[test]
fn a_confirm_prompt_waits_for_an_answer_and_scripts_answer_ahead() {
    let mut t = engine();
    let (s, _) = t.call(pair(SPEAKER, false, None)).unwrap();
    assert_eq!((s.job(), s.job_address.as_str()), (Job::Pairing, SPEAKER));
    assert_eq!(t.bz.sent(), [Cmd::Run(Task::Pair(SPEAKER.into()))]);
    t.bz.say(News::Device { device: dev(SPEAKER, "Speaker", false, Some(-40)), heard: false, separation_at: None });
    t.bz.say(prompt(PromptKind::Confirm, "731904"));
    let events = t.ready(Instant::now());
    assert!(matches!(&events[0], Happened::State(s) if s.prompt.as_ref().is_some_and(|p| p.code == "731904" && p.name == "Speaker")), "{events:?}");
    t.call(Op::Answer(Answer { accept: true, code: String::new() })).unwrap();
    assert_eq!(t.bz.sent(), [Cmd::Answer(Reply::Yes)]);
    assert_eq!(t.call(Op::Answer(Answer { accept: true, code: String::new() })).unwrap_err(), FailureCode::BadRequest, "no prompt open");
    t.bz.say(News::Done(Ok(())));
    assert_eq!(dones(&t.ready(Instant::now())), [Done { job: Job::Pairing as i32, address: SPEAKER.into(), ..Done::default() }]);

    t.call(pair(SPEAKER, true, None)).unwrap();
    t.bz.sent();
    t.bz.say(prompt(PromptKind::Confirm, "111111"));
    t.ready(Instant::now());
    assert_eq!(t.bz.sent(), [Cmd::Answer(Reply::Yes)], "answered ahead");
    assert!(t.e.state().prompt.is_none());
    t.bz.say(News::Done(Err("wrong code".into())));
    assert_eq!(dones(&t.ready(Instant::now()))[0].error, "wrong code");

    t.call(pair(SPEAKER, false, Some("0000"))).unwrap();
    t.bz.sent();
    t.bz.say(prompt(PromptKind::EnterPin, ""));
    t.ready(Instant::now());
    assert_eq!(t.bz.sent(), [Cmd::Answer(Reply::Code("0000".into()))]);
}

#[test]
fn a_shown_code_needs_no_answer_and_a_refusal_goes_to_bluez() {
    let mut t = engine();
    t.call(pair(SPEAKER, false, None)).unwrap();
    t.bz.sent();
    t.bz.say(prompt(PromptKind::Show, "482913"));
    t.ready(Instant::now());
    assert_eq!(t.e.state().prompt.map(|p| p.code), Some("482913".into()));
    assert_eq!(t.call(Op::Answer(Answer { accept: false, code: String::new() })).unwrap_err(), FailureCode::BadRequest);
    t.bz.say(News::PromptGone);
    t.bz.say(prompt(PromptKind::EnterPasskey, ""));
    t.ready(Instant::now());
    t.call(Op::Answer(Answer { accept: false, code: String::new() })).unwrap();
    assert_eq!(t.bz.sent(), [Cmd::Answer(Reply::No)]);
}

#[test]
fn jobs_queue_and_a_pairing_stops_a_scan() {
    let mut t = engine();
    let t0 = Instant::now();
    let (s, _) = t.call(Op::Scan(Scan { seconds: 0 })).unwrap();
    assert!(s.scanning);
    let ends = t.e.deadline().unwrap();
    assert!(ends >= t0 + Duration::from_secs(10) && ends < t0 + Duration::from_secs(11), "10 s by default");
    assert_eq!(t.bz.sent(), [Cmd::Scan(true)]);
    let (_, events) = t.call(pair(SPEAKER, true, None)).unwrap();
    assert_eq!(t.bz.sent(), [Cmd::Scan(false), Cmd::Run(Task::Pair(SPEAKER.into()))]);
    assert_eq!(dones(&events)[0].job(), Job::Scanning, "the scan ends with its own Done");
    for _ in 0..MAX_JOBS {
        t.call(Op::Connect(Connect { address: BUDS.into() })).unwrap();
    }
    assert_eq!(t.call(Op::Connect(Connect { address: BUDS.into() })).unwrap_err(), FailureCode::Busy);
    t.bz.say(News::Done(Ok(())));
    t.ready(Instant::now());
    assert_eq!(t.bz.sent(), [Cmd::Run(Task::Connect(BUDS.into()))], "the next job starts");
}

#[test]
fn a_scan_ends_by_itself_and_its_finds_stay_listed() {
    let mut t = engine();
    let t0 = Instant::now();
    t.call(Op::Scan(Scan { seconds: 5 })).unwrap();
    t.bz.say(News::Device { device: dev(SPEAKER, "Speaker", false, Some(-60)), heard: false, separation_at: None });
    t.ready(t0);
    t.bz.say(News::Removed(SPEAKER.into()));
    let events = t.ready(t0 + Duration::from_secs(6));
    assert_eq!(dones(&events)[0].job(), Job::Scanning);
    assert!(t.e.state().devices.iter().any(|d| d.address == SPEAKER), "still listed after BlueZ drops it");
    t.call(Op::Scan(Scan { seconds: 5 })).unwrap();
    assert!(!t.e.state().devices.iter().any(|d| d.address == SPEAKER), "a new scan starts clean");
    t.call(Op::StopScan(StopScan {})).unwrap();
    assert_eq!(t.bz.sent().last(), Some(&Cmd::Scan(false)));
    t.bz.say(News::Adapter(adapter(false)));
    t.ready(Instant::now());
    assert_eq!(t.call(Op::Scan(Scan { seconds: 5 })).unwrap_err(), FailureCode::BadRequest, "not with the radio off");
}

#[test]
fn signal_changes_are_coalesced_but_connections_go_out_at_once() {
    let mut t = engine();
    let t0 = Instant::now();
    t.bz.say(News::Device { device: dev(BUDS, "Earbuds", true, Some(-40)), heard: false, separation_at: None });
    assert!(t.ready(t0).is_empty());
    assert_eq!(t.e.deadline(), Some(t0 + Duration::from_secs(1)));
    assert!(matches!(&t.ready(t0 + Duration::from_secs(1))[..], [Happened::State(_)]));
    let mut off = dev(BUDS, "Earbuds", true, Some(-40));
    off.connected = false;
    t.bz.say(News::Device { device: off, heard: false, separation_at: None });
    assert!(matches!(&t.ready(t0 + Duration::from_secs(1))[..], [Happened::State(s)] if !s.devices[0].connected));
}

#[test]
fn reset_forgets_paired_devices_only_and_a_lost_link_fails_the_jobs() {
    let mut t = engine();
    t.bz.say(News::Device { device: dev(SPEAKER, "Speaker", false, None), heard: false, separation_at: None });
    t.ready(Instant::now());
    t.call(Op::Reset(Reset {})).unwrap();
    assert_eq!(t.bz.sent(), [Cmd::Run(Task::Reset)]);
    t.call(Op::Connect(Connect { address: SPEAKER.into() })).unwrap();
    t.bz.say(News::Lost("the bus closed".into()));
    t.call(Op::Scan(Scan { seconds: 5 })).unwrap_err();
    let done = dones(&t.ready(Instant::now()));
    assert_eq!(done.iter().map(|d| (d.job(), d.error.as_str())).collect::<Vec<_>>(), [(Job::Resetting, "the bus closed"), (Job::Connecting, "the bus closed")]);
    assert!(!t.e.state().present);
    t.call(Op::Get(Get {})).unwrap();
    assert_eq!(t.bz.sent(), [Cmd::Open], "the next call opens it again");
}

#[test]
fn a_forgotten_device_that_stays_listed_is_no_longer_paired() {
    let mut t = engine();
    t.call(Op::Scan(Scan { seconds: 5 })).unwrap();
    t.bz.say(News::Device { device: dev(BUDS, "Earbuds", true, Some(-40)), heard: false, separation_at: None });
    t.ready(Instant::now());
    t.bz.say(News::Removed(BUDS.into()));
    t.ready(Instant::now());
    let s = t.e.state();
    let buds = s.devices.iter().find(|d| d.address == BUDS).unwrap();
    assert!(!buds.paired && !buds.connected && buds.rssi.is_none());
}

#[test]
fn scans_wait_for_pairing_and_a_failed_start_ends_the_scan() {
    let mut t = engine();
    t.call(pair(SPEAKER, true, None)).unwrap();
    assert_eq!(t.call(Op::Scan(Scan { seconds: 5 })).unwrap_err(), FailureCode::Busy);
    t.bz.say(News::Done(Ok(())));
    t.ready(Instant::now());
    t.bz.sent();
    t.call(Op::Scan(Scan { seconds: 5 })).unwrap();
    t.bz.say(News::ScanFailed("busy".into()));
    let done = dones(&t.ready(Instant::now()));
    assert_eq!((done[0].job(), done[0].error.as_str()), (Job::Scanning, "busy"));
    assert!(!t.e.state().scanning);
}

#[test]
fn a_lost_link_ends_a_scan_and_a_first_read_with_the_error() {
    let bz = Script::default();
    let mut e = BluetoothEngine::new(Box::new(bz.clone()));
    e.handle(&api::call(Op::Scan(Scan { seconds: 5 })), Instant::now()).unwrap();
    bz.say(News::Lost("no bus".into()));
    let done = dones(&decode(&e.ready(Instant::now())));
    assert_eq!(done.iter().map(|d| d.job()).collect::<Vec<_>>(), [Job::Scanning, Job::Reading], "a scan asked for before the first read is not refused");
}

const TAG: &str = "7A:1C:00:00:00:01";
const TAG_LATER: &str = "7A:1C:00:00:00:02";

fn airtag(address: &str, rssi: i32) -> Device {
    Device { address: address.into(), rssi: Some(rssi), tracker: TrackerKind::AirTag as i32, separated: Some(true), random_address: true, ..Device::default() }
}

fn watch(seconds: u32, locate: &str) -> Op {
    Op::Watch(Watch { seconds, locate: locate.into() })
}

fn trackers(events: &[Happened]) -> Vec<String> {
    events.iter().filter_map(|h| if let Happened::Tracker(t) = h { Some(t.address.clone()) } else { None }).collect()
}

fn signals(events: &[Happened]) -> Vec<Signal> {
    events.iter().filter_map(|h| if let Happened::Signal(s) = h { Some(s.clone()) } else { None }).collect()
}

#[test]
fn a_watch_lists_trackers_extends_and_ends_by_itself() {
    let mut t = engine();
    let t0 = Instant::now();
    let (s, _) = t.call(watch(0, "")).unwrap();
    assert_eq!((s.watch_secs_left, t.bz.sent()), (60, vec![Cmd::Watch(true)]));
    let (s, _) = t.call(watch(30, "")).unwrap();
    assert_eq!((s.watch_secs_left, t.bz.sent()), (60, vec![]), "a shorter watch joins the running one");
    t.call(watch(90, "")).unwrap();
    assert!(t.e.deadline().unwrap() > t0 + Duration::from_secs(89), "a longer one extends it");
    t.bz.say(News::Device { device: airtag(TAG, -60), heard: true, separation_at: None });
    assert_eq!(trackers(&t.ready(t0)), [TAG], "a new tracker is news");
    t.bz.say(News::Device { device: airtag(TAG, -58), heard: true, separation_at: None });
    t.bz.say(News::Device { device: airtag(SPEAKER, -40), heard: true, separation_at: None });
    assert_eq!(trackers(&t.ready(t0 + Duration::from_secs(2))), [SPEAKER], "one heard again is not");
    t.bz.say(News::Device { device: airtag("7A:1C:00:00:00:09", -50), heard: false, separation_at: None });
    t.ready(t0 + Duration::from_secs(3));
    assert_eq!(t.e.state().trackers.len(), 2, "BlueZ's cache alone is no advert");
    let done = dones(&t.ready(t0 + Duration::from_secs(91)));
    assert_eq!((done[0].job(), done[0].error.as_str(), done[0].trackers.len()), (Job::Watching, "", 2));
    assert_eq!(t.bz.sent(), [Cmd::Watch(false)]);
    assert!(!t.e.busy());
    assert_eq!(t.call(Op::Get(Get {})).unwrap().0.trackers.len(), 2, "the trackers stay while the host lives");
}

#[test]
fn locating_sends_signal_readings_at_most_four_a_second_and_follows_a_new_address() {
    let mut t = engine();
    let t0 = Instant::now();
    t.call(watch(60, TAG)).unwrap();
    t.bz.say(News::Device { device: airtag(TAG, -60), heard: true, separation_at: None });
    let first = signals(&t.ready(t0));
    assert_eq!(first, [Signal { id: TAG.into(), address: TAG.into(), rssi: -60 }]);
    t.bz.say(News::Device { device: airtag(TAG, -55), heard: true, separation_at: None });
    assert!(signals(&t.ready(t0 + Duration::from_millis(100))).is_empty());
    t.bz.say(News::Device { device: airtag(TAG, -50), heard: true, separation_at: None });
    assert_eq!(signals(&t.ready(t0 + Duration::from_millis(300)))[0].rssi, -50);
    t.bz.say(News::Device { device: airtag(TAG_LATER, -57), heard: true, separation_at: None });
    let later = signals(&t.ready(t0 + Duration::from_secs(40)));
    assert_eq!(later, [Signal { id: TAG.into(), address: TAG_LATER.into(), rssi: -57 }], "the tag changed its address");
    t.bz.say(News::Device { device: dev(SPEAKER, "Speaker", false, Some(-40)), heard: true, separation_at: None });
    assert!(signals(&t.ready(t0 + Duration::from_secs(41))).is_empty());
}

#[test]
fn scans_and_watches_share_discovery_and_end_together() {
    let mut t = engine();
    t.call(watch(60, "")).unwrap();
    t.call(Op::Scan(Scan { seconds: 10 })).unwrap();
    assert_eq!(t.bz.sent(), [Cmd::Watch(true), Cmd::Scan(true)]);
    let (s, events) = t.call(Op::StopScan(StopScan {})).unwrap();
    assert_eq!(dones(&events).iter().map(Done::job).collect::<Vec<_>>(), [Job::Scanning, Job::Watching]);
    assert_eq!((s.scanning, s.watch_secs_left), (false, 0));
    assert_eq!(t.bz.sent(), [Cmd::Scan(false), Cmd::Watch(false)]);

    t.call(watch(60, "")).unwrap();
    let (_, events) = t.call(pair(SPEAKER, true, None)).unwrap();
    assert_eq!(dones(&events)[0].error, "ended for a pairing or connect");
    assert_eq!(t.call(watch(60, "")).unwrap_err(), FailureCode::Busy, "not while pairing");
    t.bz.say(News::Done(Ok(())));
    t.ready(Instant::now());

    t.call(watch(60, "")).unwrap();
    t.bz.say(News::ScanFailed("org.bluez.Error.NotReady".into()));
    assert_eq!(dones(&t.ready(Instant::now()))[0].error, "org.bluez.Error.NotReady");
    t.call(watch(60, "")).unwrap();
    t.bz.say(News::Adapter(adapter(false)));
    assert_eq!(dones(&t.ready(Instant::now()))[0].error, "Bluetooth is off");
    assert_eq!(t.call(watch(60, "")).unwrap_err(), FailureCode::BadRequest);
}

#[test]
fn tracker_sound_only_targets_a_fresh_selected_separated_tag() {
    let mut t = engine();
    let now = Instant::now();
    let request = |address: &str| api::call(Op::TrackerSound(api::TrackerSound { address: address.into() }));
    assert!(t.e.requires_device_user(&request(TAG)));
    t.call(watch(900, "")).unwrap();
    t.bz.say(News::Device { device: airtag(TAG, -55), heard: true, separation_at: Some(now) });
    t.ready(now);
    assert!(t.e.handle(&request(TAG), now).is_err(), "no explicit selection");
    t.call(watch(900, TAG)).unwrap();
    for minute in 1..=10 {
        t.bz.say(News::Device { device: airtag(TAG, -55), heard: true, separation_at: Some(now + Duration::from_secs(minute * 60)) });
        t.ready(now + Duration::from_secs(minute * 60));
    }
    let warned = now + Duration::from_secs(600);
    assert!(t.e.state().trackers[0].warn);
    assert!(t.e.handle(&request(TAG_LATER), warned).is_err(), "not the selected current address");
    t.bz.say(News::Device { device: airtag(TAG, -55), heard: true, separation_at: None });
    t.ready(warned + Duration::from_secs(11));
    assert!(t.e.handle(&request(TAG), warned + Duration::from_secs(11)).is_err(), "stale separation even with fresh RSSI");
    let mut near = airtag(TAG, -55);
    near.separated = Some(false);
    t.bz.say(News::Device { device: near, heard: true, separation_at: None });
    t.ready(warned + Duration::from_secs(12));
    assert!(t.e.handle(&request(TAG), warned + Duration::from_secs(12)).is_err(), "near-owner not eligible");
    t.bz.say(News::Device { device: airtag(TAG, -55), heard: true, separation_at: Some(warned + Duration::from_secs(13)) });
    t.ready(warned + Duration::from_secs(13));
    assert!(t.e.handle(&request(TAG), warned + Duration::from_secs(13)).is_ok());
    assert!(t.bz.sent().contains(&Cmd::Run(Task::TrackerSound(TAG.into(), warned + Duration::from_secs(23)))));
    assert!(t.e.handle(&request(TAG), warned + Duration::from_secs(14)).is_err(), "no repeated sound");
    t.bz.say(News::Done(Err("unsupported".into())));
    let events = t.ready(warned + Duration::from_secs(15));
    assert!(dones(&events).iter().any(|d| d.job() == Job::TrackerSound && d.error == "unsupported"));
}

#[test]
fn selected_fresh_separated_tag_can_beep_before_the_automatic_warning() {
    let mut t = engine();
    let now = Instant::now();
    t.call(watch(120, TAG)).unwrap();
    t.bz.say(News::Device { device: airtag(TAG, -55), heard: true, separation_at: Some(now) });
    t.ready(now);
    assert!(!t.e.state().trackers[0].warn);
    let request = api::call(Op::TrackerSound(api::TrackerSound { address: TAG.into() }));
    assert!(t.e.handle(&request, now).is_ok());
}

#[test]
fn beep_readiness_expiry_advances_time_without_bluez_news() {
    let mut t = engine();
    let now = Instant::now();
    t.call(watch(120, TAG)).unwrap();
    t.bz.say(News::Device { device: airtag(TAG, -55), heard: true, separation_at: Some(now) });
    t.ready(now);
    assert_eq!(t.e.state().tracker_sound_address, TAG);
    t.ready(now + Duration::from_secs(2));
    assert_eq!(t.e.deadline(), Some(now + Duration::from_secs(10)));
    let events = t.ready(now + Duration::from_secs(10));
    assert!(events.iter().any(|e| matches!(e, Happened::State(s) if s.tracker_sound_address.is_empty())));
    assert!(t.e.deadline().unwrap() > now + Duration::from_secs(10));
    t.bz.say(News::Device { device: airtag(TAG, -55), heard: true, separation_at: Some(now) });
    t.ready(now + Duration::from_secs(11));
    assert!(t.e.state().tracker_sound_address.is_empty(), "queued old report cannot refresh separation");
}
