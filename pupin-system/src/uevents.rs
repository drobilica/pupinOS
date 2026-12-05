//! Kernel uevents, for engines that wake when a device changes.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

pub struct Uevents(OwnedFd);

impl Uevents {
    pub fn open() -> io::Result<Uevents> {
        // SAFETY: a new netlink socket, owned by the OwnedFd below.
        let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, libc::NETLINK_KOBJECT_UEVENT) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is the socket just created.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // SAFETY: an all-zero sockaddr_nl is valid; its family and group are set below.
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as u16;
        addr.nl_groups = 1;
        // SAFETY: binding our socket to a sockaddr_nl of the size we pass.
        if unsafe { libc::bind(fd.as_raw_fd(), (&raw const addr).cast(), size_of::<libc::sockaddr_nl>() as u32) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Uevents(fd))
    }

    /// Reads every waiting uevent; true when one was about `subsystem`, or when some were
    /// lost to an overrun and might have been.
    pub fn any_about(&self, subsystem: &str) -> bool {
        let wanted = format!("SUBSYSTEM={subsystem}");
        let mut seen = false;
        let mut buf = [0u8; 4096];
        loop {
            // SAFETY: reading one datagram into our buffer.
            let n = unsafe { libc::recv(self.0.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return seen || e.kind() != std::io::ErrorKind::WouldBlock;
            }
            if n == 0 {
                return seen;
            }
            seen |= buf[..n as usize].split(|&b| b == 0).any(|f| f == wanted.as_bytes());
        }
    }
}

impl AsRawFd for Uevents {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}
