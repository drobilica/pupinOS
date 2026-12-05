//! One worker thread for an engine's slow work (a Wi-Fi connect takes up to 40 s), so the
//! host's loop never waits on it.

use pupin_engine::Wake;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::mpsc;

pub struct Jobs<T, R> {
    tasks: mpsc::Sender<T>,
    results: mpsc::Receiver<R>,
    wake: Wake,
    queued: usize,
}

impl<T: Send + 'static, R: Send + 'static> Jobs<T, R> {
    /// Runs `work` on each task in turn, in order.
    pub fn start(mut work: impl FnMut(T) -> R + Send + 'static) -> io::Result<Jobs<T, R>> {
        let wake = Wake::new()?;
        let ring = wake.ringer()?;
        let (tasks, todo) = mpsc::channel::<T>();
        let (done, results) = mpsc::channel::<R>();
        std::thread::spawn(move || {
            for task in todo {
                if done.send(work(task)).is_err() {
                    return;
                }
                ring.ring();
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
        self.wake.drain();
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
