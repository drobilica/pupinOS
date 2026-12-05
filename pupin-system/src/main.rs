//! pupin-system: the host process for pupinOS's system engines. systemd starts it when one of
//! the engines' sockets is used; it exits a minute after the last client leaves.

mod bluetooth;
mod display;
mod jobs;
mod power;
mod rtnetlink;
mod screen;
mod sound;
mod tool;
mod uevents;
mod wifi;

use pupin_engine::{Engine, Host};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

const IDLE_EXIT: Duration = Duration::from_secs(60);
const USAGE: &str = "usage: pupin-system [--session] [--listen-dir DIR] [--test-engine]";

struct Options {
    listen_dir: Option<PathBuf>,
    test_engine: bool,
    /// The session host: the engines that run as the device user (sound, through its PipeWire).
    session: bool,
}

fn options() -> Options {
    let mut o = Options { listen_dir: None, test_engine: false, session: false };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--listen-dir" => o.listen_dir = Some(args.next().map(PathBuf::from).unwrap_or_else(|| fail(USAGE))),
            "--test-engine" => o.test_engine = true,
            "--session" => o.session = true,
            _ => fail(&format!("unknown argument {a}\n{USAGE}")),
        }
    }
    o
}

fn engines(o: &Options) -> Vec<Box<dyn Engine>> {
    if o.session {
        return vec![Box::new(sound::SoundEngine::session())];
    }
    let screen = screen::Screen::new(std::time::Instant::now());
    let mut v: Vec<Box<dyn Engine>> = vec![
        Box::new(display::DisplayEngine::system(screen.clone())),
        Box::new(power::PowerEngine::default()),
        Box::new(wifi::WifiEngine::system(screen)),
        Box::new(bluetooth::BluetoothEngine::system()),
    ];
    if o.test_engine {
        v.push(Box::new(pupin_engine::test_engine::TestEngine::default()));
    }
    v
}

/// The engine's socket from systemd, or a new one in `--listen-dir` when run by hand.
fn listener(name: &str, from_systemd: &mut Vec<(String, OwnedFd)>, dir: Option<&Path>) -> UnixListener {
    if let Some(i) = from_systemd.iter().position(|(n, _)| n == name) {
        return UnixListener::from(from_systemd.remove(i).1);
    }
    let Some(dir) = dir else { fail(&format!("no socket for engine {name}: start it through its socket unit or with --listen-dir")) };
    let path = pupin_engine::socket_in(dir, name);
    let _ = std::fs::remove_file(&path);
    let l = UnixListener::bind(&path).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666));
    l
}

fn main() {
    let o = options();
    let mut from_systemd = pupin_engine::systemd::listen_fds();
    let socket_activated = !from_systemd.is_empty();
    let engines = engines(&o);
    let mut host = Host::new();
    host.stop_on_signals().unwrap_or_else(|e| fail(&e.to_string()));
    if socket_activated {
        host.exit_when_idle(IDLE_EXIT);
    }
    for engine in engines {
        let l = listener(engine.name(), &mut from_systemd, o.listen_dir.as_deref());
        host.serve(l, engine).unwrap_or_else(|e| fail(&e.to_string()));
    }
    if let Some((name, _)) = from_systemd.first() {
        fail(&format!("systemd passed socket {name:?}, which no engine here serves"));
    }
    if let Err(e) = host.run() {
        fail(&e.to_string());
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("pupin-system: {msg}");
    std::process::exit(1)
}
