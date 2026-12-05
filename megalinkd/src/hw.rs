//! Device access: the framebuffer and its change signals, the virtual keyboard, the activity
//! LED, and systemd's socket and file-descriptor-store handover.

use megalink_proto::FRAME_BYTES;
use pupin_gfx::Key;
use pupin_gfx::input::{REMOTE_KEYBOARD, map_key};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::FileExt;

const FB: &str = "/dev/fb0";
const TRANSFERS: &str = "/sys/bus/spi/devices/spi0.0/statistics/transfers";
const LED: &str = "/sys/class/leds/ACT";

pub struct Screen {
    fb: File,
    pub buf: Vec<u8>,
    transfers: Option<File>,
    last_transfers: u64,
    inotify: Option<OwnedFd>,
}

impl Screen {
    pub fn open() -> io::Result<Screen> {
        let fb = File::open(FB)?;
        let transfers = File::open(TRANSFERS).ok();
        let mut s = Screen { fb, buf: vec![0; FRAME_BYTES], transfers, last_transfers: 0, inotify: None };
        s.last_transfers = s.transfers();
        Ok(s)
    }

    pub fn read(&mut self) -> io::Result<()> {
        self.fb.read_exact_at(&mut self.buf, 0)
    }

    fn transfers(&self) -> u64 {
        let Some(f) = &self.transfers else { return 0 };
        let mut b = [0u8; 24];
        let n = f.read_at(&mut b, 0).unwrap_or(0);
        std::str::from_utf8(&b[..n]).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
    }

    /// True when the panel was sent something since the last call: the fallback for apps
    /// that draw through mmap, which inotify does not see.
    pub fn transfers_moved(&mut self) -> bool {
        let t = self.transfers();
        let moved = t != self.last_transfers;
        self.last_transfers = t;
        moved
    }

    /// inotify IN_MODIFY on the framebuffer: one event per write() by an app.
    pub fn watch(&mut self, on: bool) {
        if !on {
            self.inotify = None;
            return;
        }
        if self.inotify.is_some() {
            return;
        }
        // SAFETY: a new descriptor owned from here on.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return;
        }
        // SAFETY: fd is the inotify descriptor just created.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // SAFETY: a NUL-terminated path and a valid inotify descriptor.
        if unsafe { libc::inotify_add_watch(fd.as_raw_fd(), c"/dev/fb0".as_ptr(), libc::IN_MODIFY) } >= 0 {
            self.inotify = Some(fd);
        }
    }

    pub fn inotify_fd(&self) -> Option<RawFd> {
        self.inotify.as_ref().map(|f| f.as_raw_fd())
    }

    /// Empties the inotify queue; true when it held an event.
    pub fn drain(&mut self) -> bool {
        let Some(fd) = &self.inotify else { return false };
        let mut b = [0u8; 4096];
        let mut any = false;
        loop {
            // SAFETY: reading into a local buffer of the given size.
            let n = unsafe { libc::read(fd.as_raw_fd(), b.as_mut_ptr().cast(), b.len()) };
            if n <= 0 {
                return any;
            }
            any = true;
        }
    }
}

pub fn led(on: bool) {
    let _ = std::fs::write(format!("{LED}/trigger"), "none");
    let _ = std::fs::write(format!("{LED}/brightness"), if on { "1" } else { "0" });
}

/// Evdev code and modifiers that make the device keyboard produce `k`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub code: u16,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl Chord {
    /// The modifier codes this chord holds.
    pub fn mods(&self) -> impl Iterator<Item = u16> {
        [(self.shift, SHIFT), (self.ctrl, CTRL), (self.alt, ALT)].into_iter().filter(|m| m.0).map(|m| m.1)
    }
}

const SHIFT: u16 = 42;
const CTRL: u16 = 29;
const ALT: u16 = 56;
const TAB: u16 = 15;

pub fn chord(k: Key) -> Option<Chord> {
    let find = |want: Key| {
        (0..2).flat_map(|s| (1u16..256).map(move |c| (c, s == 1))).find(|&(c, shift)| map_key(c, shift) == Some(want))
    };
    let plain = |code, shift| Some(Chord { code, shift, ctrl: false, alt: false });
    match k {
        Key::Tab => plain(TAB, false),
        Key::Lock => None,
        Key::Ctrl(c) => find(Key::Char(c)).map(|(code, shift)| Chord { code, shift, ctrl: true, alt: false }),
        Key::Alt(c) => find(Key::Char(c)).map(|(code, shift)| Chord { code, shift, ctrl: false, alt: true }),
        k => find(k).and_then(|(code, shift)| plain(code, shift)),
    }
}

pub struct Keyboard {
    dev: File,
}

const UI_SET_EVBIT: libc::Ioctl = 0x4004_5564u32 as libc::Ioctl;
const UI_SET_KEYBIT: libc::Ioctl = 0x4004_5565u32 as libc::Ioctl;
const UI_DEV_SETUP: libc::Ioctl = 0x405C_5503u32 as libc::Ioctl;
const UI_DEV_CREATE: libc::Ioctl = 0x5501u32 as libc::Ioctl;

impl Keyboard {
    /// The keyboard kept in systemd's fd store from an earlier run, or a new one.
    pub fn adopt_or_create(stored: Option<OwnedFd>) -> io::Result<(Keyboard, bool)> {
        if let Some(fd) = stored {
            return Ok((Keyboard { dev: File::from(fd) }, false));
        }
        let dev = OpenOptions::new().write(true).custom_flags_cloexec().open("/dev/uinput")?;
        let fd = dev.as_raw_fd();
        let ok = |r: libc::c_int| if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
        // SAFETY: uinput ioctls on a descriptor we own; the setup struct is 92 bytes as the ioctl encodes.
        unsafe {
            ok(libc::ioctl(fd, UI_SET_EVBIT, 1 as libc::c_int))?;
            for code in [SHIFT, CTRL, ALT, TAB].into_iter().chain((1u16..256).filter(|&c| map_key(c, false).is_some() || map_key(c, true).is_some())) {
                ok(libc::ioctl(fd, UI_SET_KEYBIT, code as libc::c_int))?;
            }
            let mut setup = [0u8; 92];
            setup[0..2].copy_from_slice(&3u16.to_ne_bytes());
            setup[2..4].copy_from_slice(&0x1209u16.to_ne_bytes());
            setup[4..6].copy_from_slice(&0x6d6cu16.to_ne_bytes());
            setup[8..8 + REMOTE_KEYBOARD.len()].copy_from_slice(REMOTE_KEYBOARD.as_bytes());
            ok(libc::ioctl(fd, UI_DEV_SETUP, setup.as_ptr()))?;
            ok(libc::ioctl(fd, UI_DEV_CREATE))?;
        }
        Ok((Keyboard { dev }, true))
    }

    pub fn fd(&self) -> RawFd {
        self.dev.as_raw_fd()
    }

    fn emit(&mut self, kind: u16, code: u16, value: i32) -> io::Result<()> {
        let mut ev = [0u8; 24];
        ev[16..18].copy_from_slice(&kind.to_ne_bytes());
        ev[18..20].copy_from_slice(&code.to_ne_bytes());
        ev[20..24].copy_from_slice(&value.to_ne_bytes());
        self.dev.write_all(&ev)
    }

    pub fn set(&mut self, code: u16, down: bool) -> io::Result<()> {
        self.emit(1, code, down as i32)?;
        self.emit(0, 0, 0)
    }

    /// Lets go of every key, in case the last run stopped while one was held.
    pub fn release_all(&mut self) {
        for code in [SHIFT, CTRL, ALT, TAB].into_iter().chain(1u16..256) {
            let _ = self.emit(1, code, 0);
        }
        let _ = self.emit(0, 0, 0);
    }
}

trait CloexecExt {
    fn custom_flags_cloexec(&mut self) -> &mut Self;
}

impl CloexecExt for OpenOptions {
    fn custom_flags_cloexec(&mut self) -> &mut Self {
        use std::os::unix::fs::OpenOptionsExt;
        self.custom_flags(libc::O_CLOEXEC)
    }
}

/// Descriptors systemd passed in (sockets and the fd store), by name.
pub fn listen_fds() -> Vec<(String, OwnedFd)> {
    let mine = std::env::var("LISTEN_PID").ok().and_then(|p| p.parse::<u32>().ok()) == Some(std::process::id());
    let n: i32 = std::env::var("LISTEN_FDS").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
    if !mine || n <= 0 {
        return Vec::new();
    }
    let names: Vec<String> = std::env::var("LISTEN_FDNAMES").unwrap_or_default().split(':').map(String::from).collect();
    (0..n)
        .map(|i| {
            // SAFETY: systemd hands us fds 3..3+n, which nothing else in the process owns.
            let fd = unsafe { OwnedFd::from_raw_fd(3 + i) };
            // SAFETY: setting close-on-exec on a descriptor we own.
            unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
            (names.get(i as usize).cloned().unwrap_or_default(), fd)
        })
        .collect()
}

/// Puts `fd` into systemd's fd store under `name`, so it outlives this process.
pub fn fd_store(fd: RawFd, name: &str) -> io::Result<()> {
    let path = std::env::var("NOTIFY_SOCKET").map_err(|_| io::Error::other("no NOTIFY_SOCKET"))?;
    let msg = format!("FDSTORE=1\nFDNAME={name}");
    // SAFETY: a new datagram socket owned from here on.
    let sock = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if sock < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: sock is the socket just created.
    let sock = unsafe { OwnedFd::from_raw_fd(sock) };
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let p = path.as_bytes();
    if p.len() >= addr.sun_path.len() {
        return Err(io::Error::other("NOTIFY_SOCKET too long"));
    }
    for (d, s) in addr.sun_path.iter_mut().zip(p) {
        *d = *s as libc::c_char;
    }
    if p.first() == Some(&b'@') {
        addr.sun_path[0] = 0;
    }
    let addr_len = (std::mem::size_of::<libc::sa_family_t>() + p.len()) as libc::socklen_t;
    let mut iov = libc::iovec { iov_base: msg.as_ptr() as *mut _, iov_len: msg.len() };
    // SAFETY: CMSG_SPACE is a pure size computation.
    let space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) } as usize;
    let mut cbuf = vec![0u8; space];
    let mut hdr: libc::msghdr = unsafe { std::mem::zeroed() };
    hdr.msg_name = (&raw mut addr).cast();
    hdr.msg_namelen = addr_len;
    hdr.msg_iov = &mut iov;
    hdr.msg_iovlen = 1;
    hdr.msg_control = cbuf.as_mut_ptr().cast();
    hdr.msg_controllen = space as _;
    // SAFETY: the control buffer is CMSG_SPACE(one fd) bytes, so the first header and its data fit.
    unsafe {
        let c = libc::CMSG_FIRSTHDR(&hdr);
        (*c).cmsg_level = libc::SOL_SOCKET;
        (*c).cmsg_type = libc::SCM_RIGHTS;
        (*c).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(c).cast::<RawFd>(), fd);
        if libc::sendmsg(sock.as_raw_fd(), &hdr, 0) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_the_device_makes_has_a_chord_that_makes_it_again() {
        for shift in [false, true] {
            for code in 1u16..256 {
                let Some(k) = map_key(code, shift) else { continue };
                let c = chord(k).unwrap_or_else(|| panic!("{k:?}"));
                assert_eq!(map_key(c.code, c.shift), Some(k), "{k:?} from {code}/{shift}");
            }
        }
        assert_eq!(chord(Key::Tab).unwrap().code, TAB);
        let c = chord(Key::Ctrl('c')).unwrap();
        assert!(c.ctrl && !c.alt && map_key(c.code, c.shift) == Some(Key::Char('c')));
        assert_eq!(chord(Key::Lock), None);
    }
}
