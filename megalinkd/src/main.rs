//! megaLink on pupinOS.

mod hw;

use hw::{Keyboard, Screen};
use megalink_server::{Server, wireless::Wireless};
use std::net::TcpListener;
use std::os::fd::OwnedFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut fds = hw::listen_fds();
    let take = |fds: &mut Vec<(String, OwnedFd)>, name: &str| {
        fds.iter()
            .position(|(n, _)| n == name)
            .map(|i| fds.remove(i).1)
    };
    let stored = take(&mut fds, "uinput");
    let usb = take(&mut fds, "megalink");
    let wifi = take(&mut fds, "wifi");
    let pairing = take(&mut fds, "pairing");
    let from_systemd = usb.is_some() || wifi.is_some() || pairing.is_some();
    let listener = if let Some(fd) = usb {
        Some(UnixListener::from(fd))
    } else if let (Some("--listen"), Some(path)) = (args.get(1).map(String::as_str), args.get(2)) {
        let listener = UnixListener::bind(path).unwrap_or_else(|e| fail(&format!("{path}: {e}")));
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .unwrap_or_else(|e| fail(&e.to_string()));
        Some(listener)
    } else {
        None
    };
    if let Some(listener) = &listener {
        listener
            .set_nonblocking(true)
            .unwrap_or_else(|e| fail(&e.to_string()));
    }
    let wireless = match (wifi, pairing) {
        (Some(wifi), Some(pairing)) => {
            let state = std::env::var_os("STATE_DIRECTORY")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| "/var/lib/megalink".into());
            Some(
                Wireless::start(
                    TcpListener::from(wifi),
                    UnixListener::from(pairing),
                    state,
                    pupin_engine::access::DEVICE_UID,
                    pupin_gfx::screen_privacy::held,
                )
                .unwrap_or_else(|e| fail(&format!("Wi-Fi: {e}"))),
            )
        }
        (None, None) => None,
        _ => fail("Wi-Fi and pairing sockets must be started together"),
    };
    if listener.is_none() && wireless.is_none() {
        fail("usage: megalinkd --listen SOCKET or systemd activation");
    }
    let screen = Screen::open().unwrap_or_else(|e| fail(&format!("framebuffer: {e}")));
    hw::led(false);
    let (mut keyboard, created) =
        Keyboard::adopt_or_create(stored).unwrap_or_else(|e| fail(&format!("uinput: {e}")));
    if !created {
        keyboard.release_all();
    }
    if created
        && from_systemd
        && let Err(e) = hw::fd_store(keyboard.fd(), "uinput")
    {
        eprintln!("megalinkd: keeping the keyboard: {e}");
    }
    let shell =
        SocketAddr::from_abstract_name(b"pupinui-control").unwrap_or_else(|e| fail(&e.to_string()));
    let name = std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let mut server = Server::new(
        screen,
        keyboard,
        shell,
        Path::new(pupin_engine::SOCKET_DIR),
        name,
    )
    .idle_exit(from_systemd)
    .indicator(hw::led);
    if let Some(listener) = listener {
        server.listen(listener);
    }
    if let Some(wireless) = wireless {
        server.listen(wireless);
    }
    if let Err(e) = server.run(None) {
        fail(&e.to_string());
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("megalinkd: {msg}");
    std::process::exit(1)
}
