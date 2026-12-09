//! Item trackers from their advertisements: what each one is, following it when it changes
//! address, and which ones stay with you.

use pupin_engine::api::bluetooth::{Tracker, TrackerKind};
use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

/// Heard this long, in enough of its minutes, a tracker is with you.
const WITH_YOU: Duration = Duration::from_secs(10 * 60);
/// The share of those minutes it must be heard in.
const PRESENCE: f32 = 0.6;
/// Not heard this long, it is gone.
const GONE: Duration = Duration::from_secs(90);
/// A new address takes over a tracker of the same kind within this many dB...
const ROTATE_DB: i32 = 12;
/// ...that went quiet before it was first heard and stayed quiet this long: a tag is heard only
/// every few seconds here, as Wi-Fi shares the radio.
const ROTATE_GAP: Duration = Duration::from_secs(30);
/// Readings further apart than this are not smoothed together.
const SMOOTH_GAP: Duration = Duration::from_secs(4);

/// An advertisement's data, as far as telling trackers apart needs it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Adv {
    pub manufacturer: Vec<(u16, Vec<u8>)>,
    pub service_data: Vec<(u16, Vec<u8>)>,
    pub uuids: Vec<u16>,
}

/// The tracker kind, and whether it says it is away from its owner.
pub fn classify(adv: &Adv) -> Option<(TrackerKind, Option<bool>)> {
    for (company, data) in &adv.manufacturer {
        if *company == 0x004C && data.first() == Some(&0x12) && data.len() >= 3 {
            let separated = match data[1] {
                0x19 => Some(true),
                0x02 => Some(false),
                _ => None,
            };
            let kind = match (data[2] >> 4) & 0x03 {
                1 => TrackerKind::AirTag,
                2 => TrackerKind::FindMy,
                3 => TrackerKind::AirPods,
                _ => TrackerKind::AppleDevice,
            };
            return Some((kind, separated));
        }
    }
    for (uuid, data) in &adv.service_data {
        match uuid {
            0xFD5A => return Some((TrackerKind::SmartTag, None)),
            0xFEED | 0xFEEC => return Some((TrackerKind::Tile, None)),
            0xFE33 => return Some((TrackerKind::Chipolo, None)),
            0xFEAA if data.first() == Some(&0x41) => return Some((TrackerKind::FindHub, Some(true))),
            0xFEAA if data.first() == Some(&0x40) => return Some((TrackerKind::FindHub, None)),
            _ => {}
        }
    }
    adv.uuids.iter().any(|u| matches!(u, 0xFEED | 0xFEEC)).then_some((TrackerKind::Tile, None))
}

/// One advert of a tracker.
pub struct Heard<'a> {
    pub address: &'a str,
    pub name: &'a str,
    pub rssi: i32,
    pub kind: TrackerKind,
    pub separated: Option<bool>,
}

struct Followed {
    id: String,
    address: String,
    kind: TrackerKind,
    separated: Option<bool>,
    name: String,
    rssi: f32,
    first_seen: Instant,
    last_seen: Instant,
    /// The minutes since first seen that it was heard in.
    minutes: BTreeSet<u64>,
    /// Its warning has gone out.
    warned: bool,
}

impl Followed {
    fn new(h: &Heard, now: Instant) -> Self {
        Followed {
            id: h.address.to_string(),
            address: h.address.to_string(),
            kind: h.kind,
            separated: h.separated,
            name: String::new(),
            rssi: h.rssi as f32,
            first_seen: now,
            last_seen: now,
            minutes: BTreeSet::new(),
            warned: false,
        }
    }

    /// First heard lately on an address of its own: it may be a known tracker's new address.
    fn may_have_rotated(&self, now: Instant) -> bool {
        self.id == self.address && now.saturating_duration_since(self.first_seen) < GONE
    }

    fn with_you(&self, now: Instant) -> Option<Duration> {
        let span = now.saturating_duration_since(self.first_seen);
        if span < WITH_YOU || now.saturating_duration_since(self.last_seen) > GONE {
            return None;
        }
        let total = span.as_secs() / 60 + 1;
        (self.minutes.len() as f32 / total as f32 >= PRESENCE).then_some(span)
    }

    /// A tag that stays with you, away from its owner or not saying.
    fn warn(&self, now: Instant) -> bool {
        self.kind.is_tag() && self.separated != Some(false) && self.with_you(now).is_some()
    }

    fn view(&self, now: Instant) -> Tracker {
        Tracker {
            id: self.id.clone(),
            address: self.address.clone(),
            kind: self.kind as i32,
            separated: self.separated,
            name: self.name.clone(),
            rssi: self.rssi.round() as i32,
            heard_s: now.saturating_duration_since(self.first_seen).as_secs() as u32,
            with_you_s: self.with_you(now).map_or(0, |d| d.as_secs() as u32),
            warn: self.warn(now),
        }
    }
}

/// The trackers heard, by their current address.
#[derive(Default)]
pub struct Book {
    trackers: HashMap<String, Followed>,
    /// Old address to the one that took over.
    moved: HashMap<String, String>,
}

impl Book {
    /// Takes one advert; the tracker when this is news: heard for the first time, or now one
    /// to warn about.
    pub fn hear(&mut self, h: &Heard, now: Instant) -> Option<Tracker> {
        let first = !self.trackers.contains_key(h.address);
        if first {
            self.moved.remove(h.address);
            self.trackers.insert(h.address.to_string(), Followed::new(h, now));
        }
        let t = self.trackers.get_mut(h.address).expect("inserted");
        (t.kind, t.separated) = (h.kind, h.separated);
        if !h.name.is_empty() {
            h.name.clone_into(&mut t.name);
        }
        let gap = now.saturating_duration_since(t.last_seen);
        if gap < SMOOTH_GAP {
            let weight = (gap.as_secs_f32() / (gap.as_secs_f32() + 0.45)).clamp(0.12, 0.8);
            t.rssi += (h.rssi as f32 - t.rssi) * weight;
        } else {
            t.rssi = h.rssi as f32;
        }
        t.last_seen = now;
        t.minutes.insert(now.saturating_duration_since(t.first_seen).as_secs() / 60);
        let rotated = self.rotated_from(h.address, now).inspect(|old| self.take_over(old, h.address)).is_some();
        let t = self.trackers.get_mut(h.address).expect("inserted");
        let mut news = first && !rotated;
        if !t.warned && t.warn(now) {
            t.warned = true;
            news = true;
        }
        let view = news.then(|| t.view(now));
        self.trackers.retain(|_, t| now.saturating_duration_since(t.last_seen) < GONE * 4);
        let trackers = &self.trackers;
        self.moved.retain(|_, to| trackers.contains_key(to));
        view
    }

    /// The one tracker, gone quiet before `address` was first heard, that `address` most
    /// likely is.
    fn rotated_from(&self, address: &str, now: Instant) -> Option<String> {
        let new = &self.trackers[address];
        if !new.may_have_rotated(now) {
            return None;
        }
        let mut candidates = self.trackers.values().filter(|t| {
            t.kind == new.kind
                && t.separated == new.separated
                && (t.rssi - new.rssi).abs() <= ROTATE_DB as f32
                && t.last_seen < new.first_seen
                && (ROTATE_GAP..GONE).contains(&now.saturating_duration_since(t.last_seen))
        });
        let candidate = candidates.next()?;
        candidates.next().is_none().then(|| candidate.address.clone())
    }

    /// `new` is `old` under a new address: it takes over its id and history.
    fn take_over(&mut self, old: &str, new: &str) {
        let o = self.trackers.remove(old).expect("listed");
        let t = self.trackers.get_mut(new).expect("listed");
        let since_old = t.first_seen.saturating_duration_since(o.first_seen).as_secs();
        let minutes = t.minutes.iter().map(|m| (since_old + m * 60) / 60);
        t.minutes = o.minutes.iter().copied().chain(minutes).collect();
        (t.id, t.first_seen, t.warned) = (o.id, o.first_seen, o.warned);
        if t.name.is_empty() {
            t.name = o.name;
        }
        for to in self.moved.values_mut().filter(|to| *to == old) {
            new.clone_into(to);
        }
        self.moved.insert(old.to_string(), new.to_string());
    }

    /// The address a tracker heard on `address`, or with that id, uses now.
    pub fn resolve<'a>(&'a self, mut address: &'a str) -> &'a str {
        if self.trackers.contains_key(address) {
            return address;
        }
        if let Some(t) = self.trackers.values().find(|t| t.id == address) {
            return &t.address;
        }
        while let Some(to) = self.moved.get(address) {
            address = to;
        }
        address
    }

    pub fn id_of(&self, address: &str) -> Option<&str> {
        self.trackers.get(address).map(|t| t.id.as_str())
    }

    pub fn sound_target(&self, address: &str, now: Instant) -> bool {
        self.trackers.get(address).is_some_and(|t| t.separated == Some(true) && t.kind.is_tag()
            && now.saturating_duration_since(t.last_seen) < Duration::from_secs(10))
    }

    /// Those heard lately: the ones to warn about first, then by signal.
    pub fn present(&self, now: Instant) -> Vec<Tracker> {
        let mut v: Vec<Tracker> = self.trackers.values().filter(|t| now.saturating_duration_since(t.last_seen) < GONE).map(|t| t.view(now)).collect();
        v.sort_by(|a, b| (!a.warn, -a.rssi, &a.address).cmp(&(!b.warn, -b.rssi, &b.address)));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apple(data: &[u8]) -> Adv {
        Adv { manufacturer: vec![(0x004C, data.to_vec())], ..Adv::default() }
    }

    fn separated_airtag() -> Vec<u8> {
        let mut sep = vec![0x12, 0x19, 0x10];
        sep.extend([0; 25]);
        sep
    }

    fn tag<'a>(address: &'a str, rssi: i32) -> Heard<'a> {
        Heard { address, name: "", rssi, kind: TrackerKind::AirTag, separated: Some(true) }
    }

    #[test]
    fn apple_find_my() {
        assert_eq!(classify(&apple(&separated_airtag())), Some((TrackerKind::AirTag, Some(true))));
        assert_eq!(classify(&apple(&[0x12, 0x02, 0x24, 0x01])), Some((TrackerKind::FindMy, Some(false))));
        assert_eq!(classify(&apple(&[0x12, 0x02, 0x34, 0x01])), Some((TrackerKind::AirPods, Some(false))));
        assert_eq!(classify(&apple(&[0x10, 0x05, 0x2a, 0x18])), None);
        assert_eq!(classify(&apple(&[0x02, 0x15, 0xe2, 0x0a])), None);
    }

    #[test]
    fn other_networks() {
        let sd = |uuid: u16, data: &[u8]| Adv { service_data: vec![(uuid, data.to_vec())], ..Adv::default() };
        assert_eq!(classify(&sd(0xFD5A, &[0x10])), Some((TrackerKind::SmartTag, None)));
        assert_eq!(classify(&sd(0xFEED, &[])), Some((TrackerKind::Tile, None)));
        assert_eq!(classify(&sd(0xFE33, &[])), Some((TrackerKind::Chipolo, None)));
        assert_eq!(classify(&sd(0xFEAA, &[0x41, 0])), Some((TrackerKind::FindHub, Some(true))));
        assert_eq!(classify(&sd(0xFEAA, &[0x40, 0])), Some((TrackerKind::FindHub, None)));
        assert_eq!(classify(&sd(0xFEAA, &[0x10, 0])), None);
        assert_eq!(classify(&Adv { uuids: vec![0xFEED], ..Adv::default() }), Some((TrackerKind::Tile, None)));
    }

    #[test]
    fn ten_minutes_of_presence_make_a_warning_once() {
        let start = Instant::now();
        let mut book = Book::default();
        let mut news = Vec::new();
        for minute in 0..12u64 {
            news.extend(book.hear(&tag("AA", -60), start + Duration::from_secs(minute * 60)));
        }
        assert_eq!(news.iter().map(|t| t.warn).collect::<Vec<_>>(), [false, true], "first heard, then the warning");
        let now = start + Duration::from_secs(11 * 60);
        let t = &book.present(now)[0];
        assert!(t.warn && t.with_you_s == 660 && t.heard_s == 660);
        let mut near = Book::default();
        let mut pods = Book::default();
        for minute in 0..12u64 {
            let at = start + Duration::from_secs(minute * 60);
            near.hear(&Heard { separated: Some(false), ..tag("AA", -60) }, at);
            pods.hear(&Heard { kind: TrackerKind::AirPods, ..tag("AA", -60) }, at);
        }
        assert!(!near.present(now)[0].warn, "with its owner");
        let back = now + Duration::from_secs(1);
        assert!(book.hear(&Heard { separated: Some(false), ..tag("AA", -60) }, back).is_none());
        assert!(!book.present(back)[0].warn, "back with its owner, no longer one to warn about");
        assert!(!pods.present(now)[0].warn && pods.present(now)[0].with_you_s > 0, "not a tag");
    }

    #[test]
    fn heard_too_seldom_or_gone_it_is_not_with_you() {
        let start = Instant::now();
        let mut book = Book::default();
        for minute in [0u64, 4, 8, 11] {
            book.hear(&tag("AA", -60), start + Duration::from_secs(minute * 60));
        }
        let now = start + Duration::from_secs(11 * 60);
        assert_eq!(book.present(now)[0].with_you_s, 0, "4 of 12 minutes");
        assert!(book.present(now + GONE).is_empty());
    }

    #[test]
    fn a_rotated_address_keeps_its_history_and_id() {
        let start = Instant::now();
        let mut book = Book::default();
        for m in 0..6u64 {
            book.hear(&tag("AA", -60), start + Duration::from_secs(m * 60));
        }
        let mut news = Vec::new();
        for m in 6..12u64 {
            news.extend(book.hear(&tag("BB", -64), start + Duration::from_secs(m * 60)));
        }
        let now = start + Duration::from_secs(11 * 60);
        let list = book.present(now);
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].id.as_str(), list[0].address.as_str(), list[0].warn), ("AA", "BB", true));
        assert_eq!(news.len(), 1, "the new address is not news, the warning is");
        assert_eq!((book.resolve("AA"), book.id_of("BB")), ("BB", Some("AA")));
    }

    #[test]
    fn signal_is_smoothed_and_a_returning_address_resolves() {
        let start = Instant::now();
        let mut book = Book::default();
        book.hear(&tag("AA", -60), start);
        let now = start + Duration::from_millis(125);
        book.hear(&tag("AA", -40), now);
        assert!((-60..-40).contains(&book.present(now)[0].rssi));
        book.hear(&tag("BB", -59), now + ROTATE_GAP);
        assert_eq!(book.resolve("AA"), "BB");
        book.hear(&tag("AA", -59), now + ROTATE_GAP * 2);
        assert_eq!((book.resolve("BB"), book.resolve("AA")), ("AA", "AA"));
    }

    #[test]
    fn a_new_address_heard_at_once_takes_over_when_the_old_one_stays_quiet() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut book = Book::default();
        let mut news = Vec::new();
        for s in (0..=720).step_by(2) {
            news.extend(book.hear(&tag("AA", -60), at(s)));
        }
        for s in (722..=780).step_by(2) {
            news.extend(book.hear(&tag("BB", -61), at(s)));
        }
        assert_eq!(news.iter().map(|t| (t.address.as_str(), t.warn)).collect::<Vec<_>>(), [("AA", false), ("AA", true), ("BB", false)]);
        let list = book.present(at(780));
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].id.as_str(), list[0].address.as_str(), list[0].warn), ("AA", "BB", true), "no second warning");
        book.hear(&tag("CC", -60), at(781));
        assert_eq!((book.resolve("AA"), book.resolve("BB")), ("BB", "BB"));
        book.hear(&tag("AA", -90), at(782));
        assert_eq!(book.resolve("AA"), "AA", "a tracker on that address now is the one meant");
    }

    #[test]
    fn two_tags_heard_now_and_then_never_merge() {
        let start = Instant::now();
        let mut book = Book::default();
        let mut news = Vec::new();
        for round in 0..30u64 {
            let at = start + Duration::from_secs(round * 10);
            if round % 4 != 3 {
                news.extend(book.hear(&tag("AA", -62), at));
            }
            if round % 5 != 2 && round % 5 != 3 {
                news.extend(book.hear(&tag("BB", -60), at + Duration::from_secs(5)));
            }
        }
        let now = start + Duration::from_secs(295);
        let ids: Vec<String> = book.present(now).into_iter().map(|t| t.id).collect();
        assert_eq!((ids.len(), news.len()), (2, 2), "{ids:?}");
    }

    #[test]
    fn two_tags_heard_together_stay_apart() {
        let start = Instant::now();
        let mut book = Book::default();
        book.hear(&tag("AA", -60), start);
        book.hear(&tag("AA", -60), start + Duration::from_secs(2));
        book.hear(&tag("BB", -60), start + Duration::from_secs(2));
        assert_eq!(book.present(start + Duration::from_secs(2)).len(), 2);
    }
}
