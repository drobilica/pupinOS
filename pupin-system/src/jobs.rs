//! One worker thread for an engine's slow work (a Wi-Fi connect takes up to 40 s), so the
//! host's loop never waits on it. Results wake the loop through an eventfd.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::mpsc;

pub struct Jobs<T, R> {
    tasks: mpsc::Sender<T>,
    results: mpsc::Receiver<R>,
    wake: OwnedFd,
    queued: usize,
}

impl<T: Send + 'static, R: Send + 'static> Jobs<T, R> {
    /// Runs `work` on each task in turn, in order.
    pub fn start(mut work: impl FnMut(T) -> R + Send + 'static) -> io::Result<Jobs<T, R>> {
        // SAFETY: a new eventfd, owned by the OwnedFd below.
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd was just created and nothing else owns it.
        let wake = unsafe { OwnedFd::from_raw_fd(fd) };
        let ring = wake.try_clone()?;
        let (tasks, todo) = mpsc::channel::<T>();
        let (done, results) = mpsc::channel::<R>();
        std::thread::spawn(move || {
            for task in todo {
                if done.send(work(task)).is_err() {
                    return;
                }
                let one = 1u64.to_ne_bytes();
                // SAFETY: an 8-byte write to our eventfd.
                unsafe { libc::write(ring.as_raw_fd(), one.as_ptr().cast(), 8) };
            }
        });
        Ok(Jobs { tasks, results, wake, queued: 0 })
    }

    pub fn push(&mut self, task: T) {
        if self.tasks.send(task).is_ok() {
            self.queued += 1;
        }
    }

    /// Tasks pushed and not finished yet.
    pub fn queued(&self) -> usize {
        self.queued
    }

    /// The results that came in since the last call.
    pub fn finished(&mut self) -> Vec<R> {
        let mut buf = [0u8; 8];
        // SAFETY: an 8-byte read from our non-blocking eventfd.
        unsafe { libc::read(self.wake.as_raw_fd(), buf.as_mut_ptr().cast(), 8) };
        let done: Vec<R> = self.results.try_iter().collect();
        self.queued -= done.len();
        done
    }
}

impl<T, R> AsRawFd for Jobs<T, R> {
    fn as_raw_fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }
}
