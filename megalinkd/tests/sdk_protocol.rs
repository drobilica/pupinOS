use megalink_server::{Keyboard, Screen, Server};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

struct Device;

impl Screen for Device {
    fn read(&mut self, frame: &mut [u8]) -> io::Result<()> {
        frame.fill(0);
        Ok(())
    }
}

impl Keyboard for Device {
    fn set(&mut self, _: u16, _: bool) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn accepts_existing_megalink_v1_client() -> io::Result<()> {
    let address =
        SocketAddr::from_abstract_name(format!("pupin-test-{}", std::process::id()).as_bytes())?;
    let listener = UnixListener::bind_addr(&address)?;
    listener.set_nonblocking(true)?;
    let mut client = UnixStream::connect_addr(&address)?;
    client.set_read_timeout(Some(Duration::from_secs(5)))?;
    let (stop, wake) = UnixStream::pair()?;
    let server = std::thread::spawn(move || {
        let mut sdk = Server::new(
            Device,
            Device,
            address,
            Path::new(pupin_engine::SOCKET_DIR),
            "zero".into(),
        );
        sdk.listen(listener);
        sdk.run(Some(stop.as_raw_fd()))
    });

    // Frozen v1 Hello with request ID 7, independent of the candidate SDK's encoder.
    client.write_all(&[6, 0, 0, 0, 8, 7, 82, 2, 8, 1])?;
    let mut size = [0; 4];
    client.read_exact(&mut size)?;
    let len = u32::from_le_bytes(size) as usize;
    assert!((6..128).contains(&len));
    let mut response = vec![0; len];
    client.read_exact(&mut response)?;
    assert_eq!(&response[..6], &[8, 7, 90, (len - 4) as u8, 8, 1]);
    assert!(response.windows(6).any(|w| w == b"\x2a\x04zero"));
    drop(wake);
    server.join().unwrap()
}
