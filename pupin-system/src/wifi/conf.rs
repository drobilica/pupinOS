//! What the Wi-Fi engine keeps on disk: the idle-off time, and a marker while the radio is off
//! because of it (NetworkManager keeps the radio off across restarts, so memory is not enough).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const DEFAULT_IDLE_OFF: u32 = 1800;

pub struct Conf {
    dir: PathBuf,
}

impl Conf {
    pub fn at(dir: &Path) -> Conf {
        Conf { dir: dir.to_path_buf() }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("wifi.conf")
    }

    fn marker(&self) -> PathBuf {
        self.dir.join("wifi.idled")
    }

    /// Seconds after the screen goes off until the radio turns off; 0 is never.
    pub fn idle_off(&self) -> u32 {
        let text = fs::read_to_string(self.file()).unwrap_or_default();
        text.lines().find_map(|l| l.strip_prefix("idle_off:")).and_then(|v| v.trim().parse().ok()).unwrap_or(DEFAULT_IDLE_OFF)
    }

    /// Replaces the file whole, so a reader never sees half of it.
    pub fn set_idle_off(&self, seconds: u32) -> io::Result<()> {
        let tmp = self.file().with_extension("tmp");
        let mut f = fs::File::create(&tmp)?;
        writeln!(f, "idle_off: {seconds}")?;
        f.sync_all()?;
        fs::rename(&tmp, self.file())
    }

    pub fn idled(&self) -> bool {
        self.marker().exists()
    }

    pub fn set_idled(&self, idled: bool) {
        let r = if idled { fs::write(self.marker(), "") } else { fs::remove_file(self.marker()).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) };
        if let Err(e) = r {
            eprintln!("pupin-system: wifi: {}: {e}", self.marker().display());
        }
    }
}
