//! Local effort files shared with the Python CLI.
mod config;
mod json;
pub use config::{Config, Workspace, validate_agents};
pub use json::write_pretty_json;

use serde_json::{Value, json};
use std::{
    fs::{self, File, Permissions},
    io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

pub(crate) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn read_object(path: &Path) -> io::Result<Value> {
    let value: Value = serde_json::from_slice(&fs::read(path)?)?;
    if !value.is_object() {
        return Err(invalid(format!(
            "{} must contain an object",
            path.display()
        )));
    }
    Ok(value)
}

/// The folder in the root of an effort's worktree that holds the work-graph files.
pub const FOLDER: &str = ".wg";
/// The effort files that wg kept at the worktree root before the `.wg` folder.
const LEGACY: [&str; 9] = [
    "plan.json",
    "keymap.json",
    "PLAN.md",
    "journal.jsonl",
    "journal.1.jsonl",
    "keymap.run-before-rebuild.json",
    "evidence",
    "specs",
    ".wg-health",
];

fn seen(dir: &Path) -> bool {
    static SEEN: std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    !SEEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(dir.to_owned())
}

/// The `.wg` folder of the effort whose worktree root is `dir`. On the first use in a
/// process, move the effort files of an older wg from the root into the folder, and add
/// `.wg/` to the repository's `.gitignore` when the folder exists.
pub fn files(dir: &Path) -> PathBuf {
    let folder = dir.join(FOLDER);
    if !seen(dir)
        && let Err(e) = migrate(dir).and_then(|()| ignore(dir))
    {
        eprintln!("wg: {}: {e}", folder.display());
    }
    folder
}

/// [`files`], created when it is missing.
pub fn files_for_write(dir: &Path) -> io::Result<PathBuf> {
    let folder = files(dir);
    if !folder.is_dir() {
        fs::create_dir_all(&folder)?;
        ignore(dir)?;
    }
    Ok(folder)
}

fn legacy(dir: &Path) -> bool {
    ["plan.json", "keymap.json"]
        .iter()
        .any(|f| fs::symlink_metadata(dir.join(f)).is_ok())
}

fn migrate(dir: &Path) -> io::Result<()> {
    if !legacy(dir) {
        return Ok(());
    }
    // An older wg locks the root folder for each change; hold the same lock for the move.
    let root = File::open(dir)?;
    root.lock()?;
    if !legacy(dir) {
        return Ok(());
    }
    let folder = dir.join(FOLDER);
    fs::create_dir_all(&folder)?;
    let mut moved = Vec::new();
    for name in LEGACY {
        let from = dir.join(name);
        if fs::symlink_metadata(&from).is_err() {
            continue;
        }
        let to = folder.join(name.strip_prefix(".wg-").unwrap_or(name));
        if fs::symlink_metadata(&to).is_ok() {
            eprintln!(
                "wg: {} and {} both exist; wg reads {} and leaves the old file",
                from.display(),
                to.display(),
                to.display()
            );
            continue;
        }
        fs::rename(&from, &to)?;
        moved.push(name);
    }
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        let text = name.to_string_lossy();
        if text.starts_with("plan.conflict-") && text.ends_with(".json") {
            let to = folder.join(&name);
            if fs::symlink_metadata(&to).is_err() {
                fs::rename(dir.join(&name), to)?;
            }
        }
    }
    File::open(&folder)?.sync_all()?;
    root.sync_all()?;
    if !moved.is_empty() {
        eprintln!("wg: moved {} into {}", moved.join(", "), folder.display());
    }
    Ok(())
}

/// Add `.wg/` to the `.gitignore` of the repository root that holds `dir`, when the
/// effort folder exists and no line of that file names it.
fn ignore(dir: &Path) -> io::Result<()> {
    if !dir.join(FOLDER).is_dir() {
        return Ok(());
    }
    let Some(root) = dir.ancestors().find(|p| p.join(".git").exists()) else {
        return Ok(());
    };
    let path = root.join(".gitignore");
    let prefix = dir
        .strip_prefix(root)
        .ok()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| format!("/{}", p.display()))
        .unwrap_or_default();
    let line = if prefix.is_empty() {
        format!("{FOLDER}/")
    } else {
        format!("{prefix}/{FOLDER}/")
    };
    let current = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let names = if prefix.is_empty() {
        vec![".wg", ".wg/", "/.wg", "/.wg/"]
    } else {
        vec![]
    };
    if current
        .lines()
        .map(str::trim)
        .any(|l| l == line || l == line.trim_end_matches('/') || names.contains(&l))
    {
        return Ok(());
    }
    let mut f = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)?;
    use std::io::Write;
    if !current.is_empty() && !current.ends_with('\n') {
        writeln!(f)?;
    }
    writeln!(f, "{line}")?;
    eprintln!("wg: added {line} to {}", path.display());
    Ok(())
}

pub fn load_keymap(dir: &Path) -> io::Result<Value> {
    let path = files(dir).join("keymap.json");
    let mut data = match fs::read(path) {
        Ok(bytes) if !bytes.is_empty() => serde_json::from_slice(&bytes)?,
        Ok(_) => json!({}),
        Err(e) if e.kind() == io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e),
    };
    let map = data
        .as_object_mut()
        .ok_or_else(|| invalid("keymap must be an object"))?;
    for field in ["milestones", "nodes"] {
        map.entry(field).or_insert_with(|| json!({}));
    }
    Ok(data)
}

/// Hold this guard across the complete read-modify-write operation. Pass it to
/// nested operations so they share the same directory lock.
pub struct PlanLock {
    dir: std::path::PathBuf,
    directory: File,
}
impl PlanLock {
    pub fn acquire(dir: &Path, wait: Option<Duration>) -> io::Result<Self> {
        // Move older effort files before the lock: the move takes the same lock.
        files(dir);
        let directory = File::open(dir)?;
        if let Some(wait) = wait {
            let start = Instant::now();
            loop {
                match directory.try_lock() {
                    Ok(()) => break,
                    Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < wait => {
                        std::thread::sleep(
                            Duration::from_millis(50).min(wait.saturating_sub(start.elapsed())),
                        )
                    }
                    Err(std::fs::TryLockError::WouldBlock) => {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "the plan lock is held",
                        ));
                    }
                    Err(std::fs::TryLockError::Error(e)) => return Err(e),
                }
            }
        } else {
            directory.lock()?;
        }
        Ok(Self {
            dir: dir.to_owned(),
            directory,
        })
    }

    /// Replace the local keymap file. The caller handles journal and collaboration updates.
    pub fn save_keymap(&self, data: &Value) -> io::Result<()> {
        self.save("keymap.json", data)
    }
    pub fn save_plan(&self, data: &Value) -> io::Result<()> {
        self.save("plan.json", data)
    }
    fn save(&self, name: &str, data: &Value) -> io::Result<()> {
        let folder = files_for_write(&self.dir)?;
        let path = folder.join(name);
        let mode = match fs::metadata(&path) {
            Ok(meta) => meta.permissions().mode() & 0o7777,
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0o644,
            Err(e) => return Err(e),
        };
        let mut temp = NamedTempFile::new_in(&folder)?;
        write_pretty_json(&mut temp, data)?;
        temp.as_file()
            .set_permissions(Permissions::from_mode(mode))?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        File::open(&folder)?.sync_all()?;
        self.directory.sync_all()
    }
}

pub fn journal_entries(dir: &Path) -> io::Result<(Vec<Value>, usize)> {
    let mut entries = Vec::new();
    let mut skipped = 0;
    for name in ["journal.1.jsonl", "journal.jsonl"] {
        let content = match fs::read_to_string(files(dir).join(name)) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for line in content.lines().filter(|line| !line.trim().is_empty()) {
            let entry = serde_json::from_str::<Value>(line).ok().filter(|v| {
                let kind = v.get("kind").map_or(Some("run"), Value::as_str);
                matches!(
                    kind,
                    Some("run" | "status" | "claim" | "issue" | "baseline")
                ) && (kind != Some("baseline") || v["run"].is_object())
                    && v["time"].as_str().is_some_and(|t| {
                        chrono::DateTime::parse_from_rfc3339(t).is_ok()
                            || t.parse::<chrono::NaiveDateTime>().is_ok()
                            || t.parse::<chrono::NaiveDate>().is_ok()
                    })
                    && v["changes"].as_object().is_some_and(|changes| {
                        changes
                            .values()
                            .all(|pair| pair.as_array().is_some_and(|a| a.len() == 2))
                    })
            });
            if let Some(entry) = entry {
                entries.push(entry);
            } else {
                skipped += 1;
            }
        }
    }
    Ok((entries, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_files_move_into_the_folder_and_git_ignores_it() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        fs::create_dir(dir.join(".git")).unwrap();
        fs::write(dir.join(".gitignore"), "node_modules").unwrap();
        fs::write(dir.join("plan.json"), "{}").unwrap();
        fs::write(dir.join("keymap.json"), "{\"nodes\":{}}").unwrap();
        fs::write(dir.join("journal.jsonl"), "").unwrap();
        fs::write(dir.join("plan.conflict-0123456789ab.json"), "{}").unwrap();
        fs::create_dir(dir.join("specs")).unwrap();
        fs::write(dir.join("specs/a.md"), "spec").unwrap();
        fs::write(dir.join("README.md"), "readme").unwrap();

        let files = super::files(dir);
        assert_eq!(files, dir.join(".wg"));
        for name in [
            "plan.json",
            "keymap.json",
            "journal.jsonl",
            "plan.conflict-0123456789ab.json",
            "specs/a.md",
        ] {
            assert!(files.join(name).is_file(), "{name}");
            assert!(!dir.join(name).exists(), "{name}");
        }
        assert!(dir.join("README.md").is_file());
        assert_eq!(
            fs::read_to_string(dir.join(".gitignore")).unwrap(),
            "node_modules\n.wg/\n"
        );
        assert_eq!(load_keymap(dir).unwrap()["nodes"], json!({}));
    }

    #[test]
    fn a_new_effort_folder_adds_one_gitignore_line() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        fs::create_dir(dir.join(".git")).unwrap();
        PlanLock::acquire(dir, None)
            .unwrap()
            .save_plan(&json!({}))
            .unwrap();
        assert!(dir.join(".wg/plan.json").is_file());
        assert_eq!(
            fs::read_to_string(dir.join(".gitignore")).unwrap(),
            ".wg/\n"
        );
        fs::write(dir.join(".gitignore"), "/.wg\n").unwrap();
        ignore(dir).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join(".gitignore")).unwrap(),
            "/.wg\n"
        );
    }

    #[test]
    fn a_folder_without_an_effort_keeps_its_files() {
        let repo = tempfile::tempdir().unwrap();
        let dir = repo.path();
        fs::create_dir(dir.join(".git")).unwrap();
        fs::create_dir(dir.join("specs")).unwrap();
        super::files(dir);
        assert!(dir.join("specs").is_dir());
        assert!(!dir.join(".wg").exists());
        assert!(!dir.join(".gitignore").exists());
    }
}
