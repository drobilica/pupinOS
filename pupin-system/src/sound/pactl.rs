//! `pactl subscribe` as a bell: its lines say something changed in PipeWire, so the engine reads
//! only then. It sleeps on its socket while nothing happens.

use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::process::{Child, ChildStdout, Command, Stdio};

pub trait Bell {
    fn fd(&self) -> RawFd;
    /// True when a change to the output came in; `None` once the bell has stopped.
    fn rung(&mut self) -> Option<bool>;
}

pub struct Pactl {
    child: Child,
    out: ChildStdout,
    partial: String,
}

impl Pactl {
    pub fn open() -> io::Result<Pactl> {
        let mut child = Command::new(std::env::var_os("PUPIN_PACTL").unwrap_or_else(|| "pactl".into())).arg("subscribe").env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let out = child.stdout.take().ok_or_else(|| io::Error::other("no pactl output"))?;
        // SAFETY: reading and setting the flags of the pipe we own.
        let ok = unsafe {
            let flags = libc::fcntl(out.as_raw_fd(), libc::F_GETFL);
            flags >= 0 && libc::fcntl(out.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) == 0
        };
        if !ok {
            return Err(io::Error::last_os_error());
        }
        Ok(Pactl { child, out, partial: String::new() })
    }
}

/// A sink changed (volume, mute), the server changed (a new default output) or a card did.
fn about_output(line: &str) -> bool {
    ["on sink #", "on server #", "on card #"].iter().any(|s| line.contains(s))
}

impl Bell for Pactl {
    fn fd(&self) -> RawFd {
        self.out.as_raw_fd()
    }

    fn rung(&mut self) -> Option<bool> {
        let mut buf = [0u8; 4096];
        let mut changed = false;
        loop {
            match self.out.read(&mut buf) {
                Ok(0) => return None,
                Ok(n) => {
                    self.partial.push_str(&String::from_utf8_lossy(&buf[..n]));
                    while let Some(end) = self.partial.find('\n') {
                        changed |= about_output(&self.partial[..end]);
                        self.partial.drain(..=end);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Some(changed),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
    }
}

impl Drop for Pactl {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_output_changes_ring() {
        assert!(about_output("Event 'change' on sink #61") && about_output("Event 'change' on server #-1") && about_output("Event 'change' on card #44"));
        assert!(!about_output("Event 'new' on client #130") && !about_output("Event 'change' on sink-input #12"));
    }
}
