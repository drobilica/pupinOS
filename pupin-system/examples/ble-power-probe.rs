use std::{collections::HashMap, time::Duration};
use zbus::zvariant::{ObjectPath, Value};

const PATH: &str = "/org/pupin/PowerProbe";
struct Advertisement {
    timeout: u16,
    released: async_channel::Sender<()>,
}

#[zbus::interface(name = "org.bluez.LEAdvertisement1")]
impl Advertisement {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        "broadcast"
    }

    #[zbus(property, name = "ServiceUUIDs")]
    fn service_uuids(&self) -> Vec<&str> {
        vec!["4712b2cb-35b4-4c4a-90ed-039a33da8a9c"]
    }

    #[zbus(property, name = "Timeout")]
    fn timeout(&self) -> u16 {
        self.timeout
    }

    fn release(&self) {
        let _ = self.released.try_send(());
    }
}

async fn completed(duration: Duration, released: &async_channel::Receiver<()>) -> bool {
    futures_lite::future::race(
        async {
            async_io::Timer::after(duration).await;
            true
        },
        async {
            let _ = released.recv().await;
            false
        },
    )
    .await
}

async fn run(seconds: u16) -> zbus::Result<()> {
    let (released, release) = async_channel::bounded(1);
    let advertisement = Advertisement {
        timeout: seconds + 5,
        released,
    };
    let conn = zbus::connection::Builder::system()?
        .serve_at(PATH, advertisement)?
        .build()
        .await?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.bluez",
        "/org/bluez/hci0",
        "org.bluez.LEAdvertisingManager1",
    )
    .await?;
    let path = ObjectPath::try_from(PATH)?;
    let options: HashMap<&str, Value<'_>> = HashMap::new();
    proxy
        .call::<_, _, ()>("RegisterAdvertisement", &(&path, options))
        .await?;
    println!("broadcast registered for {seconds} seconds");
    if !completed(Duration::from_secs(u64::from(seconds)), &release).await {
        return Err(zbus::Error::Failure(
            "advertisement removed early; measurement incomplete".into(),
        ));
    }
    proxy
        .call::<_, _, ()>("UnregisterAdvertisement", &(&path,))
        .await?;
    println!("broadcast removed");
    Ok(())
}

fn duration(value: Option<&str>) -> Result<u16, Box<dyn std::error::Error>> {
    let seconds = value.map(str::parse::<u16>).transpose()?.unwrap_or(15);
    if !(1..=300).contains(&seconds) {
        return Err("duration must be 1–300 seconds".into());
    }
    Ok(seconds)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let seconds = duration(args.next().as_deref())?;
    if args.next().is_some() {
        return Err("usage: ble-power-probe [seconds]".into());
    }
    async_io::block_on(run(seconds))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_accepts_only_the_bounded_range() {
        assert_eq!(duration(None).unwrap(), 15);
        assert_eq!(duration(Some("1")).unwrap(), 1);
        assert_eq!(duration(Some("300")).unwrap(), 300);
        for invalid in ["0", "301", "-1", "abc"] {
            assert!(duration(Some(invalid)).is_err());
        }
    }

    #[test]
    fn early_release_fails_the_measurement() {
        let (send, receive) = async_channel::bounded(1);
        send.try_send(()).unwrap();
        assert!(!async_io::block_on(completed(
            Duration::from_secs(1),
            &receive
        )));
        assert!(async_io::block_on(completed(Duration::ZERO, &receive)));
    }
}
