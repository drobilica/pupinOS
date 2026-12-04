mod imager;
mod plan;

use plan::{Action, Context};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const IMAGER_FILES: [&str; 3] = ["user-data", "network-config", "meta-data"];

struct Opts {
    boot: PathBuf,
    root: PathBuf,
    dry_run: bool,
    default_user: String,
}

fn usage() -> ! {
    eprintln!("usage: pupinos-setup imager [--boot DIR] [--root DIR] [--user NAME] [--dry-run]");
    std::process::exit(2)
}

fn parse_args() -> Opts {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("imager") {
        usage();
    }
    let mut o = Opts {
        boot: "/boot/firmware".into(),
        root: "/".into(),
        dry_run: false,
        default_user: "pupin".into(),
    };
    while let Some(a) = args.next() {
        match a.as_str() {
            "--boot" => o.boot = args.next().unwrap_or_else(|| usage()).into(),
            "--root" => o.root = args.next().unwrap_or_else(|| usage()).into(),
            "--user" => o.default_user = args.next().unwrap_or_else(|| usage()),
            "--dry-run" => o.dry_run = true,
            _ => usage(),
        }
    }
    o
}

fn under(root: &Path, p: &str) -> PathBuf {
    root.join(p.trim_start_matches('/'))
}

fn uuid() -> String {
    fs::read_to_string("/proc/sys/kernel/random/uuid")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "00000000-0000-4000-8000-000000000000".into())
}

fn apply(action: &Action, root: &Path) -> Result<(), String> {
    match action {
        Action::Write { path, content, mode } => {
            let p = under(root, path);
            if let Some(dir) = p.parent() {
                fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            let tmp = p.with_extension("pupinos-tmp");
            let _ = fs::remove_file(&tmp);
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)
                .and_then(|mut f| f.write_all(content.as_bytes()))
                .map_err(|e| format!("{}: {e}", tmp.display()))?;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(*mode)).map_err(|e| format!("{}: {e}", tmp.display()))?;
            fs::rename(&tmp, &p).map_err(|e| format!("{}: {e}", p.display()))
        }
        Action::Symlink { target, path } => {
            let p = under(root, path);
            let _ = fs::remove_file(&p);
            symlink(target, &p).map_err(|e| format!("{}: {e}", p.display()))
        }
        Action::Run(args) | Action::Critical(args) => {
            let st = Command::new(&args[0]).args(&args[1..]).status().map_err(|e| format!("{}: {e}", args[0]))?;
            if st.success() { Ok(()) } else { Err(format!("{} exited with {st}", args.join(" "))) }
        }
        Action::RunInput(args, input) => {
            let mut child = Command::new(&args[0])
                .args(&args[1..])
                .stdin(Stdio::piped())
                .spawn()
                .map_err(|e| format!("{}: {e}", args[0]))?;
            child.stdin.take().unwrap().write_all(input.as_bytes()).map_err(|e| e.to_string())?;
            let st = child.wait().map_err(|e| e.to_string())?;
            if st.success() { Ok(()) } else { Err(format!("{} exited with {st}", args[0])) }
        }
    }
}

fn describe(action: &Action) -> String {
    match action {
        Action::Write { path, mode, .. } => format!("write {path} ({mode:o})"),
        Action::Symlink { target, path } => format!("link {path} -> {target}"),
        Action::Run(args) | Action::Critical(args) => format!("run {}", args.join(" ")),
        Action::RunInput(args, _) => format!("run {} <secret>", args.join(" ")),
    }
}

fn sync() {
    let _ = Command::new("sync").status();
}

fn remove_imager_files(boot: &Path) -> usize {
    let mut failed = 0;
    for f in IMAGER_FILES {
        match fs::remove_file(boot.join(f)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                eprintln!("failed to remove {f}: {e}");
                failed += 1;
            }
        }
    }
    sync();
    failed
}

fn has_entry(file: &str, name: &str) -> bool {
    fs::read_to_string(file)
        .map(|s| s.lines().any(|l| l.split(':').next() == Some(name)))
        .unwrap_or(false)
}

fn main() {
    let o = parse_args();
    let user_data = match fs::read_to_string(o.boot.join("user-data")) {
        Ok(s) => s,
        Err(_) => {
            println!("no Imager settings in {}", o.boot.display());
            if !o.dry_run {
                remove_imager_files(&o.boot);
            }
            return;
        }
    };
    let network = fs::read_to_string(o.boot.join("network-config")).ok();
    let settings = match imager::parse(&user_data, network.as_deref()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Imager settings unreadable, nothing applied: {e}");
            if !o.dry_run {
                remove_imager_files(&o.boot);
            }
            std::process::exit(1);
        }
    };

    let hosts = fs::read_to_string(under(&o.root, "/etc/hosts")).unwrap_or_default();
    let root = o.root.clone();
    let zone = |tz: &str| under(&root, &format!("/usr/share/zoneinfo/{tz}")).is_file();
    let supported = fs::read_to_string(under(&o.root, "/usr/share/i18n/SUPPORTED")).unwrap_or_default();
    let locale = |l: &str| supported.lines().any(|line| line.split_whitespace().next() == Some(l));
    let passwd = under(&o.root, "/etc/passwd").display().to_string();
    let group = under(&o.root, "/etc/group").display().to_string();
    let user_exists = |n: &str| has_entry(&passwd, n);
    let group_exists = |n: &str| has_entry(&group, n);
    let mut make_uuid = uuid;
    let mut ctx = Context {
        default_user: &o.default_user,
        hosts: &hosts,
        zoneinfo_exists: &zone,
        user_exists: &user_exists,
        group_exists: &group_exists,
        locale_supported: &locale,
        uuid: &mut make_uuid,
    };
    let (actions, skipped) = plan::build(&settings, &mut ctx);
    for s in &skipped {
        eprintln!("skipped invalid {s}");
    }

    let mut failed = 0;
    for action in &actions {
        println!("{}", describe(action));
        if o.dry_run {
            continue;
        }
        if let Err(e) = apply(action, &o.root) {
            eprintln!("failed: {e}");
            failed += 1;
            if matches!(action, Action::Critical(_)) {
                eprintln!("stopping: later steps depend on this one");
                break;
            }
        }
    }
    if o.dry_run {
        return;
    }
    sync();
    failed += remove_imager_files(&o.boot);
    if failed > 0 {
        eprintln!("{failed} step(s) failed");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests;
