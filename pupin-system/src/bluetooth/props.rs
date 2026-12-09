//! BlueZ properties as the API's device and adapter.

use super::trackers::{self, Adv};
use pupin_engine::api::bluetooth::{Device, TrackerKind};
use std::collections::HashMap;
use zbus::zvariant::OwnedValue;

pub type Props = HashMap<String, OwnedValue>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Adapter {
    pub address: String,
    pub name: String,
    pub powered: bool,
    pub discovering: bool,
}

/// `AA:BB:CC:DD:EE:FF` from `/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF`.
pub fn device_address(path: &str) -> Option<String> {
    let dev = path.rsplit('/').next()?.strip_prefix("dev_")?;
    (dev.len() == 17).then(|| dev.replace('_', ":"))
}

pub fn device_path(adapter: &str, address: &str) -> String {
    format!("{adapter}/dev_{}", address.replace(':', "_"))
}

fn get<T: TryFrom<OwnedValue>>(props: &Props, key: &str) -> Option<T> {
    props.get(key).and_then(|v| v.try_clone().ok()).and_then(|v| T::try_from(v).ok())
}

/// `0xFEAA` from `0000feaa-0000-1000-8000-00805f9b34fb`; None for other UUIDs.
fn short_uuid(uuid: &str) -> Option<u16> {
    let rest = uuid.strip_prefix("0000")?.strip_suffix("-0000-1000-8000-00805f9b34fb")?;
    u16::from_str_radix(rest, 16).ok()
}

fn bytes(v: &OwnedValue) -> Vec<u8> {
    v.try_clone().ok().and_then(|v| Vec::<u8>::try_from(v).ok()).unwrap_or_default()
}

/// Takes the properties present in `props`, advert data into `adv`; those named in `gone` are
/// reset.
pub fn apply_device(d: &mut Device, adv: &mut Adv, props: &Props, gone: &[String]) {
    d.name = get::<String>(props, "Name").map_or_else(|| std::mem::take(&mut d.name), |n| n.chars().filter(|c| !c.is_control()).collect());
    d.paired = get(props, "Paired").unwrap_or(d.paired);
    d.connected = get(props, "Connected").unwrap_or(d.connected);
    d.trusted = get(props, "Trusted").unwrap_or(d.trusted);
    if props.contains_key("RSSI") {
        d.rssi = get::<i16>(props, "RSSI").map(i32::from);
    }
    d.icon = get(props, "Icon").unwrap_or_else(|| std::mem::take(&mut d.icon));
    d.class = get(props, "Class").unwrap_or(d.class);
    d.appearance = get::<u16>(props, "Appearance").map_or(d.appearance, u32::from);
    d.random_address = get::<String>(props, "AddressType").map_or(d.random_address, |t| t == "random");
    if let Some(data) = get::<HashMap<u16, OwnedValue>>(props, "ManufacturerData") {
        adv.manufacturer = data.iter().map(|(&k, v)| (k, bytes(v))).collect();
        adv.manufacturer.sort();
    }
    if let Some(data) = get::<HashMap<String, OwnedValue>>(props, "ServiceData") {
        adv.service_data = data.iter().filter_map(|(k, v)| Some((short_uuid(k)?, bytes(v)))).collect();
    }
    if let Some(uuids) = get::<Vec<String>>(props, "UUIDs") {
        adv.uuids = uuids.iter().filter_map(|u| short_uuid(u)).collect();
    }
    for name in gone {
        match name.as_str() {
            "RSSI" => d.rssi = None,
            "Name" => d.name.clear(),
            "ManufacturerData" => adv.manufacturer.clear(),
            "ServiceData" => adv.service_data.clear(),
            "UUIDs" => adv.uuids.clear(),
            _ => {}
        }
    }
    d.manufacturers = adv.manufacturer.iter().map(|&(k, _)| k.into()).collect();
    let (kind, separated) = trackers::classify(adv).unwrap_or((TrackerKind::None, None));
    (d.tracker, d.separated) = (kind as i32, separated);
}

pub fn separation_reported(device: &Device, changed: &Props) -> bool {
    if !changed.contains_key("ManufacturerData") && !changed.contains_key("ServiceData") {
        return false;
    }
    let mut fresh = Device::default();
    apply_device(&mut fresh, &mut Adv::default(), changed, &[]);
    fresh.separated == Some(true) && fresh.tracker == device.tracker && device.separated == Some(true)
}

/// A changed property that comes with each advert heard, not only from BlueZ's cache.
pub fn heard(changed: &Props) -> bool {
    ["RSSI", "ManufacturerData", "ServiceData"].iter().any(|k| changed.contains_key(*k))
}

pub fn apply_adapter(a: &mut Adapter, props: &Props) {
    a.address = get(props, "Address").unwrap_or_else(|| std::mem::take(&mut a.address));
    a.name = get(props, "Alias").unwrap_or_else(|| std::mem::take(&mut a.name));
    a.powered = get(props, "Powered").unwrap_or(a.powered);
    a.discovering = get(props, "Discovering").unwrap_or(a.discovering);
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Value;

    fn props(pairs: Vec<(&str, Value<'static>)>) -> Props {
        pairs.into_iter().map(|(k, v)| (k.to_string(), OwnedValue::try_from(v).unwrap())).collect()
    }

    #[test]
    fn device_properties_fill_in_and_reset() {
        assert_eq!(device_address("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_0F"), Some("AA:BB:CC:DD:EE:0F".into()));
        assert_eq!(device_address("/org/bluez/hci0"), None);
        assert_eq!(device_path("/org/bluez/hci0", "AA:BB:CC:DD:EE:0F"), "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_0F");
        let maker: HashMap<u16, Value> = HashMap::from([(0x004c, Value::from(vec![1u8, 2])), (0x0006, Value::from(vec![3u8]))]);
        let mut d = Device::default();
        let mut adv = Adv::default();
        apply_device(&mut d, &mut adv, &props(vec![("Name", Value::from("Earbuds")), ("Paired", Value::from(true)), ("RSSI", Value::from(-61i16)), ("Icon", Value::from("audio-headset")), ("Appearance", Value::from(0x0941u16)), ("AddressType", Value::from("random")), ("ManufacturerData", Value::from(maker))]), &[]);
        assert_eq!((d.name.as_str(), d.paired, d.rssi, d.icon.as_str(), d.appearance, d.random_address), ("Earbuds", true, Some(-61), "audio-headset", 0x0941, true));
        assert_eq!(d.manufacturers, [0x0006, 0x004c]);
        assert_eq!(d.tracker(), TrackerKind::None);
        apply_device(&mut d, &mut adv, &props(vec![("Connected", Value::from(true))]), &["RSSI".into()]);
        assert_eq!((d.name.as_str(), d.connected, d.rssi), ("Earbuds", true, None), "a change keeps the rest");
        let tile: HashMap<String, Value> = HashMap::from([("0000feed-0000-1000-8000-00805f9b34fb".to_string(), Value::from(vec![1u8]))]);
        let airtag: HashMap<u16, Value> = HashMap::from([(0x004c, Value::from(vec![0x12u8, 0x19, 0x10, 0]))]);
        let mut t = Device::default();
        let mut adv = Adv::default();
        apply_device(&mut t, &mut adv, &props(vec![("ServiceData", Value::from(tile)), ("RSSI", Value::from(-70i16))]), &[]);
        assert_eq!((t.tracker(), t.separated), (TrackerKind::Tile, None));
        let separated = props(vec![("ManufacturerData", Value::from(airtag))]);
        apply_device(&mut t, &mut adv, &separated, &[]);
        assert_eq!((t.tracker(), t.separated, t.manufacturers.as_slice()), (TrackerKind::AirTag, Some(true), &[0x004c][..]), "the advert's data adds up");
        assert!(separation_reported(&t, &separated));
        assert!(!separation_reported(&t, &props(vec![("RSSI", Value::from(-60i16))])));
        apply_device(&mut t, &mut adv, &props(vec![]), &["ManufacturerData".into(), "ServiceData".into()]);
        assert_eq!(t.tracker(), TrackerKind::None);
        assert!(heard(&props(vec![("RSSI", Value::from(-70i16))])) && !heard(&props(vec![("Connected", Value::from(true))])));
        assert_eq!((short_uuid("0000feaa-0000-1000-8000-00805f9b34fb"), short_uuid("03b80e5a-ede8-4b33-a751-6ce34ec4c700")), (Some(0xFEAA), None));
        let mut a = Adapter::default();
        apply_adapter(&mut a, &props(vec![("Address", Value::from("B8:27:EB:00:00:01")), ("Alias", Value::from("cardputer")), ("Powered", Value::from(true))]));
        apply_adapter(&mut a, &props(vec![("Discovering", Value::from(true))]));
        assert_eq!(a, Adapter { address: "B8:27:EB:00:00:01".into(), name: "cardputer".into(), powered: true, discovering: true });
    }
}
