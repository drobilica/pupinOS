use pupin_engine::{Client, api::wifi};
use std::{
    collections::HashMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use zbus::{
    Connection, Proxy, fdo,
    message::Header,
    zvariant::{ObjectPath, OwnedValue, Value},
};

const ROOT: &str = "/org/pupin/BatteryProbe";
const SERVICE: &str = "/org/pupin/BatteryProbe/service";
const CHARACTERISTIC: &str = "/org/pupin/BatteryProbe/service/level";
const ADVERTISEMENT: &str = "/org/pupin/BatteryProbeAdvertisement";
const BATTERY_UUID: &str = "0000180f-0000-1000-8000-00805f9b34fb";
const LEVEL_UUID: &str = "00002a19-0000-1000-8000-00805f9b34fb";
const ADAPTER: &str = "/org/bluez/hci0";
const WAKE_SERVICE: &str = "/org/pupin/BatteryProbe/wake";
const WAKE_CHARACTERISTIC: &str = "/org/pupin/BatteryProbe/wake/request";
const WAKE_UUID: &str = "c26fe3f8-3254-4afb-9bba-7c5d854f76a0";
const WAKE_REQUEST_UUID: &str = "c26fe3f8-3254-4afb-9bba-7c5d854f76a1";

struct Service;

#[zbus::interface(name = "org.bluez.GattService1")]
impl Service {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        BATTERY_UUID
    }
    #[zbus(property)]
    fn primary(&self) -> bool {
        true
    }
}

struct Level {
    capacity: fn() -> std::io::Result<String>,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum ProbeError {
    NotAuthorized(String),
    InvalidOffset(String),
    InvalidValueLength(String),
    NotPermitted(String),
    Failed(String),
    #[zbus(error)]
    ZBus(zbus::Error),
}

fn read_level(value: &str, offset: u16) -> Result<Vec<u8>, ProbeError> {
    let level = value
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|level| *level <= 100)
        .ok_or_else(|| ProbeError::Failed("battery level unavailable".into()))?;
    match offset {
        0 => Ok(vec![level]),
        1 => Ok(Vec::new()),
        _ => Err(ProbeError::InvalidOffset(
            "invalid battery level offset".into(),
        )),
    }
}

async fn called_by_bluez(connection: &Connection, header: &Header<'_>) -> bool {
    let Ok(bus) = fdo::DBusProxy::new(connection).await else {
        return false;
    };
    let Ok(name) = "org.bluez".try_into() else {
        return false;
    };
    let Ok(owner) = bus.get_name_owner(name).await else {
        return false;
    };
    header
        .sender()
        .is_some_and(|sender| sender.as_str() == owner.as_str())
}

async fn bonded_peer(
    connection: &Connection,
    header: &Header<'_>,
    options: &HashMap<String, OwnedValue>,
) -> Result<String, ProbeError> {
    let denied = || ProbeError::NotAuthorized("bonded Bluetooth peer required".into());
    if !called_by_bluez(connection, header).await {
        return Err(denied());
    }
    let device = options
        .get("device")
        .and_then(|v| <&ObjectPath<'_>>::try_from(v).ok())
        .ok_or_else(denied)?;
    let peer = Proxy::new(
        connection,
        "org.bluez",
        device.as_str(),
        "org.bluez.Device1",
    )
    .await
    .map_err(|_| denied())?;
    if !peer.get_property::<bool>("Paired").await.unwrap_or(false)
        || !peer.get_property::<bool>("Bonded").await.unwrap_or(false)
    {
        return Err(denied());
    }
    Ok(device.as_str().into())
}

struct WakeService;

#[zbus::interface(name = "org.bluez.GattService1")]
impl WakeService {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        WAKE_UUID
    }
    #[zbus(property)]
    fn primary(&self) -> bool {
        true
    }
}

struct Wake {
    peer: String,
    request: fn() -> Result<(), String>,
    result: OnceLock<Result<(), String>>,
    active: Arc<AtomicBool>,
    deadline: Instant,
}

fn peer_path(address: &str) -> Result<String, &'static str> {
    let groups: Vec<_> = address.split(':').collect();
    if groups.len() != 6
        || groups
            .iter()
            .any(|part| part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("wake peer must be a Bluetooth MAC address");
    }
    Ok(format!(
        "{ADAPTER}/dev_{}",
        groups.join("_").to_ascii_uppercase()
    ))
}

fn wake_wifi() -> Result<(), String> {
    let mut client = Client::connect(wifi::NAME).map_err(|e| e.to_string())?;
    client
        .call(
            wifi::NAME,
            wifi::call(wifi::Op::SetRadio(wifi::SetRadio { on: true })),
            true,
            Duration::from_secs(3),
        )
        .map_err(|e| e.to_string())?;
    println!("authenticated Wi-Fi wake requested");
    Ok(())
}

#[zbus::interface(name = "org.bluez.GattCharacteristic1")]
impl Wake {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        WAKE_REQUEST_UUID
    }
    #[zbus(property)]
    fn service(&self) -> ObjectPath<'_> {
        ObjectPath::try_from(WAKE_SERVICE).expect("constant path")
    }
    #[zbus(property)]
    fn flags(&self) -> Vec<&str> {
        vec!["secure-write"]
    }

    async fn write_value(
        &self,
        value: Vec<u8>,
        options: HashMap<String, OwnedValue>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), ProbeError> {
        if bonded_peer(connection, &header, &options).await? != self.peer {
            return Err(ProbeError::NotAuthorized("wake peer not enrolled".into()));
        }
        if options.get("link").and_then(|v| <&str>::try_from(v).ok()) != Some("LE") {
            return Err(ProbeError::NotPermitted(
                "wake requires LE transport".into(),
            ));
        }
        let offset = options
            .get("offset")
            .map(u16::try_from)
            .transpose()
            .map_err(|_| ProbeError::InvalidOffset("invalid offset".into()))?
            .unwrap_or(0);
        if offset != 0 {
            return Err(ProbeError::InvalidOffset(
                "wake requires offset zero".into(),
            ));
        }
        if value.len() != 1 {
            return Err(ProbeError::InvalidValueLength(
                "wake requires one byte".into(),
            ));
        }
        if value != [1] {
            return Err(ProbeError::NotPermitted("wake requires byte 1".into()));
        }
        if !self.active.load(Ordering::Acquire) || Instant::now() >= self.deadline {
            return Err(ProbeError::NotPermitted("wake probe expired".into()));
        }
        self.result
            .get_or_init(|| {
                if !self.active.load(Ordering::Acquire) || Instant::now() >= self.deadline {
                    return Err("wake probe expired".into());
                }
                (self.request)()
            })
            .clone()
            .map_err(ProbeError::Failed)
    }
}

#[zbus::interface(name = "org.bluez.GattCharacteristic1")]
impl Level {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        LEVEL_UUID
    }
    #[zbus(property)]
    fn service(&self) -> ObjectPath<'_> {
        ObjectPath::try_from(SERVICE).expect("constant path")
    }
    #[zbus(property)]
    fn flags(&self) -> Vec<&str> {
        vec!["secure-read"]
    }

    async fn read_value(
        &self,
        options: HashMap<String, OwnedValue>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<Vec<u8>, ProbeError> {
        bonded_peer(connection, &header, &options).await?;
        let offset = options
            .get("offset")
            .map(u16::try_from)
            .transpose()
            .map_err(|_| ProbeError::InvalidOffset("invalid offset".into()))?
            .unwrap_or(0);
        let level = (self.capacity)()
            .map_err(|_| ProbeError::Failed("battery level unavailable".into()))?;
        read_level(&level, offset)
    }
}

struct Advertisement {
    timeout: u16,
    released: async_channel::Sender<()>,
    wake: bool,
    active: Arc<AtomicBool>,
}

#[zbus::interface(name = "org.bluez.LEAdvertisement1")]
impl Advertisement {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        "peripheral"
    }
    #[zbus(property, name = "ServiceUUIDs")]
    fn service_uuids(&self) -> Vec<&str> {
        if self.wake {
            vec![BATTERY_UUID, WAKE_UUID]
        } else {
            vec![BATTERY_UUID]
        }
    }
    #[zbus(property, name = "Timeout")]
    fn timeout(&self) -> u16 {
        self.timeout
    }
    async fn release(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) {
        if called_by_bluez(connection, &header).await {
            self.active.store(false, Ordering::Release);
            let _ = self.released.try_send(());
        }
    }
}

async fn run(seconds: u16, wake_peer: Option<String>) -> zbus::Result<()> {
    let (released, release) = async_channel::bounded(1);
    let active = Arc::new(AtomicBool::new(true));
    let deadline = Instant::now() + Duration::from_secs(u64::from(seconds));
    let mut builder = zbus::connection::Builder::system()?
        .method_timeout(Duration::from_secs(5))
        .serve_at(ROOT, fdo::ObjectManager)?
        .serve_at(SERVICE, Service)?
        .serve_at(
            CHARACTERISTIC,
            Level {
                capacity: || std::fs::read_to_string("/sys/class/power_supply/bq27220-0/capacity"),
            },
        )?
        .serve_at(
            ADVERTISEMENT,
            Advertisement {
                timeout: seconds + 5,
                released,
                wake: wake_peer.is_some(),
                active: active.clone(),
            },
        )?;
    if let Some(peer) = wake_peer.as_ref() {
        builder = builder.serve_at(WAKE_SERVICE, WakeService)?.serve_at(
            WAKE_CHARACTERISTIC,
            Wake {
                peer: peer.clone(),
                request: wake_wifi,
                result: OnceLock::new(),
                active: active.clone(),
                deadline,
            },
        )?;
    }
    let conn = builder.build().await?;
    if let Some(peer) = wake_peer {
        let device = Proxy::new(&conn, "org.bluez", peer.as_str(), "org.bluez.Device1").await?;
        if !device.get_property::<bool>("Paired").await?
            || !device.get_property::<bool>("Bonded").await?
        {
            return Err(zbus::Error::Failure(
                "wake peer must already be bonded".into(),
            ));
        }
    }
    let gatt = Proxy::new(&conn, "org.bluez", ADAPTER, "org.bluez.GattManager1").await?;
    let advertising = Proxy::new(
        &conn,
        "org.bluez",
        ADAPTER,
        "org.bluez.LEAdvertisingManager1",
    )
    .await?;
    let root = ObjectPath::try_from(ROOT)?;
    let advertisement = ObjectPath::try_from(ADVERTISEMENT)?;
    let options: HashMap<&str, Value<'_>> = HashMap::new();
    gatt.call::<_, _, ()>("RegisterApplication", &(&root, &options))
        .await?;
    if let Err(error) = advertising
        .call::<_, _, ()>("RegisterAdvertisement", &(&advertisement, &options))
        .await
    {
        let _ = gatt
            .call::<_, _, ()>("UnregisterApplication", &(&root,))
            .await;
        return Err(error);
    }
    println!("bonded battery probe registered for {seconds} seconds");
    let completed = futures_lite::future::race(
        async {
            async_io::Timer::at(deadline).await;
            true
        },
        async {
            let _ = release.recv().await;
            false
        },
    )
    .await;
    active.store(false, Ordering::Release);
    let remove_advertisement = advertising
        .call::<_, _, ()>("UnregisterAdvertisement", &(&advertisement,))
        .await;
    gatt.call::<_, _, ()>("UnregisterApplication", &(&root,))
        .await?;
    if !completed {
        return Err(zbus::Error::Failure(
            "advertisement removed early; measurement incomplete".into(),
        ));
    }
    remove_advertisement?;
    println!("battery probe removed");
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let seconds = args
        .next()
        .map(|s| s.parse::<u16>())
        .transpose()?
        .unwrap_or(15);
    if !(1..=300).contains(&seconds) {
        return Err("duration must be 1–300 seconds".into());
    }
    let wake_peer = match args.next().as_deref() {
        None => None,
        Some("--wake-peer") => Some(peer_path(
            &args.next().ok_or("wake peer address required")?,
        )?),
        _ => return Err("usage: ble-battery-probe [seconds [--wake-peer MAC]]".into()),
    };
    if args.next().is_some() {
        return Err("unexpected argument".into());
    }
    async_io::block_on(run(seconds, wake_peer))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const FAILED_WAKE: &str = "/org/pupin/BatteryProbe/wake/failed";
    static FAILED_REQUESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    const ALLOWED: &str = "/org/bluez/hci0/dev_F4_4E_FC_89_F3_31";
    static WAKE_REQUESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    struct Peer {
        paired: bool,
        bonded: bool,
    }

    #[zbus::interface(name = "org.bluez.Device1")]
    impl Peer {
        #[zbus(property)]
        fn paired(&self) -> bool {
            self.paired
        }
        #[zbus(property)]
        fn bonded(&self) -> bool {
            self.bonded
        }
    }

    struct Bus(std::process::Child);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn private_bus_allows_only_bluez_with_a_bonded_peer() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let mut bus = Bus(Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("private D-Bus test daemon"));
        let mut address = String::new();
        BufReader::new(bus.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        assert!(!address.trim().is_empty());
        async_io::block_on(async {
            let address = address.trim();
            let bluez = zbus::connection::Builder::address(address)
                .unwrap()
                .name("org.bluez")
                .unwrap()
                .serve_at(
                    ALLOWED,
                    Peer {
                        paired: true,
                        bonded: true,
                    },
                )
                .unwrap()
                .serve_at(
                    "/peer/bonded",
                    Peer {
                        paired: true,
                        bonded: true,
                    },
                )
                .unwrap()
                .serve_at(
                    "/peer/paired",
                    Peer {
                        paired: true,
                        bonded: false,
                    },
                )
                .unwrap()
                .serve_at(
                    "/peer/unpaired",
                    Peer {
                        paired: false,
                        bonded: true,
                    },
                )
                .unwrap()
                .build()
                .await
                .unwrap();
            let active = Arc::new(AtomicBool::new(true));
            let service = zbus::connection::Builder::address(address)
                .unwrap()
                .serve_at(
                    CHARACTERISTIC,
                    Level {
                        capacity: || Ok("82".into()),
                    },
                )
                .unwrap()
                .serve_at(
                    WAKE_CHARACTERISTIC,
                    Wake {
                        peer: ALLOWED.into(),
                        request: || {
                            WAKE_REQUESTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            Ok(())
                        },
                        result: OnceLock::new(),
                        active: active.clone(),
                        deadline: Instant::now() + Duration::from_secs(30),
                    },
                )
                .unwrap()
                .serve_at(
                    FAILED_WAKE,
                    Wake {
                        peer: ALLOWED.into(),
                        request: || {
                            FAILED_REQUESTS.fetch_add(1, Ordering::SeqCst);
                            Err("engine unavailable".into())
                        },
                        result: OnceLock::new(),
                        active: active.clone(),
                        deadline: Instant::now() + Duration::from_secs(30),
                    },
                )
                .unwrap()
                .build()
                .await
                .unwrap();
            let untrusted = zbus::connection::Builder::address(address)
                .unwrap()
                .build()
                .await
                .unwrap();
            let good = Proxy::new(
                &bluez,
                service.unique_name().unwrap(),
                CHARACTERISTIC,
                "org.bluez.GattCharacteristic1",
            )
            .await
            .unwrap();
            let bad = Proxy::new(
                &untrusted,
                service.unique_name().unwrap(),
                CHARACTERISTIC,
                "org.bluez.GattCharacteristic1",
            )
            .await
            .unwrap();
            for (proxy, path, allowed) in [
                (&good, "/peer/bonded", true),
                (&good, "/peer/paired", false),
                (&good, "/peer/unpaired", false),
                (&good, "/peer/missing", false),
                (&bad, "/peer/bonded", false),
            ] {
                let options =
                    HashMap::from([("device", Value::from(ObjectPath::try_from(path).unwrap()))]);
                let read: zbus::Result<Vec<u8>> = proxy.call("ReadValue", &(options,)).await;
                if allowed {
                    assert_eq!(read.unwrap(), [82]);
                } else {
                    assert!(
                        read.unwrap_err()
                            .to_string()
                            .contains("bonded Bluetooth peer required")
                    );
                }
            }
            let missing: HashMap<&str, Value<'_>> = HashMap::new();
            let read: zbus::Result<Vec<u8>> = good.call("ReadValue", &(missing,)).await;
            assert!(
                read.unwrap_err()
                    .to_string()
                    .contains("bonded Bluetooth peer required")
            );
            let wake = Proxy::new(
                &bluez,
                service.unique_name().unwrap(),
                WAKE_CHARACTERISTIC,
                "org.bluez.GattCharacteristic1",
            )
            .await
            .unwrap();
            let untrusted_wake = Proxy::new(
                &untrusted,
                service.unique_name().unwrap(),
                WAKE_CHARACTERISTIC,
                "org.bluez.GattCharacteristic1",
            )
            .await
            .unwrap();
            let device = Value::from(ObjectPath::try_from(ALLOWED).unwrap());
            for options in [
                HashMap::from([("device", device.clone()), ("link", Value::from("BR/EDR"))]),
                HashMap::from([("device", device.clone())]),
                HashMap::from([("link", Value::from("LE"))]),
                HashMap::from([
                    ("device", Value::from(ALLOWED)),
                    ("link", Value::from("LE")),
                ]),
            ] {
                let result: zbus::Result<()> = wake.call("WriteValue", &(vec![1u8], options)).await;
                assert!(result.is_err());
                assert_eq!(WAKE_REQUESTS.load(Ordering::SeqCst), 0);
            }
            let failed = Proxy::new(
                &bluez,
                service.unique_name().unwrap(),
                FAILED_WAKE,
                "org.bluez.GattCharacteristic1",
            )
            .await
            .unwrap();
            for _ in 0..2 {
                let options =
                    HashMap::from([("device", device.clone()), ("link", Value::from("LE"))]);
                let result: zbus::Result<()> =
                    failed.call("WriteValue", &(vec![1u8], options)).await;
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("engine unavailable")
                );
            }
            assert_eq!(FAILED_REQUESTS.load(Ordering::SeqCst), 1);
            for (proxy, path, value, offset, allowed) in [
                (&wake, "/peer/bonded", vec![1u8], 0u16, false),
                (&untrusted_wake, ALLOWED, vec![1], 0, false),
                (&wake, ALLOWED, vec![0], 0, false),
                (&wake, ALLOWED, vec![], 0, false),
                (&wake, ALLOWED, vec![1, 1], 0, false),
                (&wake, ALLOWED, vec![1], 1, false),
                (&wake, ALLOWED, vec![1], 0, true),
                (&wake, ALLOWED, vec![1], 0, true),
            ] {
                let options = HashMap::from([
                    ("device", Value::from(ObjectPath::try_from(path).unwrap())),
                    ("offset", Value::from(offset)),
                    ("link", Value::from("LE")),
                ]);
                let result: zbus::Result<()> = proxy.call("WriteValue", &(value, options)).await;
                assert_eq!(result.is_ok(), allowed, "{path}");
                assert_eq!(WAKE_REQUESTS.load(Ordering::SeqCst), usize::from(allowed));
            }
            active.store(false, Ordering::Release);
            let options = HashMap::from([
                (
                    "device",
                    Value::from(ObjectPath::try_from(ALLOWED).unwrap()),
                ),
                ("link", Value::from("LE")),
            ]);
            let result: zbus::Result<()> = wake.call("WriteValue", &(vec![1u8], options)).await;
            assert!(result.unwrap_err().to_string().contains("expired"));
            assert_eq!(WAKE_REQUESTS.load(Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn wake_peer_must_be_a_device_address() {
        assert_eq!(peer_path("f4:4e:fc:89:f3:31"), Ok(ALLOWED.into()));
        for address in ["", "00:11", "00:11:xx:33:44:55", "/peer/bonded"] {
            assert!(peer_path(address).is_err());
        }
    }

    #[test]
    fn battery_value_is_bounded_and_obeys_offset() {
        assert_eq!(read_level("82\n", 0).unwrap(), [82]);
        assert!(read_level("82", 1).unwrap().is_empty());
        for value in ["", "-1", "101", "unknown"] {
            assert!(read_level(value, 0).is_err());
        }
        assert!(matches!(
            read_level("82", 2),
            Err(ProbeError::InvalidOffset(_))
        ));
    }
}
