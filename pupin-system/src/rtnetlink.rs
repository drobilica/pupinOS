//! Network link and address changes from the kernel, so Wi-Fi state is read only when
//! something happened.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

pub struct Rtnetlink(OwnedFd);

impl Rtnetlink {
    pub fn open() -> io::Result<Rtnetlink> {
        // SAFETY: a new netlink socket, owned by the OwnedFd below.
        let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, libc::NETLINK_ROUTE) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is the socket just created.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // SAFETY: an all-zero sockaddr_nl is valid; its family and groups are set below.
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as u16;
        addr.nl_groups = (libc::RTMGRP_LINK | libc::RTMGRP_IPV4_IFADDR) as u32;
        // SAFETY: binding our socket to a sockaddr_nl of the size we pass.
        if unsafe { libc::bind(fd.as_raw_fd(), (&raw const addr).cast(), size_of::<libc::sockaddr_nl>() as u32) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Rtnetlink(fd))
    }

    /// Reads every waiting message; true when there was any, or some were lost to an overrun.
    pub fn changed(&self) -> bool {
        let mut seen = false;
        let mut buf = [0u8; 8192];
        loop {
            // SAFETY: reading one message into our buffer.
            let n = unsafe { libc::recv(self.0.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
            if n > 0 {
                seen = true;
                continue;
            }
            let e = io::Error::last_os_error();
            match e.kind() {
                _ if n == 0 => return seen,
                io::ErrorKind::Interrupted => {}
                io::ErrorKind::WouldBlock => return seen,
                _ => return true,
            }
        }
    }
}

impl AsRawFd for Rtnetlink {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}
