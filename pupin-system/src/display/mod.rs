//! The display engine: brightness, the screen-off time, the system theme, and the backlight,
//! which only it writes.

mod conf;

use conf::Conf;
use prost::Message;
use pupin_engine::api::display::{self as api, Light, Op, State};
use pupin_engine::{Engine, FailureCode, Outcome, Refusal};
use crate::screen::Screen;
use pupin_gfx::power::Backlight;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

/// Dimmed, the screen is at most this bright.
const DIM_PCT: u32 = 20;

pub struct DisplayEngine {
    conf_path: PathBuf,
    conf: Conf,
    light: Light,
    backlight: Option<Backlight>,
    /// Shared with engines that act on the light.
    screen: Rc<Screen>,
}

impl DisplayEngine {
    pub fn system(screen: Rc<Screen>) -> DisplayEngine {
        let backlight = Backlight::open();
        if backlight.is_none() {
            eprintln!("pupin-system: display: no backlight found");
        }
        DisplayEngine::new(PathBuf::from(pupin_gfx::theme::SYSTEM_FILE), backlight, screen)
    }

    fn new(conf_path: PathBuf, backlight: Option<Backlight>, screen: Rc<Screen>) -> DisplayEngine {
        DisplayEngine { conf: Conf::load(&conf_path), conf_path, light: Light::On, backlight, screen }
    }

    fn state(&self) -> State {
        State {
            brightness: self.conf.brightness,
            screen_off_s: self.conf.screen_off_s,
            theme: self.conf.theme.into(),
            light: self.light as i32,
            themes: pupin_gfx::THEMES.iter().map(|t| t.name.into()).collect(),
        }
    }

    fn level(&self) -> u32 {
        match self.light {
            Light::On => self.conf.brightness,
            Light::Dim => self.conf.brightness.min(DIM_PCT),
            Light::Off => 0,
        }
    }

    fn apply_level(&mut self) {
        let level = self.level();
        if let Some(b) = self.backlight.as_mut() {
            b.forget();
            if let Err(e) = b.set(level as u8) {
                eprintln!("pupin-system: display: backlight: {e}");
            }
        }
    }

    fn save(&mut self, conf: Conf) -> Result<(), Refusal> {
        conf.save(&self.conf_path).map_err(|e| Refusal::new(FailureCode::Unknown, format!("{}: {e}", self.conf_path.display())))?;
        self.conf = conf;
        Ok(())
    }

    fn change(&mut self, op: Op, now: Instant) -> Result<(), Refusal> {
        match op {
            Op::Get(_) => Ok(()),
            Op::SetBrightness(b) => {
                self.save(Conf { brightness: conf::clamp_brightness(b.pct), ..self.conf.clone() })?;
                if self.light != Light::Off {
                    self.apply_level();
                }
                Ok(())
            }
            Op::SetScreenOff(s) => self.save(Conf { screen_off_s: s.seconds, ..self.conf.clone() }),
            Op::SetTheme(t) => {
                let theme = conf::known_theme(&t.name).ok_or_else(|| Refusal::bad_request(format!("no theme called {}", t.name)))?;
                self.save(Conf { theme, ..self.conf.clone() })
            }
            Op::SetLight(l) => {
                self.light = Light::try_from(l.light).map_err(|_| Refusal::bad_request("no such light"))?;
                self.screen.set(self.light, now);
                self.apply_level();
                Ok(())
            }
        }
    }
}

impl Engine for DisplayEngine {
    fn name(&self) -> &'static str {
        api::NAME
    }

    fn needs_control(&self, call: &[u8]) -> bool {
        api::needs_control(call)
    }

    fn handle(&mut self, call: &[u8], now: Instant) -> Result<Outcome, Refusal> {
        let op = api::decode(call).ok_or_else(|| Refusal::bad_request("not a display call"))?;
        let before = self.state();
        self.change(op, now)?;
        let after = self.state();
        let changed = (after != before).then(|| after.encode_to_vec());
        Ok(Outcome { reply: after.encode_to_vec(), events: changed.into_iter().collect() })
    }
}

#[cfg(test)]
mod tests;
