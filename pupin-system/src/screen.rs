//! The screen's light as the display engine last set it, for engines that act on it (Wi-Fi
//! turns off a while after the screen does).

use pupin_engine::api::display::Light;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

/// Unknown until the home screen first sets the light, so nothing acts on a guess after a
/// restart.
pub struct Screen {
    light: Cell<Option<Light>>,
    since: Cell<Instant>,
}

impl Screen {
    pub fn new(now: Instant) -> Rc<Screen> {
        Rc::new(Screen { light: Cell::new(None), since: Cell::new(now) })
    }

    pub fn set(&self, light: Light, now: Instant) {
        if self.light.replace(Some(light)) != Some(light) {
            self.since.set(now);
        }
    }

    pub fn lit(&self) -> bool {
        matches!(self.light.get(), Some(Light::On | Light::Dim))
    }

    pub fn off(&self) -> bool {
        self.light.get() == Some(Light::Off)
    }

    /// When the light last changed.
    pub fn since(&self) -> Instant {
        self.since.get()
    }
}
