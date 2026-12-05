//! A system tool (nmcli), each call with a time limit. Only worker threads call it.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Tool(OsString);

impl Tool {
    /// `$<env>` when set, else `name` as found in PATH.
    pub fn find(env: &str, name: &str) -> Tool {
        Tool(std::env::var_os(env).filter(|p| !p.is_empty()).unwrap_or_else(|| name.into()))
    }

    #[cfg(test)]
    pub fn at(path: impl Into<OsString>) -> Tool {
        Tool(path.into())
    }

    pub fn run(&self, args: &[&str], wait: Duration) -> io::Result<String> {
        self.exec(args, wait, None)
    }

    /// Runs the tool with `input` on its stdin, which then ends; for secrets, never argv.
    pub fn feed(&self, args: &[&str], wait: Duration, input: &[u8]) -> io::Result<String> {
        self.exec(args, wait, Some(input))
    }

    /// A failure carries the tool's first error line.
    fn exec(&self, args: &[&str], wait: Duration, input: Option<&[u8]>) -> io::Result<String> {
        let mut c = Command::new(&self.0);
        c.args(args).env("LC_ALL", "C").stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
        c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
        let mut child = c.spawn()?;
        let pid = child.id() as i32;
        let (stop, stopped) = mpsc::channel::<()>();
        let late = Arc::new(AtomicBool::new(false));
        let flag = late.clone();
        let deadline = Instant::now() + wait;
        let timer = std::thread::spawn(move || {
            if stopped.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout) {
                flag.store(true, Ordering::SeqCst);
                // SAFETY: killing the process group we started; it is reaped only after this thread ends.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
        });
        let mut err = child.stderr.take();
        let errs = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(e) = err.as_mut() {
                let _ = e.read_to_string(&mut s);
            }
            s
        });
        if let (Some(text), Some(mut s)) = (input, child.stdin.take()) {
            let _ = s.write_all(text);
        }
        let mut out = String::new();
        if let Some(mut o) = child.stdout.take() {
            let _ = o.read_to_string(&mut out);
        }
        drop(stop);
        let _ = timer.join();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Ok(s),
                Ok(None) if Instant::now() >= deadline => {
                    late.store(true, Ordering::SeqCst);
                    // SAFETY: the group's leader is not reaped yet.
                    unsafe { libc::kill(-pid, libc::SIGKILL) };
                    break child.wait();
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => break Err(e),
            }
        };
        let err = errs.join().unwrap_or_default();
        if late.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "no answer"));
        }
        let status = status?;
        if !status.success() {
            let first = |s: &str| s.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string);
            return Err(io::Error::other(first(&err).or_else(|| first(&out)).unwrap_or_else(|| status.to_string())));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_errors_input_and_timeouts() {
        let sh = Tool(OsString::from("sh"));
        let e = sh.run(&["-c", "echo out; echo 'Error: denied' >&2; exit 4"], Duration::from_secs(5)).unwrap_err();
        assert_eq!(e.to_string(), "Error: denied");
        assert_eq!(sh.feed(&["-c", "read a; echo \"got $a\""], Duration::from_secs(5), b"secret\n").unwrap(), "got secret\n");
        let t0 = Instant::now();
        let e = sh.run(&["-c", "sleep 5 & sleep 5"], Duration::from_millis(200)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(t0.elapsed() < Duration::from_secs(3), "the whole group is killed");
    }
}
