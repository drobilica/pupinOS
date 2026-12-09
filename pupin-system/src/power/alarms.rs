//! When the battery counts as low and as empty.

use pupin_engine::api::power::Battery;
use std::time::{Duration, Instant};

const LOW_PCT: u32 = 15;
const LOW_CLEARS_PCT: u32 = 18;
const EMPTY_PCT: u32 = 7;
const EMPTY_CLEARS_PCT: u32 = EMPTY_PCT + 3;
/// An empty reading counts once a second one agrees this much later.
pub const EMPTY_CONFIRM: Duration = Duration::from_secs(5);
/// A gauge saying empty while the cell is above this is not believed.
const EMPTY_MAX_MV: u32 = 3700;

#[derive(Default)]
pub struct Alarms {
    pub low: bool,
    pub empty: bool,
    empty_seen: Option<Instant>,
}

impl Alarms {
    /// An unreadable gauge changes nothing but the pending confirmation.
    pub fn update(&mut self, battery: Option<&Battery>, now: Instant) {
        let Some(b) = battery else {
            self.empty_seen = None;
            return;
        };
        let external = b.external_power();
        if external || b.pct >= LOW_CLEARS_PCT {
            self.low = false;
        } else if b.pct <= LOW_PCT {
            self.low = true;
        }
        if external || b.pct >= EMPTY_CLEARS_PCT {
            self.empty = false;
        }
        let reads_empty = !external && b.pct <= EMPTY_PCT && b.voltage_mv.is_none_or(|mv| mv < EMPTY_MAX_MV);
        if !reads_empty || self.empty {
            self.empty_seen = None;
            return;
        }
        match self.empty_seen {
            None => self.empty_seen = Some(now),
            Some(seen) if now >= seen + EMPTY_CONFIRM => {
                self.empty = true;
                self.empty_seen = None;
            }
            Some(_) => {}
        }
    }

    /// When the gauge must be read again to confirm an empty battery.
    pub fn deadline(&self) -> Option<Instant> {
        self.empty_seen.map(|seen| seen + EMPTY_CONFIRM)
    }
}
