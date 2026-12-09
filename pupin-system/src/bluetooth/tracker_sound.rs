use super::props::Props;
use futures_lite::{StreamExt, future};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, Proxy};
use zbus::proxy::{Builder, CacheProperties};

const SERVICE: &str = "15190001-12f4-c226-88ed-2ac5579f2a85";
const CHARACTERISTIC: &str = "8e0c0001-1d68-fb92-bf61-48377421680e";
const DEVICE: &str = "org.bluez.Device1";
const GATT: &str = "org.bluez.GattCharacteristic1";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const START: u16 = 0x0300;
const RESPONSE: u16 = 0x0302;
const COMPLETED: u16 = 0x0303;
const TIMEOUT: &str = "tracker did not respond";

type Objects = HashMap<OwnedObjectPath, HashMap<String, Props>>;

async fn bounded<T>(seconds: u64, f: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    future::race(f, async {
        async_io::Timer::after(Duration::from_secs(seconds)).await;
        Err(TIMEOUT.into())
    }).await
}

async fn proxy<'a>(conn: &Connection, path: &'a str, interface: &'a str) -> Result<Proxy<'a>, String> {
    let result = async {
        Builder::<Proxy<'a>>::new(conn).destination("org.bluez")?.path(path)?.interface(interface)?
            .cache_properties(CacheProperties::No).build().await
    }.await;
    result.map_err(|e| e.to_string())
}

fn property<T: TryFrom<OwnedValue>>(props: &Props, key: &str) -> Option<T> {
    props.get(key)?.try_clone().ok()?.try_into().ok()
}

fn sound_characteristic(objects: &Objects, device: &str) -> Option<String> {
    let mut services = objects.iter().filter_map(|(path, ifaces)| {
        let p = ifaces.get("org.bluez.GattService1")?;
        (property::<String>(p, "UUID")?.eq_ignore_ascii_case(SERVICE)
            && property::<OwnedObjectPath>(p, "Device")?.as_str() == device
            && property::<bool>(p, "Primary") == Some(true)).then_some(path)
    });
    let service = services.next()?;
    if services.next().is_some() { return None; }
    let mut matches = objects.iter().filter_map(|(path, ifaces)| {
        let p = ifaces.get(GATT)?;
        let flags = property::<Vec<String>>(p, "Flags")?;
        (property::<String>(p, "UUID")?.eq_ignore_ascii_case(CHARACTERISTIC)
            && property::<OwnedObjectPath>(p, "Service")? == *service
            && flags.iter().any(|f| f == "write")
            && flags.iter().any(|f| f == "indicate")).then(|| path.to_string())
    });
    let only = matches.next()?;
    matches.next().is_none().then_some(only)
}

async fn characteristic(conn: &Connection, device: &str) -> Result<String, String> {
    let dev = proxy(conn, device, DEVICE).await?;
    let manager = proxy(conn, "/", "org.freedesktop.DBus.ObjectManager").await?;
    loop {
        if dev.get_property::<bool>("ServicesResolved").await.map_err(|e| e.to_string())? {
            let objects: Objects = manager.call("GetManagedObjects", &()).await.map_err(|e| e.to_string())?;
            return sound_characteristic(&objects, device).ok_or("tracker does not expose standard play sound".into());
        }
        async_io::Timer::after(Duration::from_millis(250)).await;
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SoundResponse {
    Accepted,
    Completed,
    Ignore,
}

fn sound_response(value: &[u8]) -> Result<SoundResponse, String> {
    match value {
        [a, b, c, d, lo, hi] if u16::from_le_bytes([*a, *b]) == RESPONSE && u16::from_le_bytes([*c, *d]) == START => {
            if u16::from_le_bytes([*lo, *hi]) == 0 { Ok(SoundResponse::Accepted) }
            else { Err("tracker refused play sound".into()) }
        }
        [a, b] if u16::from_le_bytes([*a, *b]) == COMPLETED => Ok(SoundResponse::Completed),
        _ => Ok(SoundResponse::Ignore),
    }
}

#[derive(Default)]
struct SoundProgress {
    accepted: bool,
}

impl SoundProgress {
    fn observe(&mut self, value: &[u8]) -> Result<bool, String> {
        match sound_response(value)? {
            SoundResponse::Accepted => self.accepted = true,
            SoundResponse::Completed if self.accepted => return Ok(true),
            _ => {}
        }
        Ok(false)
    }
}

async fn check_device(dev: &Proxy<'_>, address: &str, connected: bool) -> Result<(), String> {
    bounded(5, async {
        let actual = dev.get_property::<String>("Address").await.map_err(|e| e.to_string())?;
        let link = dev.get_property::<bool>("Connected").await.map_err(|e| e.to_string())?;
        let paired = dev.get_property::<bool>("Paired").await.map_err(|e| e.to_string())?;
        if !actual.eq_ignore_ascii_case(address) || link != connected || paired {
            return Err("tracker address or connection changed".into());
        }
        Ok(())
    }).await
}

async fn play_connected(conn: &Connection, device: &str, dev: &Proxy<'_>, address: &str) -> Result<(), String> {
    check_device(dev, address, true).await?;
    let path = bounded(10, characteristic(conn, device)).await.map_err(|why| format!("Tracker service: {why}"))?;
    let char_proxy = bounded(3, proxy(conn, &path, GATT)).await.map_err(|why| format!("Tracker service: {why}"))?;
    let props = bounded(3, proxy(conn, &path, PROPERTIES)).await.map_err(|why| format!("Tracker service: {why}"))?;
    let mut signals = bounded(3, async { props.receive_signal("PropertiesChanged").await.map_err(|e| e.to_string()) }).await.map_err(|why| format!("Tracker service: {why}"))?;
    bounded(5, async { char_proxy.call::<_, _, ()>("StartNotify", &()).await.map_err(|e| e.to_string()) }).await.map_err(|why| format!("Tracker notifications: {why}"))?;
    let result = bounded(35, async {
        check_device(dev, address, true).await?;
        let options: HashMap<&str, Value<'_>> = HashMap::new();
        char_proxy.call::<_, _, ()>("WriteValue", &(START.to_le_bytes().to_vec(), options)).await.map_err(|e| e.to_string())?;
        let mut progress = SoundProgress::default();
        while let Some(message) = signals.next().await {
            let Ok((interface, changed, _)) = message.body().deserialize::<(String, Props, Vec<String>)>() else { continue };
            if interface != GATT { continue; }
            let Some(value) = property::<Vec<u8>>(&changed, "Value") else { continue };
            if progress.observe(&value)? { return Ok(()); }
        }
        Err("tracker disconnected".into())
    }).await;
    let mut cleanup = bounded(3, async { char_proxy.call::<_, _, ()>("StopNotify", &()).await.map_err(|e| e.to_string()) }).await;
    if cleanup.is_err() && bounded(3, async { dev.get_property::<bool>("Connected").await.map_err(|e| e.to_string()) }).await == Ok(false) {
        cleanup = Ok(());
    }
    result.map_err(|why| format!("Tracker sound: {why}")).and(cleanup.map_err(|why| format!("Tracker cleanup: {why}")))
}

fn connection_error(error: zbus::Error) -> String {
    if matches!(&error, zbus::Error::InputOutput(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock)) {
        TIMEOUT.into()
    } else {
        error.to_string()
    }
}

trait SoundLink {
    async fn verify_idle(&self) -> Result<(), String>;
    async fn connect(&self) -> Result<(), String>;
    async fn play(&self) -> Result<(), String>;
    async fn disconnect(&self) -> Result<(), String>;
}

async fn run_sound(link: &impl SoundLink, deadline: Instant) -> Result<(), String> {
    if Instant::now() >= deadline { return Err("tracker observation expired".into()); }
    link.verify_idle().await?;
    if Instant::now() >= deadline { return Err("tracker observation expired".into()); }
    let result = match link.connect().await {
        Ok(()) => link.play().await,
        Err(e) if e == TIMEOUT => Err("Tracker connection timed out".into()),
        Err(e) => return Err(format!("Tracker connection: {e}")),
    };
    let cleanup = link.disconnect().await.map_err(|why| format!("Tracker disconnect: {why}"));
    result.and(cleanup)
}

struct BluezLink<'a> {
    conn: &'a Connection,
    device: &'a str,
    address: String,
    dev: Proxy<'a>,
}

impl SoundLink for BluezLink<'_> {
    async fn verify_idle(&self) -> Result<(), String> {
        check_device(&self.dev, &self.address, false).await
    }

    async fn connect(&self) -> Result<(), String> {
        bounded(10, async { self.dev.call::<_, _, ()>("Connect", &()).await.map_err(connection_error) }).await
    }

    async fn play(&self) -> Result<(), String> {
        play_connected(self.conn, self.device, &self.dev, &self.address).await
    }

    async fn disconnect(&self) -> Result<(), String> {
        let result = bounded(5, async { self.dev.call::<_, _, ()>("Disconnect", &()).await.map_err(|e| e.to_string()) }).await;
        if result.is_err() && bounded(3, async { self.dev.get_property::<bool>("Connected").await.map_err(|e| e.to_string()) }).await == Ok(false) {
            return Ok(());
        }
        result
    }
}

pub async fn play(conn: &Connection, device: &str, deadline: Instant) -> Result<(), String> {
    if Instant::now() >= deadline { return Err("tracker observation expired".into()); }
    let address = super::props::device_address(device).ok_or("invalid tracker device")?;
    let dev = bounded(5, proxy(conn, device, DEVICE)).await?;
    run_sound(&BluezLink { conn, device, address, dev }, deadline).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn properties(values: Vec<(&str, Value<'_>)>) -> Props {
        values.into_iter().map(|(k, v)| (k.into(), OwnedValue::try_from(v).unwrap())).collect()
    }

    #[test]
    fn only_one_standard_characteristic_on_the_selected_device_is_accepted() {
        let device = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF";
        let service = format!("{device}/service0001");
        let characteristic = format!("{service}/char0002");
        let path = |s: &str| OwnedObjectPath::try_from(s.to_string()).unwrap();
        let mut objects = Objects::new();
        objects.insert(path(&service), HashMap::from([("org.bluez.GattService1".into(), properties(vec![
            ("UUID", Value::from(SERVICE)), ("Device", Value::from(path(device))), ("Primary", Value::from(true)),
        ]))]));
        objects.insert(path(&characteristic), HashMap::from([(GATT.into(), properties(vec![
            ("UUID", Value::from(CHARACTERISTIC)), ("Service", Value::from(path(&service))), ("Flags", Value::from(vec!["write", "indicate"])),
        ]))]));
        assert_eq!(sound_characteristic(&objects, device), Some(characteristic.clone()));
        assert!(sound_characteristic(&objects, "/org/bluez/hci0/dev_00_00_00_00_00_00").is_none());
        objects.insert(path(&format!("{service}/char0003")), HashMap::from([(GATT.into(), properties(vec![
            ("UUID", Value::from(CHARACTERISTIC)), ("Service", Value::from(path(&service))), ("Flags", Value::from(vec!["write", "indicate"])),
        ]))]));
        assert!(sound_characteristic(&objects, device).is_none(), "ambiguous service must not write");
        objects.remove(&path(&format!("{service}/char0003")));
        objects.get_mut(&path(&characteristic)).unwrap().get_mut(GATT).unwrap().remove("Flags");
        assert!(sound_characteristic(&objects, device).is_none(), "missing flags must not write");
    }

    #[test]
    fn connection_timeout_is_reported_and_cleaned_up_as_uncertain() {
        let error = zbus::Error::InputOutput(std::sync::Arc::new(std::io::Error::new(std::io::ErrorKind::TimedOut, "timeout")));
        assert_eq!(connection_error(error), TIMEOUT);
    }

    #[derive(Default)]
    struct FakeLink {
        calls: std::cell::RefCell<Vec<&'static str>>,
        idle_error: Option<&'static str>,
        connect_error: Option<&'static str>,
        play_error: Option<&'static str>,
        disconnect_error: Option<&'static str>,
    }

    impl FakeLink {
        fn step(&self, name: &'static str, failure: Option<&'static str>) -> Result<(), String> {
            self.calls.borrow_mut().push(name);
            failure.map_or(Ok(()), |why| Err(why.into()))
        }
    }

    impl SoundLink for FakeLink {
        async fn verify_idle(&self) -> Result<(), String> { self.step("verify", self.idle_error) }
        async fn connect(&self) -> Result<(), String> { self.step("connect", self.connect_error) }
        async fn play(&self) -> Result<(), String> { self.step("play", self.play_error) }
        async fn disconnect(&self) -> Result<(), String> { self.step("disconnect", self.disconnect_error) }
    }

    #[test]
    fn sound_lifecycle_never_writes_after_failed_connection_and_always_cleans_owned_link() {
        let deadline = Instant::now() + Duration::from_secs(2);
        let cases = [
            (FakeLink::default(), vec!["verify", "connect", "play", "disconnect"], true),
            (FakeLink { idle_error: Some("changed target"), ..FakeLink::default() }, vec!["verify"], false),
            (FakeLink { connect_error: Some("refused"), ..FakeLink::default() }, vec!["verify", "connect"], false),
            (FakeLink { connect_error: Some(TIMEOUT), ..FakeLink::default() }, vec!["verify", "connect", "disconnect"], false),
            (FakeLink { play_error: Some("unsupported"), ..FakeLink::default() }, vec!["verify", "connect", "play", "disconnect"], false),
            (FakeLink { disconnect_error: Some("cleanup failed"), ..FakeLink::default() }, vec!["verify", "connect", "play", "disconnect"], false),
        ];
        for (link, calls, success) in cases {
            assert_eq!(async_io::block_on(run_sound(&link, deadline)).is_ok(), success);
            assert_eq!(*link.calls.borrow(), calls);
        }
        let expired = FakeLink::default();
        assert!(async_io::block_on(run_sound(&expired, Instant::now())).is_err());
        assert!(expired.calls.borrow().is_empty());
    }

    #[test]
    fn completion_requires_acknowledgment_for_this_request() {
        let mut progress = SoundProgress::default();
        assert_eq!(progress.observe(&[3, 3]), Ok(false));
        assert_eq!(progress.observe(&[2, 3, 1, 3, 0, 0]), Ok(false));
        assert_eq!(progress.observe(&[3, 3]), Ok(false));
        assert_eq!(progress.observe(&[2, 3, 0, 3, 0, 0]), Ok(false));
        assert_eq!(progress.observe(&[3, 3]), Ok(true));
        let mut refused = SoundProgress::default();
        assert!(refused.observe(&[2, 3, 0, 3, 0xff, 0xff]).is_err());
    }

    #[test]
    fn response_requires_matching_success_and_completion() {
        assert_eq!(sound_response(&[2, 3, 0, 3, 0, 0]), Ok(SoundResponse::Accepted));
        assert_eq!(sound_response(&[3, 3]), Ok(SoundResponse::Completed));
        assert_eq!(sound_response(&[2, 3, 1, 3, 0, 0]), Ok(SoundResponse::Ignore));
        assert!(sound_response(&[2, 3, 0, 3, 0xff, 0xff]).is_err());
        assert_eq!(sound_response(&[2, 3]), Ok(SoundResponse::Ignore));
    }
}
