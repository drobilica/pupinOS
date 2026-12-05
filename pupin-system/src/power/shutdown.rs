//! A power off or reboot in progress: `systemctl` asked to do it, then the wait for the
//! system to actually go down.

use pupin_engine::api::power::Shutdown;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const ANSWER_WAIT: Duration = Duration::from_secs(10);
const POWER_OFF_WAIT: Duration = Duration::from_secs(30);
/// A reboot may first stage a new kernel for a trial boot.
const REBOOT_WAIT: Duration = Duration::from_secs(120);
const REBOOT_UNIT: &str = "pupinos-reboot.service";

/// Power off goes through logind, reboot through [`REBOOT_UNIT`] (kernel-trial).
pub fn systemctl(kind: Shutdown) -> Option<Command> {
    let mut c = Command::new("systemctl");
    c.args(["--no-ask-password", "--no-block"]);
    match kind {
        Shutdown::PowerOff => c.arg("poweroff"),
        Shutdown::Reboot => c.args(["start", REBOOT_UNIT]),
        Shutdown::None => return None,
    };
    Some(c)
}

/// Why a reboot that systemctl accepted did not happen, as systemd recorded it.
fn reboot_unit_result() -> Option<String> {
    let out = Command::new("systemctl").args(["show", "--property=Result", "--value", REBOOT_UNIT]).output().ok()?;
    let result = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!result.is_empty() && result != "success").then(|| format!("{REBOOT_UNIT}: {result}"))
}

struct Running {
    child: Child,
    exited: OwnedFd,
}

pub struct ShutdownJob {
    pub kind: Shutdown,
    running: Option<Running>,
    give_up_at: Instant,
}

impl ShutdownJob {
    pub fn start(kind: Shutdown, mut command: Command, now: Instant) -> io::Result<ShutdownJob> {
        let mut child = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
        // SAFETY: pidfd_open on our own child, which is not reaped before the fd is closed.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0) };
        if fd < 0 {
            let e = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        // SAFETY: pidfd_open returned a new descriptor that nothing else owns.
        let exited = unsafe { OwnedFd::from_raw_fd(fd as RawFd) };
        Ok(ShutdownJob { kind, running: Some(Running { child, exited }), give_up_at: now + ANSWER_WAIT })
    }

    /// Readable once `systemctl` exits.
    pub fn fd(&self) -> Option<RawFd> {
        self.running.as_ref().map(|r| r.exited.as_raw_fd())
    }

    pub fn deadline(&self) -> Instant {
        self.give_up_at
    }

    /// Ok while it may still happen; Err with the reason once it will not.
    pub fn progress(&mut self, now: Instant) -> Result<(), String> {
        let Some(r) = self.running.as_mut() else {
            if now < self.give_up_at {
                return Ok(());
            }
            let reason = (self.kind == Shutdown::Reboot).then(reboot_unit_result).flatten();
            return Err(reason.unwrap_or_else(|| "the system did not go down".into()));
        };
        match r.child.try_wait() {
            Ok(Some(status)) if status.success() => {
                self.running = None;
                self.give_up_at = now + if self.kind == Shutdown::Reboot { REBOOT_WAIT } else { POWER_OFF_WAIT };
                Ok(())
            }
            Ok(Some(status)) => Err(failure(&mut r.child, &status.to_string())),
            Ok(None) if now < self.give_up_at => Ok(()),
            Ok(None) => {
                let _ = r.child.kill();
                let _ = r.child.wait();
                Err("systemctl did not answer".into())
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

fn failure(child: &mut Child, status: &str) -> String {
    let mut said = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = io::Read::read_to_string(&mut err, &mut said);
    }
    match said.lines().find(|l| !l.trim().is_empty()) {
        Some(line) => line.trim().to_string(),
        None => format!("systemctl {status}"),
    }
}
