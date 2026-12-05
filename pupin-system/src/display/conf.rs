//! The display settings on disk: `key: value` lines, readable by every app for the theme.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub const DEFAULT_BRIGHTNESS: u32 = 60;
pub const DEFAULT_SCREEN_OFF: u32 = 60;

#[derive(Clone, Debug, PartialEq)]
pub struct Conf {
    pub brightness: u32,
    pub screen_off_s: u32,
    pub theme: &'static str,
}

impl Default for Conf {
    fn default() -> Self {
        Conf { brightness: DEFAULT_BRIGHTNESS, screen_off_s: DEFAULT_SCREEN_OFF, theme: theme_name(pupin_gfx::theme::DEFAULT) }
    }
}

/// The theme's own spelling, when there is such a theme.
pub fn known_theme(name: &str) -> Option<&'static str> {
    pupin_gfx::theme::by_name(name).map(|i| pupin_gfx::THEMES[i].name)
}

fn theme_name(name: &str) -> &'static str {
    known_theme(name).unwrap_or(pupin_gfx::THEMES[0].name)
}

pub fn clamp_brightness(pct: u32) -> u32 {
    pct.clamp(10, 100)
}

impl Conf {
    /// Missing or unreadable values keep their defaults.
    pub fn load(path: &Path) -> Conf {
        let mut c = Conf::default();
        for line in fs::read_to_string(path).unwrap_or_default().lines() {
            let Some((key, value)) = line.split_once(':') else { continue };
            let value = value.trim();
            match key.trim() {
                "brightness" => c.brightness = value.parse().map(clamp_brightness).unwrap_or(c.brightness),
                "screen_off" => c.screen_off_s = value.parse().unwrap_or(c.screen_off_s),
                "theme" => c.theme = known_theme(value).unwrap_or(c.theme),
                _ => {}
            }
        }
        c
    }

    /// Replaces the file whole, so a reader never sees half of it.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let tmp = path.with_extension("tmp");
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o644).open(&tmp)?;
        write!(f, "theme: {}\nbrightness: {}\nscreen_off: {}\n", self.theme, self.brightness, self.screen_off_s)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    }
}
