//! The battery as sysfs shows it: the first power supply with a capacity (the bq27220 on the
//! CardputerZero).

use pupin_engine::api::power::Battery;
use std::path::{Path, PathBuf};
use std::str::FromStr;

pub const SUPPLIES: &str = "/sys/class/power_supply";

fn read<T: FromStr>(path: PathBuf) -> Option<T> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

pub fn battery(supplies: &Path) -> Option<Battery> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(supplies).into_iter().flatten().flatten().map(|e| e.path()).collect();
    dirs.sort();
    let supply_online = dirs.iter().any(|d| read::<u32>(d.join("online")) == Some(1));
    dirs.iter().find_map(|d| {
        let pct: u32 = read(d.join("capacity"))?;
        Some(Battery {
            pct: pct.min(100),
            status: read(d.join("status")).unwrap_or_default(),
            voltage_mv: read::<u32>(d.join("voltage_now")).map(|uv| uv / 1000),
            current_ma: read::<i32>(d.join("current_now")).map(|ua| ua / 1000),
            temp_c10: read(d.join("temp")),
            cycles: read(d.join("cycle_count")),
            supply_online,
        })
    })
}
