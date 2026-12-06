//! megaLink on pupinOS.

mod hw;

use hw::{Keyboard, Screen};
use megalink_server::Server;
use std::os::fd::OwnedFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut fds = hw::listen_fds();
    let take = |fds: &mut Vec<(String, OwnedFd)>, name: &str| fds.iter().position(|(n, _)| n == name).map(|i| fds.remove(i).1);
    let stored = take(&mut fds, "uinput");
    let (listener, from_systemd) = match (take(&mut fds, "megalink").or_else(|| fds.pop().map(|f| f.1)), args.get(1).map(String::as_str), args.get(2)) {
        (Some(fd), _, _) => (UnixListener::from(fd), true),
        (None, Some("--listen"), Some(path)) => {
            let _ = std::fs::remove_file(path);
            let l = UnixListener::bind(path).unwrap_or_else(|e| fail(&format!("{path}: {e}")));
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            (l, false)
        }
        _ => fail("usage: megalinkd --listen <socket>   (or started by megalinkd.socket)"),
    };
    listener.set_nonblocking(true).unwrap_or_else(|e| fail(&e.to_string()));
    let screen = Screen::open().unwrap_or_else(|e| fail(&format!("framebuffer: {e}")));
    hw::led(false);
    let (mut keyboard, created) = Keyboard::adopt_or_create(stored).unwrap_or_else(|e| fail(&format!("uinput: {e}")));
    if !created {
        keyboard.release_all();
    }
    if created
        && from_systemd
        && let Err(e) = hw::fd_store(keyboard.fd(), "uinput")
    {
        eprintln!("megalinkd: keeping the keyboard: {e}");
    }
    let shell = SocketAddr::from_abstract_name(b"pupinui-control").unwrap_or_else(|e| fail(&e.to_string()));
    let name = std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).unwrap_or_default();
    let mut server = Server::new(listener, screen, keyboard, shell, Path::new(pupin_engine::SOCKET_DIR), name)
        .idle_exit(from_systemd)
        .indicator(hw::led);
    if let Err(e) = server.run(None) {
        fail(&e.to_string());
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("megalinkd: {msg}");
    std::process::exit(1)
}
