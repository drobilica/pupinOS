use super::DisplayEngine;
use prost::Message;
use pupin_engine::Engine;
use pupin_engine::api::display::{self as api, Get, Light, Op, SetBrightness, SetLight, SetScreenOff, SetTheme, State};
use pupin_gfx::power::Backlight;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pupin-system-display-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("backlight")).unwrap();
    std::fs::write(d.join("backlight/max_brightness"), "100\n").unwrap();
    std::fs::write(d.join("backlight/brightness"), "77\n").unwrap();
    d
}

fn engine(d: &Path) -> DisplayEngine {
    DisplayEngine::new(d.join("display.conf"), Backlight::at(d.join("backlight")), crate::screen::Screen::new(Instant::now()))
}

fn level(d: &Path) -> String {
    std::fs::read_to_string(d.join("backlight/brightness")).unwrap().trim().to_string()
}

fn call(e: &mut DisplayEngine, op: Op) -> (State, usize) {
    let out = e.handle(&api::call(op), Instant::now()).unwrap();
    (State::decode(out.reply.as_slice()).unwrap(), out.events.len())
}

fn light(l: Light) -> Op {
    Op::SetLight(SetLight { light: l as i32 })
}

#[test]
fn starts_from_defaults_without_touching_the_backlight() {
    let d = dir("defaults");
    let mut e = engine(&d);
    let (s, events) = call(&mut e, Op::Get(Get {}));
    assert_eq!((s.brightness, s.screen_off_s, s.theme.as_str(), s.light()), (60, 60, "Console", Light::On));
    assert_eq!(s.themes, ["Instrument", "Console"]);
    assert_eq!(events, 0);
    assert_eq!(level(&d), "77", "no flash when the engine starts");
}

#[test]
fn settings_are_kept_and_readable_by_apps() {
    let d = dir("keep");
    let mut e = engine(&d);
    call(&mut e, Op::SetTheme(SetTheme { name: "instrument".into() }));
    call(&mut e, Op::SetBrightness(SetBrightness { pct: 5 }));
    let (s, events) = call(&mut e, Op::SetScreenOff(SetScreenOff { seconds: 0 }));
    assert_eq!((s.theme.as_str(), s.brightness, s.screen_off_s, events), ("Instrument", 10, 0, 1));
    let conf = std::fs::read_to_string(d.join("display.conf")).unwrap();
    assert_eq!(pupin_gfx::theme::theme_line(&conf), Some("Instrument"));
    let (again, _) = call(&mut engine(&d), Op::Get(Get {}));
    assert_eq!((again.theme.as_str(), again.brightness, again.screen_off_s), ("Instrument", 10, 0));
    let refused = engine(&d).handle(&api::call(Op::SetTheme(SetTheme { name: "Neon".into() })), Instant::now());
    assert!(refused.is_err());
}

#[test]
fn the_light_sets_the_backlight_level() {
    let d = dir("light");
    let mut e = engine(&d);
    call(&mut e, light(Light::On));
    assert_eq!(level(&d), "60");
    call(&mut e, light(Light::Dim));
    assert_eq!(level(&d), "20");
    call(&mut e, light(Light::Off));
    assert_eq!(level(&d), "0");
    call(&mut e, Op::SetBrightness(SetBrightness { pct: 90 }));
    assert_eq!(level(&d), "0", "brightness waits while the screen is off");
    let (s, _) = call(&mut e, light(Light::On));
    assert_eq!((level(&d).as_str(), s.light()), ("90", Light::On));
    call(&mut e, Op::SetBrightness(SetBrightness { pct: 15 }));
    call(&mut e, light(Light::Dim));
    assert_eq!(level(&d), "15", "dimmed is never brighter than on");
}
