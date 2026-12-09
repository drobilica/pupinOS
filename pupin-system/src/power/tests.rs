use super::PowerEngine;
use super::alarms::EMPTY_CONFIRM;
use prost::Message;
use pupin_engine::Engine;
use pupin_engine::api::power::{self as api, Event, Get, Happened, Op, PowerOff, Shutdown, State};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn sysfs(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pupin-system-power-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bq27220-0")).unwrap();
    std::fs::create_dir_all(dir.join("usb")).unwrap();
    dir
}

fn gauge(dir: &Path, pct: u32, status: &str, mv: u32) {
    let b = dir.join("bq27220-0");
    for (file, value) in [("capacity", pct.to_string()), ("status", status.into()), ("voltage_now", (mv * 1000).to_string()), ("current_now", "-210000".into())] {
        std::fs::write(b.join(file), format!("{value}\n")).unwrap();
    }
}

fn plug(dir: &Path, online: bool) {
    std::fs::write(dir.join("usb/online"), if online { "1\n" } else { "0\n" }).unwrap();
}

fn get(engine: &mut PowerEngine, now: Instant) -> (State, usize) {
    let outcome = engine.handle(&api::call(Op::Get(Get {})), now).unwrap();
    (State::decode(outcome.reply.as_slice()).unwrap(), outcome.events.len())
}

fn happened(event: &[u8]) -> Happened {
    Event::decode(event).unwrap().happened.unwrap()
}

#[test]
fn reads_the_gauge_and_reports_only_changes() {
    let dir = sysfs("read");
    gauge(&dir, 84, "Discharging", 3950);
    plug(&dir, false);
    let mut engine = PowerEngine::new(dir.clone(), |_| Some(Command::new("true")));
    let now = Instant::now();
    let (state, events) = get(&mut engine, now);
    let battery = state.battery.unwrap();
    assert_eq!((battery.pct, battery.voltage_mv, battery.current_ma), (84, Some(3950), Some(-210)));
    assert!(!battery.supply_online && !state.low && !state.empty);
    assert_eq!(events, 1);
    assert_eq!(get(&mut engine, now).1, 0, "nothing changed");
    plug(&dir, true);
    assert!(get(&mut engine, now).0.battery.unwrap().supply_online);
}

#[test]
fn low_clears_only_when_charging_or_fuller() {
    let dir = sysfs("low");
    plug(&dir, false);
    let mut engine = PowerEngine::new(dir.clone(), |_| Some(Command::new("true")));
    let now = Instant::now();
    gauge(&dir, 15, "Discharging", 3600);
    assert!(get(&mut engine, now).0.low);
    gauge(&dir, 17, "Discharging", 3600);
    assert!(get(&mut engine, now).0.low, "a little fuller is still low");
    gauge(&dir, 17, "Charging", 3600);
    assert!(!get(&mut engine, now).0.low);
}

#[test]
fn empty_needs_two_readings_and_a_low_cell() {
    let dir = sysfs("empty");
    plug(&dir, false);
    let mut engine = PowerEngine::new(dir.clone(), |_| Some(Command::new("true")));
    engine.watched(true);
    let start = Instant::now();
    gauge(&dir, 8, "Discharging", 3500);
    assert!(!get(&mut engine, start).0.empty);
    assert_ne!(engine.deadline(), Some(start + EMPTY_CONFIRM), "8% must not start confirmation");
    gauge(&dir, 7, "Discharging", 3900);
    assert!(!get(&mut engine, start).0.empty, "the cell disagrees");
    gauge(&dir, 7, "Discharging", 3500);
    assert!(!get(&mut engine, start).0.empty, "one reading is not enough");
    assert_eq!(engine.deadline(), Some(start + EMPTY_CONFIRM));
    let events = engine.ready(start + EMPTY_CONFIRM);
    match events.iter().map(|e| happened(e)).next_back() {
        Some(Happened::State(s)) => assert!(s.empty),
        other => panic!("{other:?}"),
    }
    gauge(&dir, 9, "Discharging", 3500);
    assert!(get(&mut engine, start + EMPTY_CONFIRM).0.empty, "stays empty until charging or fuller");
    gauge(&dir, 10, "Discharging", 3500);
    assert!(!get(&mut engine, start + EMPTY_CONFIRM).0.empty, "clears at 10%");
    gauge(&dir, 7, "Discharging", 3500);
    assert!(!get(&mut engine, start + EMPTY_CONFIRM).0.empty);
    assert!(get(&mut engine, start + EMPTY_CONFIRM * 2).0.empty);
    plug(&dir, true);
    assert!(!get(&mut engine, start + EMPTY_CONFIRM * 2).0.empty);
}

fn wait_for_shutdown_event(engine: &mut PowerEngine, at: Instant) -> Vec<Happened> {
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        let events = engine.ready(at);
        if !events.is_empty() {
            return events.iter().map(|e| happened(e)).collect();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Vec::new()
}

#[test]
fn a_failed_power_off_is_reported() {
    let dir = sysfs("fail");
    let mut engine = PowerEngine::new(dir, |_| Some(Command::new("false")));
    let now = Instant::now();
    let outcome = engine.handle(&api::call(Op::PowerOff(PowerOff {})), now).unwrap();
    assert_eq!(State::decode(outcome.reply.as_slice()).unwrap().shutdown, Shutdown::PowerOff as i32);
    assert!(engine.busy() && !engine.fds().is_empty());
    let events = wait_for_shutdown_event(&mut engine, now);
    assert!(matches!(&events[..], [Happened::State(s), Happened::ShutdownFailed(_)] if s.shutdown == Shutdown::None as i32), "{events:?}");
    assert!(!engine.busy());
}

#[test]
fn a_power_off_that_never_happens_is_reported() {
    let dir = sysfs("never");
    let mut engine = PowerEngine::new(dir, |_| Some(Command::new("true")));
    let now = Instant::now();
    engine.handle(&api::call(Op::PowerOff(PowerOff {})), now).unwrap();
    engine.handle(&api::call(Op::PowerOff(PowerOff {})), now).unwrap();
    assert!(wait_for_shutdown_event(&mut engine, now).is_empty(), "systemctl agreed: wait for the system to go down");
    assert!(engine.busy());
    let later = engine.deadline().unwrap();
    let events: Vec<Happened> = engine.ready(later).iter().map(|e| happened(e)).collect();
    assert!(matches!(&events[..], [Happened::State(_), Happened::ShutdownFailed(why)] if why.contains("did not go down")), "{events:?}");
}

#[test]
fn an_unreadable_gauge_keeps_the_alarms() {
    let dir = sysfs("unreadable");
    plug(&dir, false);
    let mut engine = PowerEngine::new(dir.clone(), |_| Some(Command::new("true")));
    let now = Instant::now();
    gauge(&dir, 12, "Discharging", 3600);
    assert!(get(&mut engine, now).0.low);
    std::fs::remove_file(dir.join("bq27220-0/capacity")).unwrap();
    let (state, _) = get(&mut engine, now);
    assert!(state.battery.is_none() && state.low, "a failed read is not a new spell");
}

#[test]
fn one_shutdown_at_a_time() {
    let dir = sysfs("one");
    let mut engine = PowerEngine::new(dir, |_| Some(Command::new("true")));
    let now = Instant::now();
    engine.handle(&api::call(Op::PowerOff(PowerOff {})), now).unwrap();
    let refusal = engine.handle(&api::call(Op::Reboot(api::Reboot {})), now).err().expect("a reboot while powering off");
    assert_eq!(refusal.code, pupin_engine::FailureCode::Busy);
}

#[test]
fn shutdowns_go_through_logind_and_the_reboot_unit() {
    let args = |kind| super::shutdown::systemctl(kind).map(|c| c.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>());
    assert_eq!(args(Shutdown::PowerOff).unwrap(), ["--no-ask-password", "--no-block", "poweroff"]);
    assert_eq!(args(Shutdown::Reboot).unwrap(), ["--no-ask-password", "--no-block", "start", "pupinos-reboot.service"]);
    assert!(args(Shutdown::None).is_none());
}
