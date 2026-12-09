use pupin_engine::{Client, api::wifi};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
use std::time::{Duration, Instant};
use futures_lite::{StreamExt, future};
use zbus::{Connection, Proxy, fdo, message::Header, zvariant::{ObjectPath, OwnedValue, Value}};

const ADAPTER: &str = "/org/bluez/hci0";
const APP: &str = "/org/pupin/Wake";
const SERVICE: &str = "/org/pupin/Wake/service";
const CHARACTERISTIC: &str = "/org/pupin/Wake/service/request";
const ADVERTISEMENT: &str = "/org/pupin/WakeAdvertisement";
const UUID: &str = "c26fe3f8-3254-4afb-9bba-7c5d854f76a0";
const REQUEST_UUID: &str = "c26fe3f8-3254-4afb-9bba-7c5d854f76a1";
const CONFIG: &str = "/etc/pupinos/ble-wake-peers";
const RATE_LIMIT: Duration = Duration::from_secs(10);

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum WakeError {
    NotAuthorized(String),
    NotPermitted(String),
    InvalidOffset(String),
    InvalidValueLength(String),
    Failed(String),
    #[zbus(error)]
    ZBus(zbus::Error),
}

fn denied() -> WakeError {
    WakeError::NotAuthorized("enrolled bonded LE peer required".into())
}

fn peer_path(address: &str) -> Option<String> {
    let parts: Vec<_> = address.split(':').collect();
    if parts.len() != 6 || parts.iter().any(|p| p.len() != 2 || !p.bytes().all(|b| b.is_ascii_hexdigit())) {
        return None;
    }
    Some(format!("{ADAPTER}/dev_{}", parts.join("_").to_ascii_uppercase()))
}

fn peers(text: &str) -> Option<HashSet<String>> {
    text.lines().map(str::trim).filter(|line| !line.is_empty()).map(peer_path).collect()
}

fn load_peers(path: &Path) -> Option<HashSet<String>> {
    let parent = path.parent()?.symlink_metadata().ok()?;
    if !parent.is_dir() || parent.uid() != 0 || parent.permissions().mode() & 0o022 != 0 { return None; }
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.uid() != 0 || meta.permissions().mode() & 0o022 != 0 {
        return None;
    }
    peers(&std::fs::read_to_string(path).ok()?)
}

fn enrolled(path: &Path, peer: &str) -> bool {
    load_peers(path).is_some_and(|p| p.contains(peer))
}

async fn called_by_bluez(conn: &Connection, header: &Header<'_>) -> bool {
    let Ok(bus) = fdo::DBusProxy::new(conn).await else { return false };
    let Ok(name) = "org.bluez".try_into() else { return false };
    let Ok(owner) = bus.get_name_owner(name).await else { return false };
    header.sender().is_some_and(|sender| sender.as_str() == owner.as_str())
}

async fn authorized(conn: &Connection, header: &Header<'_>, options: &HashMap<String, OwnedValue>, config: &Path, allowed: fn(&Path, &str) -> bool) -> Result<String, WakeError> {
    if !called_by_bluez(conn, header).await {
        return Err(denied());
    }
    let device = options.get("device").and_then(|v| <&ObjectPath<'_>>::try_from(v).ok()).ok_or_else(denied)?;
    if !allowed(config, device.as_str()) {
        return Err(denied());
    }
    let peer = Proxy::new(conn, "org.bluez", device.as_str(), "org.bluez.Device1").await.map_err(|_| denied())?;
    let address = peer.get_property::<String>("Address").await.ok().and_then(|a| peer_path(&a));
    let adapter = peer.get_property::<zbus::zvariant::OwnedObjectPath>("Adapter").await.ok();
    if address.as_deref() != Some(device.as_str()) || !adapter.is_some_and(|a| a.as_str() == ADAPTER)
        || !peer.get_property::<bool>("Paired").await.unwrap_or(false)
        || !peer.get_property::<bool>("Bonded").await.unwrap_or(false)
        || !peer.get_property::<bool>("Connected").await.unwrap_or(false)
    {
        return Err(denied());
    }
    Ok(device.as_str().into())
}

fn valid_write(value: &[u8], options: &HashMap<String, OwnedValue>) -> Result<(), WakeError> {
    if options.get("link").and_then(|v| <&str>::try_from(v).ok()) != Some("LE") {
        return Err(WakeError::NotPermitted("wake requires LE transport".into()));
    }
    if options.get("prepare-authorize").map(bool::try_from).transpose().map_err(|_| WakeError::NotPermitted("invalid prepare flag".into()))?.unwrap_or(false) {
        return Err(WakeError::NotPermitted("prepared writes are not accepted".into()));
    }
    let offset = options.get("offset").map(u16::try_from).transpose().map_err(|_| WakeError::InvalidOffset("invalid offset".into()))?.unwrap_or(0);
    if offset != 0 { return Err(WakeError::InvalidOffset("wake requires offset zero".into())); }
    if value.len() != 1 { return Err(WakeError::InvalidValueLength("wake requires one byte".into())); }
    if value != [1] { return Err(WakeError::NotPermitted("wake requires byte 1".into())); }
    Ok(())
}

fn wake_wifi() -> Result<(), String> {
    let mut client = Client::connect(wifi::NAME).map_err(|e| e.to_string())?;
    request_wifi(&mut client)
}

fn request_wifi(client: &mut Client) -> Result<(), String> {
    let timeout = Duration::from_secs(3);
    client.call(wifi::NAME, wifi::call(wifi::Op::SetRadio(wifi::SetRadio { on: true })), true, timeout).map_err(|e| e.to_string())?;
    println!("authenticated Wi-Fi wake accepted");
    Ok(())
}

#[derive(Default)]
struct Rate {
    last: Option<(Instant, Result<(), String>)>,
}

impl Rate {
    fn request(&mut self, now: Instant, wake: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        if let Some((at, result)) = &self.last
            && now.saturating_duration_since(*at) < RATE_LIMIT
        {
            return result.clone();
        }
        let result = wake();
        self.last = Some((now, result.clone()));
        result
    }
}

struct WakeService;

#[zbus::interface(name = "org.bluez.GattService1")]
impl WakeService {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str { UUID }
    #[zbus(property)]
    fn primary(&self) -> bool { true }
}

struct Wake {
    active: Arc<AtomicBool>,
    config: PathBuf,
    rate: Mutex<Rate>,
    allowed: fn(&Path, &str) -> bool,
    request: fn() -> Result<(), String>,
}

#[zbus::interface(name = "org.bluez.GattCharacteristic1")]
impl Wake {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str { REQUEST_UUID }
    #[zbus(property)]
    fn service(&self) -> ObjectPath<'_> { ObjectPath::try_from(SERVICE).expect("constant path") }
    #[zbus(property)]
    fn flags(&self) -> Vec<&str> { vec!["secure-write"] }

    async fn write_value(&self, value: Vec<u8>, options: HashMap<String, OwnedValue>,
        #[zbus(connection)] conn: &Connection, #[zbus(header)] header: Header<'_>) -> Result<(), WakeError>
    {
        if !self.active.load(Ordering::Acquire) { return Err(WakeError::NotPermitted("wake disabled".into())); }
        valid_write(&value, &options)?;
        let peer = authorized(conn, &header, &options, &self.config, self.allowed).await?;
        let mut rate = self.rate.lock().map_err(|_| WakeError::Failed("wake state unavailable".into()))?;
        if !self.active.load(Ordering::Acquire) { return Err(WakeError::NotPermitted("wake disabled".into())); }
        if !(self.allowed)(&self.config, &peer) { return Err(denied()); }
        rate.request(Instant::now(), self.request).map_err(WakeError::Failed)
    }
}

struct Advertisement {
    active: Arc<AtomicBool>,
    released: async_channel::Sender<()>,
}

#[zbus::interface(name = "org.bluez.LEAdvertisement1")]
impl Advertisement {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str { "peripheral" }
    #[zbus(property, name = "ServiceUUIDs")]
    fn service_uuids(&self) -> Vec<&str> { vec![UUID] }

    async fn release(&self, #[zbus(connection)] conn: &Connection, #[zbus(header)] header: Header<'_>) {
        if called_by_bluez(conn, &header).await {
            self.active.store(false, Ordering::Release);
            let _ = self.released.try_send(());
        }
    }
}

enum Change { Power, Owner, Released }

async fn run() -> zbus::Result<()> {
    let active = Arc::new(AtomicBool::new(false));
    let (released, release) = async_channel::bounded(1);
    let conn = zbus::connection::Builder::system()?.method_timeout(Duration::from_secs(5))
        .serve_at(APP, fdo::ObjectManager)?
        .serve_at(SERVICE, WakeService)?
        .serve_at(CHARACTERISTIC, Wake { active: active.clone(), config: CONFIG.into(), rate: Mutex::new(Rate::default()), allowed: enrolled, request: wake_wifi })?
        .serve_at(ADVERTISEMENT, Advertisement { active: active.clone(), released })?
        .build().await?;
    let adapter = Proxy::new(&conn, "org.bluez", ADAPTER, "org.bluez.Adapter1").await?;
    let gatt = Proxy::new(&conn, "org.bluez", ADAPTER, "org.bluez.GattManager1").await?;
    let ads = Proxy::new(&conn, "org.bluez", ADAPTER, "org.bluez.LEAdvertisingManager1").await?;
    let mut power = adapter.receive_property_changed::<bool>("Powered").await;
    let mut owner = adapter.receive_owner_changed().await?;
    let root = ObjectPath::try_from(APP)?;
    let ad = ObjectPath::try_from(ADVERTISEMENT)?;
    let options: HashMap<&str, Value<'_>> = HashMap::new();
    loop {
        while !adapter.get_property::<bool>("Powered").await? {
            match future::race(async { if power.next().await.is_some() { Change::Power } else { Change::Owner } }, async { owner.next().await; Change::Owner }).await {
                Change::Power => {}
                _ => return Err(zbus::Error::Failure("BlueZ changed".into())),
            }
        }
        while release.try_recv().is_ok() {}
        gatt.call::<_, _, ()>("RegisterApplication", &(&root, &options)).await?;
        if let Err(e) = ads.call::<_, _, ()>("RegisterAdvertisement", &(&ad, &options)).await {
            let _ = gatt.call::<_, _, ()>("UnregisterApplication", &(&root,)).await;
            return Err(e);
        }
        active.store(true, Ordering::Release);
        println!("secure BLE wake ready");
        loop {
            let change = future::race(
                future::race(async { if power.next().await.is_some() { Change::Power } else { Change::Owner } }, async { owner.next().await; Change::Owner }),
                async { let _ = release.recv().await; Change::Released },
            ).await;
            if matches!(change, Change::Power) && adapter.get_property::<bool>("Powered").await.unwrap_or(false) { continue; }
            active.store(false, Ordering::Release);
            let _ = ads.call::<_, _, ()>("UnregisterAdvertisement", &(&ad,)).await;
            let _ = gatt.call::<_, _, ()>("UnregisterApplication", &(&root,)).await;
            if matches!(change, Change::Owner) || adapter.get_property::<bool>("Powered").await.unwrap_or(false) {
                return Err(zbus::Error::Failure("BLE wake registration lost".into()));
            }
            break;
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if load_peers(Path::new(CONFIG)).is_none_or(|p| p.is_empty()) { return Err("no valid root-managed BLE wake peers".into()); }
    async_io::block_on(run())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_list_requires_valid_addresses_and_exact_identity() {
        assert_eq!(peer_path("aa:bb:cc:dd:ee:ff").as_deref(), Some("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF"));
        assert!(peers("AA:BB:CC:DD:EE:FF\nnot a peer\n").is_none());
        let peers = peers("AA:BB:CC:DD:EE:FF\n00:11:22:33:44:55\n").unwrap();
        assert!(peers.contains("/org/bluez/hci0/dev_00_11_22_33_44_55"));
        assert!(!peers.contains("/org/bluez/hci1/dev_00_11_22_33_44_55"));
    }

    #[test]
    fn strictly_accepts_only_one_le_wake_write() {
        let mut options = HashMap::from([("link".into(), OwnedValue::try_from(Value::from("LE")).unwrap())]);
        assert!(valid_write(&[1], &options).is_ok());
        assert!(valid_write(&[0], &options).is_err());
        assert!(valid_write(&[1, 1], &options).is_err());
        options.insert("offset".into(), OwnedValue::from(1u16));
        assert!(valid_write(&[1], &options).is_err());
        options.remove("offset");
        options.insert("prepare-authorize".into(), OwnedValue::from(true));
        assert!(valid_write(&[1], &options).is_err());
        options.remove("link");
        assert!(valid_write(&[1], &options).is_err());
    }

    #[test]
    fn repeated_requests_are_bounded_and_failure_is_not_retried() {
        let mut rate = Rate::default();
        let now = Instant::now();
        assert!(rate.request(now, || Err("busy".into())).is_err());
        assert!(rate.request(now + Duration::from_secs(1), || panic!("unexpected repeat")).is_err());
        assert!(rate.request(now + RATE_LIMIT, || Ok(())).is_ok());
        assert!(rate.request(now + RATE_LIMIT + Duration::from_secs(1), || panic!("unexpected repeat")).is_ok());
    }
    const GOOD: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF";
    const UNLISTED: &str = "/org/bluez/hci0/dev_00_11_22_33_44_55";
    const UNBONDED: &str = "/org/bluez/hci0/dev_00_11_22_33_44_66";
    static REQUESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static ENROLLED: AtomicBool = AtomicBool::new(true);

    struct Peer { address: &'static str, bonded: bool }
    #[zbus::interface(name = "org.bluez.Device1")]
    impl Peer {
        #[zbus(property)]
        fn address(&self) -> &str { self.address }
        #[zbus(property)]
        fn adapter(&self) -> ObjectPath<'_> { ObjectPath::try_from(ADAPTER).unwrap() }
        #[zbus(property)]
        fn paired(&self) -> bool { true }
        #[zbus(property)]
        fn bonded(&self) -> bool { self.bonded }
        #[zbus(property)]
        fn connected(&self) -> bool { true }
    }

    struct Bus(std::process::Child);
    impl Drop for Bus {
        fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
    }

    #[test]
    fn private_bus_rejects_untrusted_unlisted_unbonded_and_revoked_peers() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let mut bus = Bus(Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address=1"]).stdout(Stdio::piped()).spawn().unwrap());
        let mut address = String::new();
        BufReader::new(bus.0.stdout.take().unwrap()).read_line(&mut address).unwrap();
        async_io::block_on(async {
            let address = address.trim();
            let bluez = zbus::connection::Builder::address(address).unwrap().name("org.bluez").unwrap()
                .serve_at(GOOD, Peer { address: "AA:BB:CC:DD:EE:FF", bonded: true }).unwrap()
                .serve_at(UNLISTED, Peer { address: "00:11:22:33:44:55", bonded: true }).unwrap()
                .serve_at(UNBONDED, Peer { address: "00:11:22:33:44:66", bonded: false }).unwrap()
                .build().await.unwrap();
            let service = zbus::connection::Builder::address(address).unwrap()
                .serve_at(CHARACTERISTIC, Wake {
                    active: Arc::new(AtomicBool::new(true)), config: PathBuf::new(), rate: Mutex::new(Rate::default()),
                    allowed: |_, peer| ENROLLED.load(Ordering::Acquire) && (peer == GOOD || peer == UNBONDED),
                    request: || { REQUESTS.fetch_add(1, Ordering::SeqCst); Ok(()) },
                }).unwrap().build().await.unwrap();
            let other = zbus::connection::Builder::address(address).unwrap().build().await.unwrap();
            let good = Proxy::new(&bluez, service.unique_name().unwrap(), CHARACTERISTIC, "org.bluez.GattCharacteristic1").await.unwrap();
            let bad = Proxy::new(&other, service.unique_name().unwrap(), CHARACTERISTIC, "org.bluez.GattCharacteristic1").await.unwrap();
            for (caller, peer, allowed) in [(&bad, GOOD, false), (&good, UNLISTED, false), (&good, UNBONDED, false), (&good, GOOD, true), (&good, GOOD, true)] {
                let options = HashMap::from([("device", Value::from(ObjectPath::try_from(peer).unwrap())), ("link", Value::from("LE"))]);
                let result: zbus::Result<()> = caller.call("WriteValue", &(vec![1u8], options)).await;
                assert_eq!(result.is_ok(), allowed, "{result:?}");
            }
            assert_eq!(REQUESTS.load(Ordering::SeqCst), 1);
            ENROLLED.store(false, Ordering::Release);
            let options = HashMap::from([("device", Value::from(ObjectPath::try_from(GOOD).unwrap())), ("link", Value::from("LE"))]);
            let result: zbus::Result<()> = good.call("WriteValue", &(vec![1u8], options)).await;
            assert!(result.is_err());
            assert_eq!(REQUESTS.load(Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn wake_requests_radio_on_without_trusting_a_cached_snapshot() {
        use pupin_engine::{Engine, Host, Outcome, Refusal};
        use std::os::unix::net::UnixListener;
        struct Wifi;
        impl Engine for Wifi {
            fn name(&self) -> &'static str { wifi::NAME }
            fn needs_control(&self, _: &[u8]) -> bool { true }
            fn handle(&mut self, call: &[u8], _: Instant) -> Result<Outcome, Refusal> {
                assert!(matches!(wifi::decode(call), Some(wifi::Op::SetRadio(wifi::SetRadio { on: true }))));
                Ok(Outcome::reply(vec![]))
            }
        }
        let dir = std::env::temp_dir().join(format!("pupin-ble-wake-engine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wifi.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let thread = std::thread::spawn(move || {
            let mut host = Host::new();
            host.exit_when_idle(Duration::from_millis(100));
            host.serve(listener, Box::new(Wifi)).unwrap();
            host.run().unwrap();
        });
        let mut client = Client::at(&path).unwrap();
        assert!(request_wifi(&mut client).is_ok());
        drop(client);
        thread.join().unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

}
