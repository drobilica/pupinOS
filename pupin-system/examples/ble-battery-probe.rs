use std::{collections::HashMap, time::Duration};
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
enum ReadError {
    NotAuthorized(String),
    InvalidOffset(String),
    Failed(String),
    #[zbus(error)]
    ZBus(zbus::Error),
}

fn read_level(value: &str, offset: u16) -> Result<Vec<u8>, ReadError> {
    let level = value
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|level| *level <= 100)
        .ok_or_else(|| ReadError::Failed("battery level unavailable".into()))?;
    match offset {
        0 => Ok(vec![level]),
        1 => Ok(Vec::new()),
        _ => Err(ReadError::InvalidOffset(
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
    ) -> Result<Vec<u8>, ReadError> {
        let denied = || ReadError::NotAuthorized("bonded Bluetooth peer required".into());
        if !called_by_bluez(connection, &header).await {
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
        let offset = options
            .get("offset")
            .map(u16::try_from)
            .transpose()
            .map_err(|_| ReadError::InvalidOffset("invalid offset".into()))?
            .unwrap_or(0);
        let level =
            (self.capacity)().map_err(|_| ReadError::Failed("battery level unavailable".into()))?;
        read_level(&level, offset)
    }
}

struct Advertisement {
    timeout: u16,
    released: async_channel::Sender<()>,
}

#[zbus::interface(name = "org.bluez.LEAdvertisement1")]
impl Advertisement {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        "peripheral"
    }
    #[zbus(property, name = "ServiceUUIDs")]
    fn service_uuids(&self) -> Vec<&str> {
        vec![BATTERY_UUID]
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
            let _ = self.released.try_send(());
        }
    }
}

async fn run(seconds: u16) -> zbus::Result<()> {
    let (released, release) = async_channel::bounded(1);
    let conn = zbus::connection::Builder::system()?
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
            },
        )?
        .build()
        .await?;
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
            async_io::Timer::after(Duration::from_secs(u64::from(seconds))).await;
            true
        },
        async {
            let _ = release.recv().await;
            false
        },
    )
    .await;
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
    let seconds = std::env::args()
        .nth(1)
        .map(|s| s.parse::<u16>())
        .transpose()?
        .unwrap_or(15);
    if !(1..=300).contains(&seconds) {
        return Err("duration must be 1–300 seconds".into());
    }
    async_io::block_on(run(seconds))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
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
            let service = zbus::connection::Builder::address(address)
                .unwrap()
                .serve_at(
                    CHARACTERISTIC,
                    Level {
                        capacity: || Ok("82".into()),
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
        });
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
            Err(ReadError::InvalidOffset(_))
        ));
    }
}
