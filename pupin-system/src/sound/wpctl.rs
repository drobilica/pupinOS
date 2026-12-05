//! The default output's volume through PipeWire's `wpctl`. Every call blocks; the engine runs
//! them on its worker thread.

use crate::tool::Tool;
use pupin_engine::api::sound::Mute;
use std::io;
use std::time::Duration;

const SINK: &str = "@DEFAULT_AUDIO_SINK@";
/// Long enough for PipeWire to start on the first call after boot.
const WAIT: Duration = Duration::from_secs(5);
const STEP: &str = "5%";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    pub volume: u32,
    pub muted: bool,
    pub output: String,
}

pub trait Backend: Send {
    fn read(&self) -> io::Result<Reading>;
    fn set_volume(&self, pct: u32) -> io::Result<()>;
    fn step(&self, up: bool) -> io::Result<()>;
    fn set_mute(&self, mode: Mute) -> io::Result<()>;
}

/// `wpctl` from PATH, or `$PUPIN_WPCTL` (a fake, in tests).
pub struct Wpctl(pub Tool);

impl Default for Wpctl {
    fn default() -> Self {
        Wpctl(Tool::find("PUPIN_WPCTL", "wpctl"))
    }
}

impl Wpctl {
    fn run(&self, args: &[&str]) -> io::Result<()> {
        self.0.run(args, WAIT).map(drop)
    }
}

impl Backend for Wpctl {
    fn read(&self) -> io::Result<Reading> {
        let (volume, muted) = parse_volume(&self.0.run(&["get-volume", SINK], WAIT)?).ok_or_else(|| io::Error::other("no sound output"))?;
        let output = self.0.run(&["inspect", SINK], WAIT).map(|t| parse_output(&t)).unwrap_or_default();
        Ok(Reading { volume, muted, output })
    }

    fn set_volume(&self, pct: u32) -> io::Result<()> {
        self.run(&["set-volume", SINK, &format!("{pct}%")])
    }

    fn step(&self, up: bool) -> io::Result<()> {
        self.run(&["set-volume", "-l", "1.0", SINK, &format!("{STEP}{}", if up { '+' } else { '-' })])
    }

    fn set_mute(&self, mode: Mute) -> io::Result<()> {
        let how = match mode {
            Mute::Off => "0",
            Mute::On => "1",
            Mute::Toggle => "toggle",
        };
        self.run(&["set-mute", SINK, how])
    }
}

/// `wpctl get-volume` output: `Volume: 0.40`, with ` [MUTED]` when muted.
pub fn parse_volume(text: &str) -> Option<(u32, bool)> {
    let line = text.lines().find_map(|l| l.trim().strip_prefix("Volume:"))?;
    let v: f32 = line.split_whitespace().next()?.parse().ok()?;
    Some(((v * 100.0).round().clamp(0.0, 150.0) as u32, line.contains("[MUTED]")))
}

/// The sink's name from `wpctl inspect`: its description, else its nick or node name.
pub fn parse_output(text: &str) -> String {
    let prop = |key: &str| {
        text.lines().find_map(|l| {
            let (k, v) = l.trim().trim_start_matches('*').trim().split_once(" = ")?;
            (k == key).then(|| v.trim().trim_matches('"').to_string())
        })
    };
    prop("node.description").or_else(|| prop("node.nick")).or_else(|| prop("node.name")).unwrap_or_default()
}
