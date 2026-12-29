//! kept: if you ain't keep it, you ain't need it.
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{IsTerminal, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
type Names = BTreeSet<String>;
type Versions = BTreeMap<String, String>;
type Section = BTreeMap<String, String>;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Diary {
    keep: Section,
    aur: Section,
    #[serde(rename = "try")]
    trial: Section,
    unsorted: Section,
    services: Section,
}

impl Diary {
    fn sections(&self) -> [(&'static str, &Section); 5] {
        [("keep", &self.keep), ("aur", &self.aur), ("try", &self.trial), ("unsorted", &self.unsorted), ("services", &self.services)]
    }

    fn written(&self) -> Names {
        [&self.keep, &self.aur, &self.trial, &self.unsorted]
            .iter()
            .flat_map(|s| s.keys().cloned())
            .collect()
    }

    fn forget(&mut self, name: &str) -> String {
        let old: Vec<String> = [&mut self.keep, &mut self.aur, &mut self.trial, &mut self.unsorted]
            .into_iter()
            .filter_map(|s| s.remove(name))
            .collect();
        old.into_iter().next().unwrap_or_default()
    }
}

#[derive(Serialize, Deserialize)]
struct Lock {
    date: String,
    packages: Versions,
    #[serde(default)]
    deps: Names,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<Versions>,
}

struct Paths {
    diary: PathBuf,
    lock: PathBuf,
    pending: PathBuf,
}

fn is_root() -> bool {
    // SAFETY: geteuid takes no arguments and cannot fail
    unsafe { libc::geteuid() == 0 }
}

/// A command that runs as root, through sudo if we ain't root already.
fn elevated(program: &str) -> Command {
    if is_root() {
        return Command::new(program);
    }
    let mut c = Command::new("sudo");
    c.arg(program);
    c
}

/// paru or yay, whichever is installed.
fn helper() -> Option<&'static str> {
    if is_root() {
        return None; // AUR builds refuse root
    }
    let path = env::var_os("PATH")?;
    ["paru", "yay"].into_iter().find(|h| env::split_paths(&path).any(|d| d.join(h).is_file()))
}

fn run_helper<S: AsRef<str>>(helper: &str, flags: &[&str], targets: &[S]) -> Result {
    let status = Command::new(helper)
        .args(flags)
        .args(targets.iter().map(|t| t.as_ref()))
        .env("KEPT_RUNNING", "1")
        .status()?;
    if !status.success() {
        return Err(format!("{helper} didn't finish").into());
    }
    Ok(())
}

/// Try a normal write first, fall back to sudo for root-owned files.
fn write_state(path: &Path, text: &str) -> Result {
    match write_atomic(path, text) {
        Err(e) if denied(e.as_ref()) && !is_root() => {
            let script = r#"umask 022; mkdir -p "$(dirname "$1")" && cat > "$1.tmp" && chmod 644 "$1.tmp" && sync "$1.tmp" && mv "$1.tmp" "$1""#;
            let mut child = elevated("sh")
                .args(["-c", script, "sh"])
                .arg(path)
                .stdin(std::process::Stdio::piped())
                .spawn()?;
            child.stdin.take().ok_or("no stdin")?.write_all(text.as_bytes())?;
            if !child.wait()?.success() {
                return Err(format!("couldn't write {}", path.display()).into());
            }
            Ok(())
        }
        other => other,
    }
}

fn denied(e: &(dyn std::error::Error + 'static)) -> bool {
    e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
}

fn remove_state(path: &Path) -> Result {
    match fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && !is_root() => {
            if !elevated("rm").arg("--").arg(path).status()?.success() {
                return Err(format!("couldn't remove {}", path.display()).into());
            }
            Ok(())
        }
        other => Ok(other?),
    }
}

/// Write to a temp file, sync, then rename, so a crash can't leave half a file.
fn write_atomic(path: &Path, text: &str) -> Result {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)?;
        }
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut file = fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.set_permissions(fs::Permissions::from_mode(0o644))?;
    file.sync_all()?;
    fs::rename(tmp, path)?;
    Ok(())
}

fn output(program: &str, args: &[&str]) -> Result<std::process::Output> {
    Ok(Command::new(program).args(args).output()?)
}

fn query(flags: &str) -> Result<Names> {
    let out = output("pacman", &[flags])?;
    let err = String::from_utf8_lossy(&out.stderr);
    // pacman -Q exits 1 with no output when nothing matches
    if !out.status.success() && !err.trim().is_empty() {
        return Err(err.trim().into());
    }
    Ok(String::from_utf8(out.stdout)?.split_whitespace().map(String::from).collect())
}

fn pacman<S: AsRef<str>>(flags: &[&str], targets: &[S]) -> Result {
    // KEPT_RUNNING tells our own hook to stay quiet
    let status = elevated("env")
        .args(["KEPT_RUNNING=1", "pacman"])
        .args(flags)
        .args(targets.iter().map(|t| t.as_ref()))
        .status()?;
    if !status.success() {
        return Err("pacman didn't finish, diary unchanged".into());
    }
    Ok(())
}

fn versions() -> Result<Versions> {
    let out = output("pacman", &["-Q"])?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { "can't list packages".into() } else { err.into() });
    }
    Ok(String::from_utf8(out.stdout)?
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(n, v)| (n.into(), v.into()))
        .collect())
}

impl Paths {
    fn new() -> Self {
        let diary = PathBuf::from(env::var_os("KEPT_DIARY").unwrap_or("/etc/kept/system.toml".into()));
        let lock = diary.with_file_name("kept.lock"); // state from before the last update
        let pending = lock.with_extension("pending");
        Paths { diary, lock, pending }
    }

    fn load(&self) -> Result<Diary> {
        if !self.diary.exists() {
            return Err("no diary yet, run: kept init".into());
        }
        toml::from_str(&fs::read_to_string(&self.diary)?).map_err(|e| format!("diary is broken: {e}").into())
    }

    fn save(&self, d: &Diary) -> Result {
        let changes = if self.diary.exists() {
            // a broken old file just means nothing to compare against
            self.load().map(|old| changes(&old, d)).unwrap_or_default()
        } else {
            vec![format!("diary started with {} entries", d.sections().iter().map(|(_, s)| s.len()).sum::<usize>())]
        };
        let mut text = Vec::new();
        for (title, section) in d.sections() {
            text.push(format!("[{title}]"));
            for (name, why) in section {
                text.push(format!("{} = {}", serde_json::to_string(name)?, serde_json::to_string(why)?));
            }
            text.push(String::new());
        }
        write_state(&self.diary, &text.join("\n"))?;
        if changes.is_empty() {
            return Ok(());
        }
        let mut log = fs::read_to_string(self.history()).unwrap_or_default();
        let date = chrono::Local::now().format("%Y-%m-%d %H:%M");
        for line in changes {
            log.push_str(&format!("{date}  {line}\n"));
        }
        write_state(&self.history(), &log)
    }

    fn history(&self) -> PathBuf {
        self.diary.with_file_name("history.log")
    }

    fn read_lock(&self, path: &Path) -> Result<Lock> {
        serde_json::from_str(&fs::read_to_string(path)?)
            .map_err(|e| format!("{} is broken: {e}", path.display()).into())
    }

    /// A leftover pending file means the last update got interrupted.
    fn recover(&self) -> Result {
        if !self.pending.exists() {
            return Ok(());
        }
        let mut lock = self.read_lock(&self.pending)?;
        let now = versions()?;
        if lock.packages == now {
            remove_state(&self.pending)?;
        } else {
            lock.after = Some(now);
            write_state(&self.lock, &serde_json::to_string_pretty(&lock)?)?;
            remove_state(&self.pending)?;
        }
        Ok(())
    }
}

/// What moved in, moved out, or got a new why.
fn changes(old: &Diary, new: &Diary) -> Vec<String> {
    let mut out = vec![];
    for ((title, a), (_, b)) in old.sections().into_iter().zip(new.sections()) {
        out.extend(a.keys().filter(|n| !b.contains_key(*n)).map(|n| format!("- [{title}] {n}")));
        for (name, why) in b {
            match a.get(name) {
                None => out.push(format!("+ [{title}] {name}  {why}")),
                Some(before) if before != why => out.push(format!("~ [{title}] {name}  {why}")),
                _ => {}
            }
        }
    }
    out
}

/// "sshd" means "sshd.service"
fn unit(name: &str) -> String {
    let typed = [".service", ".socket", ".timer", ".path", ".mount", ".target"].iter().any(|t| name.ends_with(t));
    if typed { name.into() } else { format!("{name}.service") }
}

fn enabled_units() -> Result<Names> {
    let out = output("systemctl", &["list-unit-files", "--state=enabled", "--no-legend", "--plain"])?;
    if !out.status.success() {
        return Err("can't list enabled services".into());
    }
    Ok(String::from_utf8(out.stdout)?.lines().filter_map(|l| l.split_whitespace().next()).map(String::from).collect())
}

fn is_enabled(name: &str) -> Result<bool> {
    Ok(output("systemctl", &["is-enabled", "--quiet", "--", name])?.status.success())
}

fn systemctl(verb: &str, units: &[String]) -> Result {
    if !elevated("systemctl").args([verb, "--"]).args(units).status()?.success() {
        return Err(format!("systemctl {verb} didn't finish, diary unchanged").into());
    }
    Ok(())
}

fn enable(p: &Paths, units: Vec<String>, why: String) -> Result {
    p.load()?;
    let units: Vec<String> = units.iter().map(|u| unit(u)).collect();
    systemctl("enable", &units)?;
    let mut d = p.load()?;
    for u in units {
        let old = d.services.remove(&u).unwrap_or_default();
        d.services.insert(u, if why.is_empty() { old } else { why.clone() });
    }
    p.save(&d)
}

fn disable(p: &Paths, units: Vec<String>) -> Result {
    p.load()?;
    let units: Vec<String> = units.iter().map(|u| unit(u)).collect();
    systemctl("disable", &units)?;
    let mut d = p.load()?;
    for u in &units {
        d.services.remove(u);
    }
    p.save(&d)
}

fn confirm(question: &str) -> Result<bool> {
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().eq_ignore_ascii_case("y"))
}

fn run_in(dir: &Path, program: &str, args: &[&str]) -> Result {
    if !Command::new(program).args(args).current_dir(dir).status()?.success() {
        return Err(format!("{program} didn't finish").into());
    }
    Ok(())
}

/// AUR packages need a helper, and the helper lives in the AUR too.
fn bootstrap_helper(p: &Paths, want: &Diary) -> Result {
    let name = ["paru", "paru-bin", "yay", "yay-bin"].into_iter().find(|h| want.aur.contains_key(*h)).unwrap_or("paru");
    let cache = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .ok_or("no HOME, can't pick a build folder")?;
    // same places paru and yay use, so `back` finds the built package
    let root = cache.join(if name.starts_with("yay") { "yay" } else { "paru/clone" });
    let dir = root.join(name);
    println!("AUR packages need a helper and there ain't one.");
    if !confirm(&format!("fetch {name} from the AUR (installs git and base-devel if missing)?"))? {
        return Ok(());
    }
    let installed = query("-Qq")?;
    let tools: Vec<String> = ["git", "base-devel"].iter().filter(|n| !installed.contains(**n)).map(|n| n.to_string()).collect();
    if !tools.is_empty() {
        install(p, Packages { packages: tools, why: "to build AUR stuff".into() }, false)?;
    }
    fs::create_dir_all(&root)?;
    if dir.exists() {
        run_in(&dir, "git", &["pull", "--ff-only"])?;
    } else {
        run_in(&root, "git", &["clone", &format!("https://aur.archlinux.org/{name}.git")])?;
    }
    println!("\n{}", fs::read_to_string(dir.join("PKGBUILD"))?);
    if !confirm("that's the PKGBUILD. build and install it?")? {
        return Ok(());
    }
    run_in(&dir, "makepkg", &["-si"])?;
    record(p, &[name.to_string()], "AUR helper", "aur")
}

/// Make this system match a diary. Adds only, never removes.
fn apply(p: &Paths, file: Option<PathBuf>) -> Result {
    p.load()?;
    let file = file.unwrap_or_else(|| p.diary.clone());
    let want: Diary = toml::from_str(&fs::read_to_string(&file).map_err(|e| format!("can't read {}: {e}", file.display()))?)
        .map_err(|e| format!("{} is broken: {e}", file.display()))?;
    if !is_root() && helper().is_none() {
        let have = query("-Qq")?;
        if want.aur.keys().any(|n| !have.contains(n)) {
            bootstrap_helper(p, &want)?;
        }
    }
    let installed = query("-Qq")?;
    let h = helper();
    let (mut install_these, mut skipped) = (vec![], vec![]);
    for name in want.keep.keys().chain(want.aur.keys()).filter(|n| !installed.contains(*n)) {
        let in_repo = output("pacman", &["-Si", "--", name])?.status.success();
        let in_aur = match h {
            Some(h) if !in_repo => output(h, &["-Si", "--aur", "--", name])?.status.success(),
            _ => false,
        };
        if in_repo || in_aur { install_these.push(name.clone()) } else { skipped.push(name.clone()) }
    }
    let mut enable_these = vec![];
    for u in want.services.keys() {
        if !is_enabled(u)? {
            enable_these.push(u.clone());
        }
    }
    let written = want.written();
    let extra: Vec<String> = query("-Qqe")?.difference(&written).cloned().collect();

    for (title, names) in [
        ("will install", &install_these),
        ("will enable (starts on next boot)", &enable_these),
        ("can't get (AUR needs paru or yay and a non-root user)", &skipped),
        ("extra here, leaving them alone", &extra),
    ] {
        if !names.is_empty() {
            println!("{title}:\n  {}", names.join("\n  "));
        }
    }
    if !want.trial.is_empty() {
        println!("skipping {} package(s) on probation", want.trial.len());
    }
    if !confirm("apply?")? {
        println!("nothing applied");
        return Ok(());
    }

    if !install_these.is_empty() {
        install(p, Packages { packages: install_these, why: String::new() }, false)?;
    }
    // copy the whys over for everything that's really here now
    let installed = query("-Qq")?;
    let present: Vec<String> = want.keep.keys().chain(want.aur.keys()).filter(|n| installed.contains(*n)).cloned().collect();
    if !present.is_empty() {
        pacman(&["-D", "-q", "--asexplicit", "--"], &present)?;
    }
    // one unit at a time, so a missing one doesn't block the rest
    let mut failed = vec![];
    for u in &enable_these {
        if systemctl("enable", std::slice::from_ref(u)).is_err() {
            failed.push(u.clone());
        }
    }
    let foreign = query("-Qqm")?;
    let mut d = p.load()?;
    for name in present {
        let why = want.keep.get(&name).or_else(|| want.aur.get(&name)).cloned().unwrap_or_default();
        let old = d.forget(&name);
        let section = if foreign.contains(&name) { &mut d.aur } else { &mut d.keep };
        section.insert(name, if why.is_empty() { old } else { why });
    }
    for (u, why) in want.services {
        if !failed.contains(&u) {
            d.services.insert(u, why);
        }
    }
    p.save(&d)?;
    if !failed.is_empty() {
        return Err(format!("couldn't enable: {}", failed.join(", ")).into());
    }
    println!("applied");
    Ok(())
}

fn log(p: &Paths) -> Result {
    match fs::read_to_string(p.history()) {
        Ok(text) => print!("{text}"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => println!("no history yet"),
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

#[derive(Parser)]
#[command(name = "kept", about = "kept: if you ain't keep it, you ain't need it.")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// adopt the current system
    Init,
    /// install and keep
    Add(Packages),
    /// install on probation
    Try(Packages),
    /// keep an installed package
    Keep(Packages),
    /// remove
    Drop {
        #[arg(required = true)]
        packages: Vec<String>,
    },
    /// change the reason, nothing else
    Why {
        #[arg(required = true, num_args = 1..)]
        packages: Vec<String>,
        #[arg(required = true)]
        reason: String,
    },
    /// remove everything on probation
    Sweep,
    /// update everything, remember the old state
    Up,
    /// undo the last update
    Back,
    /// show drift, change nothing
    Diff,
    /// install and enable what a diary lists
    Apply { file: Option<PathBuf> },
    /// enable services and write them down
    Enable {
        #[arg(required = true)]
        units: Vec<String>,
        #[arg(long, default_value = "")]
        why: String,
    },
    /// disable services and forget them
    Disable {
        #[arg(required = true)]
        units: Vec<String>,
    },
    /// show how the diary changed over time
    Log,
    #[command(hide = true)]
    Hook,
}

#[derive(clap::Args)]
struct Packages {
    #[arg(required = true)]
    packages: Vec<String>,
    #[arg(long, default_value = "")]
    why: String,
}

fn init(p: &Paths) -> Result {
    if p.diary.exists() {
        return Err(format!("{} already exists, not overwriting your lore", p.diary.display()).into());
    }
    let blank = |names: Names| names.into_iter().map(|n| (n, String::new())).collect();
    let d = Diary {
        keep: blank(query("-Qqen")?),
        aur: blank(query("-Qqem")?), // any non-repo package
        services: blank(enabled_units()?),
        ..Default::default()
    };
    p.save(&d)?;
    println!("adopted {} repo + {} foreign packages, {} services", d.keep.len(), d.aur.len(), d.services.len());
    Ok(())
}

/// Record installed packages. Reloads, so nothing written meanwhile gets lost.
fn record(p: &Paths, names: &[String], why: &str, section: &str) -> Result {
    if names.is_empty() {
        return Ok(());
    }
    let mut d = p.load()?;
    for name in names {
        let old = d.forget(name);
        let why = if why.is_empty() { old } else { why.to_string() };
        let map = match section {
            "try" => &mut d.trial,
            "aur" => &mut d.aur,
            _ => &mut d.keep,
        };
        map.insert(name.clone(), why);
    }
    p.save(&d)
}

fn install(p: &Paths, args: Packages, trial: bool) -> Result {
    p.load()?;
    let (mut repo, mut aur) = (vec![], vec![]);
    for name in &args.packages {
        if output("pacman", &["-Si", "--", name])?.status.success() {
            repo.push(name.clone());
            continue;
        }
        let h = helper().ok_or_else(|| format!("'{name}' ain't a repo package, AUR needs paru or yay, and a non-root user"))?;
        if !output(h, &["-Si", "--aur", "--", name])?.status.success() {
            return Err(format!("'{name}' ain't in the repos or the AUR").into());
        }
        aur.push(name.clone());
    }
    // repo first and recorded right away, in case an AUR build fails
    if !repo.is_empty() {
        pacman(&["-S", "--needed", "--"], &repo)?;
        pacman(&["-D", "-q", "--asexplicit", "--"], &repo)?;
        record(p, &repo, &args.why, if trial { "try" } else { "keep" })?;
    }
    if let (false, Some(h)) = (aur.is_empty(), helper()) {
        run_helper(h, &["-S", "--aur", "--needed", "--"], &aur)?;
        pacman(&["-D", "-q", "--asexplicit", "--"], &aur)?;
        record(p, &aur, &args.why, if trial { "try" } else { "aur" })?;
    }
    Ok(())
}

fn keep(p: &Paths, args: Packages) -> Result {
    let mut d = p.load()?;
    let foreign = query("-Qqm")?;
    let installed = query("-Qq")?;
    if let Some(name) = args.packages.iter().find(|n| !installed.contains(*n)) {
        return Err(format!("'{name}' ain't installed, use: kept add {name}").into());
    }
    pacman(&["-D", "-q", "--asexplicit", "--"], &args.packages)?;
    for name in args.packages {
        let old = d.forget(&name);
        let why = if args.why.is_empty() { old } else { args.why.clone() };
        let section = if foreign.contains(&name) { &mut d.aur } else { &mut d.keep };
        section.insert(name, why);
    }
    p.save(&d)
}

fn why(p: &Paths, packages: Vec<String>, reason: String) -> Result {
    let mut d = p.load()?;
    // nothing is saved unless every name is found
    for name in &packages {
        let slot = if let Some(s) = d.keep.get_mut(name) {
            s
        } else if let Some(s) = d.aur.get_mut(name) {
            s
        } else if let Some(s) = d.trial.get_mut(name) {
            s
        } else {
            return Err(format!("'{name}' ain't sorted yet, use: kept keep {name} --why ...").into());
        };
        slot.clone_from(&reason);
    }
    p.save(&d)
}

/// pacman shows the list and asks first
fn remove_installed(names: &Names) -> Result {
    let present: Vec<String> = query("-Qq")?.intersection(names).cloned().collect();
    if !present.is_empty() {
        pacman(&["-Rs", "--"], &present)?;
    }
    Ok(())
}

fn drop_packages(p: &Paths, packages: Vec<String>) -> Result {
    let mut d = p.load()?;
    remove_installed(&packages.iter().cloned().collect())?;
    for name in &packages {
        d.forget(name);
    }
    p.save(&d)
}

fn sweep(p: &Paths) -> Result {
    let mut d = p.load()?;
    if d.trial.is_empty() {
        println!("nothing on probation. no cap");
        return Ok(());
    }
    remove_installed(&d.trial.keys().cloned().collect())?;
    d.trial.clear();
    p.save(&d)
}

fn pacnews(dir: &Path, found: &mut BTreeMap<PathBuf, (i64, i64)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            pacnews(&path, found);
        } else if path.extension().is_some_and(|e| e == "pacnew") {
            if let Ok(m) = fs::metadata(&path) {
                found.insert(path, (m.mtime(), m.mtime_nsec()));
            }
        }
    }
}

fn up(p: &Paths) -> Result {
    p.load()?; // stop early if the diary is missing or broken
    p.recover()?;
    let before = versions()?;
    let mut old_pacnews = BTreeMap::new();
    pacnews(Path::new("/etc"), &mut old_pacnews);
    let mut lock = Lock {
        date: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        packages: before,
        deps: query("-Qqd")?,
        after: None,
    };
    let (dirs, foreign) = (cache_dirs()?, query("-Qqm")?);
    let lost: Vec<&str> = foreign
        .iter()
        .filter(|n| lock.packages.get(*n).is_some_and(|v| cached(&dirs, n, v).is_none()))
        .map(String::as_str)
        .collect();
    if !lost.is_empty() {
        println!("heads up, no cached build, so `back` can't undo an update to: {}", lost.join(", "));
    }
    let h = helper();
    if h.is_none() && !foreign.is_empty() {
        println!("no AUR helper usable (missing, or running as root), updating repo packages only");
    }
    write_state(&p.pending, &serde_json::to_string_pretty(&lock)?)?;
    // Ctrl-C still stops pacman, but we stay alive to record what changed
    ctrlc::set_handler(|| {})?;
    let result = match h {
        Some(h) => run_helper::<&str>(h, &["-Syu"], &[]),
        None => pacman::<&str>(&["-Syu"], &[]),
    };

    let after = versions()?;
    let before = &lock.packages;
    if after == *before {
        remove_state(&p.pending)?;
    } else {
        let names: Names = before.keys().chain(after.keys()).cloned().collect();
        let changes: Vec<String> = names
            .iter()
            .filter(|n| before.get(*n) != after.get(*n))
            .map(|n| {
                let old = before.get(n).map_or("new", String::as_str);
                let new = after.get(n).map_or("removed", String::as_str);
                format!("  {n}: {old} -> {new}")
            })
            .collect();
        lock.after = Some(after);
        write_state(&p.lock, &serde_json::to_string_pretty(&lock)?)?;
        remove_state(&p.pending)?;
        for line in changes {
            println!("{line}");
        }
        println!("old state saved in {}", p.lock.display());
    }
    let mut new_pacnews = BTreeMap::new();
    pacnews(Path::new("/etc"), &mut new_pacnews);
    for (path, mtime) in new_pacnews {
        if old_pacnews.get(&path) != Some(&mtime) {
            println!("new config to merge: {}", path.display());
        }
    }
    result
}

fn cached(dirs: &[String], name: &str, version: &str) -> Option<String> {
    let prefix = format!("{name}-{version}-");
    dirs.iter().find_map(|dir| {
        let mut hits: Vec<String> = fs::read_dir(dir)
            .ok()?
            .flatten()
            .filter(|e| {
                let f = e.file_name().to_string_lossy().into_owned();
                f.strip_prefix(&prefix).is_some_and(|r| r.contains(".pkg.tar.")) && !f.ends_with(".sig")
            })
            .map(|e| e.path().to_string_lossy().into_owned())
            .collect();
        hits.sort();
        hits.into_iter().next()
    })
}

/// pacman's cache plus the places paru and yay leave built packages.
fn cache_dirs() -> Result<Vec<String>> {
    let out = output("pacman-conf", &["CacheDir"])?;
    let mut dirs: Vec<String> = String::from_utf8(out.stdout)?.split_whitespace().map(String::from).collect();
    if dirs.is_empty() {
        dirs.push("/var/cache/pacman/pkg".into());
    }
    if let Some(dest) = env::var_os("PKGDEST") {
        dirs.push(dest.to_string_lossy().into_owned());
    }
    let cache = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")));
    if let Some(cache) = cache {
        for root in ["paru/clone", "yay"] {
            if let Ok(entries) = fs::read_dir(cache.join(root)) {
                dirs.extend(entries.flatten().map(|e| e.path().to_string_lossy().into_owned()));
            }
        }
    }
    Ok(dirs)
}

fn back(p: &Paths) -> Result {
    p.recover()?;
    if !p.lock.exists() {
        return Err("nothing to go back to".into());
    }
    let lock = p.read_lock(&p.lock)?;
    let Some(after) = &lock.after else {
        return Err("this lock is from the older kept, run up again after an update".into());
    };
    let (before, now) = (&lock.packages, versions()?);

    // only what that update changed, and only if it ain't reverted already
    let todo: Names = before
        .keys()
        .chain(after.keys())
        .filter(|n| before.get(*n) != after.get(*n) && now.get(*n) != before.get(*n))
        .cloned()
        .collect();
    let moved: Vec<&str> = todo
        .iter()
        .filter(|n| now.get(*n).is_some() && now.get(*n) != after.get(*n))
        .map(String::as_str)
        .collect();
    if !moved.is_empty() {
        return Err(format!("changed again since that update, not touching: {}", moved.join(", ")).into());
    }

    let dirs = cache_dirs()?;
    let (mut names, mut files, mut missing) = (vec![], vec![], vec![]);
    for n in &todo {
        if let Some(version) = before.get(n) {
            match cached(&dirs, n, version) {
                Some(f) => {
                    names.push(n.clone());
                    files.push(f);
                }
                None => missing.push(format!("{n} {version}")),
            }
        }
    }
    if !missing.is_empty() {
        return Err(format!("not in cache, nothing changed: {}", missing.join(", ")).into());
    }

    for n in &todo {
        let old = now.get(n).map_or("gone", String::as_str);
        let new = before.get(n).map_or("removed", String::as_str);
        println!("  {n}: {old} -> {new}");
    }
    if !files.is_empty() {
        pacman(&["-U", "--"], &files)?;
        let deps: Vec<&String> = names.iter().filter(|n| !now.contains_key(*n) && lock.deps.contains(*n)).collect();
        if !deps.is_empty() {
            pacman(&["-D", "-q", "--asdeps", "--"], &deps)?;
        }
    }
    let installed = versions()?;
    let leftover: Vec<&String> = todo.iter().filter(|n| !before.contains_key(*n) && installed.contains_key(*n)).collect();
    if !leftover.is_empty() {
        pacman(&["-R", "--"], &leftover)?;
    }
    remove_state(&p.lock)?;
    println!("back to before the last update");
    Ok(())
}

fn diff(p: &Paths) -> Result {
    let d = p.load()?;
    let explicit = query("-Qqe")?;
    let written = d.written();
    let trial: Names = d.trial.keys().filter(|n| explicit.contains(*n)).cloned().collect();
    let unsorted: Names = explicit
        .iter()
        .filter(|n| d.unsorted.contains_key(*n) || !written.contains(*n))
        .cloned()
        .collect();
    let missing: Names = written.difference(&explicit).cloned().collect();
    // diaries from before services existed have none, so don't flag every unit
    let (mut off, mut untracked) = (Names::new(), Names::new());
    if !d.services.is_empty() {
        for u in d.services.keys() {
            if !is_enabled(u)? {
                off.insert(u.clone());
            }
        }
        untracked = enabled_units()?.into_iter().filter(|u| !d.services.contains_key(u)).collect();
    }
    let report = [
        ("on probation (try)", trial),
        ("unsorted", unsorted),
        ("in diary, not installed", missing),
        ("in diary, not enabled", off),
        ("enabled, not in diary", untracked),
    ];
    for (title, names) in &report {
        if !names.is_empty() {
            println!("{title}:");
            for n in names {
                println!("  {n}");
            }
        }
    }
    if report.iter().all(|(_, n)| n.is_empty()) {
        println!("diary matches reality. no cap");
    }
    Ok(())
}

/// Called by pacman with changed package names on stdin.
fn started_by_kept() -> bool {
    let mut pid = std::os::unix::process::parent_id();
    while pid > 1 {
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else { break };
        // format: pid (comm) state ppid ...
        let Some((head, rest)) = stat.rsplit_once(") ") else { break };
        if head.split_once('(').is_some_and(|(_, comm)| comm == "kept") {
            return true;
        }
        pid = rest.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    }
    false
}

fn hook(p: &Paths) -> Result {
    if env::var_os("KEPT_RUNNING").is_some_and(|v| !v.is_empty()) || started_by_kept() || !p.diary.exists() {
        return Ok(());
    }
    if std::io::stdin().is_terminal() {
        return Err("'hook' is for pacman, you don't run it by hand".into());
    }
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let targets: Names = input.split_whitespace().map(String::from).collect();
    let mut d = p.load()?;
    let explicit = query("-Qqe")?;
    let written = d.written();
    let new: Vec<&String> = targets.iter().filter(|n| explicit.contains(*n) && !written.contains(*n)).collect();
    let gone: Vec<&String> = targets.iter().filter(|n| d.unsorted.contains_key(*n) && !explicit.contains(*n)).collect();
    for n in &new {
        d.unsorted.insert((*n).clone(), String::new());
        println!("kept: {n} ain't in the diary  (kept keep {n})");
    }
    for n in &gone {
        d.unsorted.remove(*n);
    }
    if !new.is_empty() || !gone.is_empty() {
        p.save(&d)?;
    }
    Ok(())
}

fn run(cmd: Cmd) -> Result {
    let p = &Paths::new();
    match cmd {
        Cmd::Init => init(p),
        Cmd::Add(a) => install(p, a, false),
        Cmd::Try(a) => install(p, a, true),
        Cmd::Keep(a) => keep(p, a),
        Cmd::Drop { packages } => drop_packages(p, packages),
        Cmd::Why { packages, reason } => why(p, packages, reason),
        Cmd::Sweep => sweep(p),
        Cmd::Up => up(p),
        Cmd::Back => back(p),
        Cmd::Diff => diff(p),
        Cmd::Apply { file } => apply(p, file),
        Cmd::Enable { units, why } => enable(p, units, why),
        Cmd::Disable { units } => disable(p, units),
        Cmd::Log => log(p),
        Cmd::Hook => hook(p),
    }
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli.cmd) {
        eprintln!("kept: {e}");
        std::process::exit(1);
    }
}