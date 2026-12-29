//! Local effort files shared with the Python CLI.
mod config;
mod json;
pub use config::{Config, Workspace, validate_agents};
pub(crate) use config::{HerdrMachine, check_agent, merge_agent, minute};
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

/// The rule for a plan directory that is the `.wg` folder itself, as one walk. Go through the
/// path (from the working directory, for a relative path) one component at a time, and follow
/// each link one step at a time. At each step, when the entry has the name `.wg` in the current
/// folder, record the folder that it leads to. `dir` is the `.wg` folder when the walk ends in
/// a recorded folder. Thus a link to the folder, a chain of links through it, and a path that
/// goes through it and comes back (`.wg/child/..`) all end in a recorded folder.
///
/// wg does not ask git: a worktree that has the name `.wg` is refused too, so wg never runs git
/// to classify a plan directory.
///
/// A path that does not resolve (a missing entry, a loop of links) is not the folder: the
/// command then reports the path. The walk cannot find the target of a `.wg` link when the path
/// does not go through the link.
///
/// Returns the worktree that owns the folder.
fn folder_owner(dir: &Path) -> Option<PathBuf> {
    use std::{collections::VecDeque, os::unix::fs::MetadataExt, path::Component};
    const LINKS: usize = 40;
    let identity = |p: &Path| fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
    let entry = |p: &Path| fs::symlink_metadata(p).ok().map(|m| (m.dev(), m.ino()));
    let parts = |p: &Path| {
        p.components()
            .filter(|c| matches!(c, Component::Normal(_) | Component::ParentDir))
            .map(|c| c.as_os_str().to_owned())
            .collect::<Vec<_>>()
    };
    let mut pending = VecDeque::new();
    if dir.is_relative() {
        pending.extend(parts(&std::env::current_dir().ok()?));
    }
    pending.extend(parts(dir));
    let mut current = PathBuf::from("/");
    let mut recorded = Vec::new();
    let mut links = 0;
    while let Some(name) = pending.pop_front() {
        if name == ".." {
            current.pop();
            continue;
        }
        let step = current.join(&name);
        let target = identity(&step)?;
        // The second test finds another case of the name on a file system that ignores case. It
        // compares the entries, not their targets: a sibling link `.wg` to `step` is not `step`.
        if name == FOLDER || entry(&current.join(FOLDER)).is_some_and(|e| entry(&step) == Some(e)) {
            recorded.push((target, current.clone()));
        }
        if !fs::symlink_metadata(&step).ok()?.is_symlink() {
            current = step;
            continue;
        }
        links += 1;
        if links > LINKS {
            return None;
        }
        let link = fs::read_link(&step).ok()?;
        if link.is_absolute() {
            current = PathBuf::from("/");
        }
        for part in parts(&link).into_iter().rev() {
            pending.push_front(part);
        }
    }
    let end = identity(&current)?;
    recorded
        .into_iter()
        .find(|(folder, _)| *folder == end)
        .map(|(_, owner)| owner)
}

/// Refuse a plan directory that is the `.wg` folder itself ([`folder_owner`] has the rule).
/// The plan directory is the worktree root: wg locks it and names the effort by it, so the
/// folder cannot stand in for it.
pub fn worktree_root(dir: &Path) -> io::Result<()> {
    let Some(owner) = folder_owner(dir) else {
        return Ok(());
    };
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "{} is the work-graph folder of an effort: give wg the worktree path {} (a worktree cannot have the name .wg)",
            dir.display(),
            owner.display()
        ),
    ))
}

/// The `.wg` folder of the effort whose worktree root is `dir`. On the first use in a
/// process, move the effort files of an older wg from the root into the folder, and add
/// `.wg/` to the repository's `.gitignore` when the folder exists. These steps are
/// skipped for directories inside repository state and for the folder itself
/// ([`worktree_root`]).
pub fn files(dir: &Path) -> PathBuf {
    let folder = dir.join(FOLDER);
    if !seen(dir)
        && worktree_root(dir).is_ok()
        && let Err(e) = migrate(dir).and_then(|()| ignore(dir))
    {
        eprintln!("wg: {}: {e}", folder.display());
    }
    folder
}

/// Read one effort file and change nothing: no move of older files, and no `.gitignore` line.
pub(crate) fn peek(dir: &Path, name: &str) -> io::Result<Value> {
    let bytes = match fs::read(dir.join(FOLDER).join(name)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::read(dir.join(name))?,
        result => result?,
    };
    let value: Value = serde_json::from_slice(&bytes)?;
    if !value.is_object() {
        return Err(invalid("expected an object"));
    }
    Ok(value)
}

/// [`files`], created when it is missing.
pub fn files_for_write(dir: &Path) -> io::Result<PathBuf> {
    worktree_root(dir)?;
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

fn repository_root(dir: &Path) -> Option<&Path> {
    dir.ancestors().find(|p| p.join(".git").exists())
}

fn inside_repository_state(dir: &Path, root: &Path) -> bool {
    dir.strip_prefix(root)
        .is_ok_and(|relative| relative.iter().any(|part| part == FOLDER))
}

fn migrate(dir: &Path) -> io::Result<()> {
    if !legacy(dir) || repository_root(dir).is_some_and(|root| inside_repository_state(dir, root)) {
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
    let Some(root) = repository_root(dir) else {
        return Ok(());
    };
    if inside_repository_state(dir, root) {
        return Ok(());
    }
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
    worktree_root(dir)?;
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
    crate::host::record_keymap(dir, &data);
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
        worktree_root(dir)?;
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
                match kind {
                    Some("hosted-generation") => {
                        return v["hosts"]
                            .as_array()
                            .is_some_and(|hosts| hosts.iter().all(Value::is_string));
                    }
                    Some("hosted-baseline") => {
                        return v["host"].is_string()
                            && v["nodes"].is_object()
                            && v["effort"].is_object();
                    }
                    Some("hosted") => {
                        return v["host"].is_string()
                            && v["key"].is_string()
                            && v.get("row")
                                .is_some_and(|row| row.is_null() || row.is_object());
                    }
                    _ => {}
                }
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
    fn directories_inside_effort_state_keep_legacy_files_and_gitignore() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        fs::create_dir(root.join(".git")).unwrap();
        let gitignore = root.join(".gitignore");
        fs::write(&gitignore, ".wg/\n").unwrap();

        let reader = root.join(".wg/reviewers/reader");
        let reader_folder = reader.join(".wg");
        fs::create_dir_all(&reader_folder).unwrap();
        fs::write(reader.join("plan.json"), "{}").unwrap();
        assert_eq!(super::files(&reader), reader_folder);
        assert!(reader.join("plan.json").is_file());
        assert!(!reader_folder.join("plan.json").exists());
        assert_eq!(fs::read_to_string(&gitignore).unwrap(), ".wg/\n");

        let writer = root.join("effort/.wg/reviewers/writer");
        fs::create_dir_all(&writer).unwrap();
        fs::write(writer.join("plan.json"), "{}").unwrap();
        let writer_folder = files_for_write(&writer).unwrap();
        assert_eq!(writer_folder, writer.join(".wg"));
        assert!(writer_folder.is_dir());
        assert!(writer.join("plan.json").is_file());
        assert!(!writer_folder.join("plan.json").exists());
        assert_eq!(fs::read_to_string(&gitignore).unwrap(), ".wg/\n");
    }

    #[test]
    fn a_subfolder_effort_adds_a_scoped_gitignore_line() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        fs::create_dir(root.join(".git")).unwrap();
        let dir = root.join("effort");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("plan.json"), "{}").unwrap();

        let folder = super::files(&dir);
        assert!(folder.join("plan.json").is_file());
        assert!(!dir.join("plan.json").exists());
        assert_eq!(
            fs::read_to_string(root.join(".gitignore")).unwrap(),
            "/effort/.wg/\n"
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

    #[test]
    fn the_effort_folder_is_not_a_plan_directory() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        fs::create_dir(root.join(".git")).unwrap();
        let dir = root.join(".wg");
        fs::create_dir(&dir).unwrap();
        for name in ["plan.json", "keymap.json", "PLAN.md"] {
            fs::write(dir.join(name), "{}").unwrap();
        }

        super::files(&dir);
        let error = PlanLock::acquire(&dir, None).err().unwrap().to_string();
        assert_eq!(
            error,
            format!(
                "{} is the work-graph folder of an effort: give wg the worktree path {} (a worktree cannot have the name .wg)",
                dir.display(),
                root.canonicalize().unwrap().display()
            )
        );
        assert_eq!(load_keymap(&dir).unwrap_err().to_string(), error);
        assert_eq!(files_for_write(&dir).unwrap_err().to_string(), error);
        for name in ["plan.json", "keymap.json", "PLAN.md"] {
            assert!(dir.join(name).is_file(), "{name}");
        }
        assert!(!dir.join(".wg").exists());
        assert!(!root.join(".gitignore").exists());
    }

    /// A worktree with its plan files in `.wg`, and the files in it.
    fn effort() -> (tempfile::TempDir, Vec<PathBuf>) {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir(root.join(".wg")).unwrap();
        let files = ["plan.json", "keymap.json", "PLAN.md"].map(|n| root.join(".wg").join(n));
        for file in &files {
            fs::write(file, "{}").unwrap();
        }
        (repo, files.to_vec())
    }

    fn refused(root: &Path, dir: &Path, files: &[PathBuf]) {
        super::files(dir);
        for error in [
            PlanLock::acquire(dir, None).err().unwrap(),
            load_keymap(dir).unwrap_err(),
            files_for_write(dir).unwrap_err(),
        ] {
            assert!(
                error
                    .to_string()
                    .contains("is the work-graph folder of an effort"),
                "{error}"
            );
        }
        for file in files {
            assert!(file.is_file(), "{}", file.display());
        }
        assert!(!root.join(".wg/.wg").exists());
        assert!(!root.join(".wg/.gitignore").exists());
        assert!(!root.join(".gitignore").exists());
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=fixture@fixture.invalid",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn an_entry_with_the_name_of_a_git_folder_does_not_make_a_worktree() {
        for kind in ["file", "folder", "link"] {
            let (repo, files) = effort();
            let entry = repo.path().join(".wg/.git");
            match kind {
                "file" => fs::write(&entry, "not a git file").unwrap(),
                "folder" => fs::create_dir(&entry).unwrap(),
                _ => std::os::unix::fs::symlink("missing", &entry).unwrap(),
            }
            refused(repo.path(), &repo.path().join(".wg"), &files);
        }
    }

    #[test]
    fn the_effort_folder_of_a_linked_worktree_is_not_a_plan_directory() {
        let repo = tempfile::tempdir().unwrap();
        let main = repo.path().join("main");
        fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&main, &["worktree", "add", "-q", "../linked"]);
        let root = repo.path().join("linked");
        fs::create_dir(root.join(".wg")).unwrap();
        let files = ["plan.json", "keymap.json"].map(|n| root.join(".wg").join(n));
        for file in &files {
            fs::write(file, "{}").unwrap();
        }
        refused(&root, &root.join(".wg"), &files);
    }

    #[test]
    fn a_chain_of_links_to_the_effort_folder_is_not_a_plan_directory() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("storage/data/child")).unwrap();
        fs::create_dir(root.join("links")).unwrap();
        use std::os::unix::fs::symlink;
        symlink("storage/data", root.join(".wg")).unwrap();
        symlink("../.wg", root.join("links/alias")).unwrap();
        symlink(".wg/child", root.join("inner")).unwrap();
        symlink("loop", root.join("loop")).unwrap();
        let files = ["plan.json", "keymap.json", "PLAN.md"].map(|n| root.join(".wg").join(n));
        for file in &files {
            fs::write(file, "{}").unwrap();
        }
        refused(root, &root.join("links/alias"), &files);
        refused(root, &root.join("inner/.."), &files);
        // A path that does not resolve is not the folder: the command reports the path.
        worktree_root(&root.join("loop")).unwrap();
        worktree_root(&root.join(".wg/no-such-child/..")).unwrap();
    }

    #[test]
    fn a_link_to_the_effort_folder_is_not_a_plan_directory() {
        let (repo, files) = effort();
        let alias = repo.path().join("alias");
        std::os::unix::fs::symlink(".wg", &alias).unwrap();
        refused(repo.path(), &alias, &files);
    }

    #[test]
    fn a_sibling_link_with_the_name_of_the_folder_does_not_refuse_its_target() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        let real = root.join("real-core");
        fs::create_dir_all(real.join(".git")).unwrap();
        fs::write(real.join("plan.json"), "{}").unwrap();
        fs::write(real.join("keymap.json"), "{}").unwrap();
        std::os::unix::fs::symlink("real-core", root.join(".wg")).unwrap();
        worktree_root(&real).unwrap();
        assert!(worktree_root(&root.join(".wg")).is_err());
        assert_eq!(
            crate::automation::machine::plans(&[root.to_owned()]).unwrap(),
            [real.canonicalize().unwrap()].into()
        );
        assert!(real.join(".wg/plan.json").is_file());
    }

    #[test]
    fn another_case_of_the_effort_folder_is_not_a_plan_directory() {
        let (repo, files) = effort();
        let dir = repo.path().join(".WG");
        // A file system that keeps case has no such folder.
        if dir.is_dir() {
            refused(repo.path(), &dir, &files);
        }
    }

    #[test]
    fn a_path_through_a_linked_effort_folder_is_not_a_plan_directory() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("storage/data/child")).unwrap();
        std::os::unix::fs::symlink("storage/data", root.join(".wg")).unwrap();
        let files = ["plan.json", "keymap.json", "PLAN.md"].map(|n| root.join(".wg").join(n));
        for file in &files {
            fs::write(file, "{}").unwrap();
        }
        refused(root, &root.join(".wg/child/.."), &files);
        refused(root, &root.join(".wg"), &files);
    }

    /// A repository `main` with one commit, in a new temporary folder.
    fn repository() -> (tempfile::TempDir, PathBuf) {
        let repo = tempfile::tempdir().unwrap();
        let main = repo.path().join("main");
        fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
        (repo, main)
    }

    #[test]
    fn a_worktree_with_the_name_of_the_folder_is_refused() {
        let (repo, main) = repository();
        git(&main, &["worktree", "add", "-q", "-b", "named", "../.wg"]);
        let dir = repo.path().join(".wg");
        let files = ["plan.json", "keymap.json"].map(|n| dir.join(n));
        for file in &files {
            fs::write(file, "{}").unwrap();
        }
        refused(repo.path(), &dir, &files);
        let error = worktree_root(&dir).unwrap_err().to_string();
        assert!(
            error.ends_with("(a worktree cannot have the name .wg)"),
            "{error}"
        );
    }

    #[test]
    fn a_git_file_in_the_effort_folder_does_not_make_a_worktree() {
        for gitfile in ["copy", "gitdir: ../.git\n"] {
            let (repo, main) = repository();
            git(&main, &["worktree", "add", "-q", "../linked"]);
            let dir = main.join(".wg");
            fs::create_dir(&dir).unwrap();
            let files = ["plan.json", "keymap.json"].map(|n| dir.join(n));
            for file in &files {
                fs::write(file, "{}").unwrap();
            }
            if gitfile == "copy" {
                fs::copy(repo.path().join("linked/.git"), dir.join(".git")).unwrap();
            } else {
                fs::write(dir.join(".git"), gitfile).unwrap();
            }
            refused(&main, &dir, &files);
        }
    }

    #[test]
    fn a_worktree_with_another_name_is_a_plan_directory() {
        let (repo, main) = repository();
        fs::create_dir(repo.path().join(".wg")).unwrap();
        git(
            &main,
            &["worktree", "add", "-q", "-b", "long", "../named.wg"],
        );
        git(
            &main,
            &["worktree", "add", "-q", "-b", "under", "../.wg/child"],
        );
        for dir in [
            main,
            repo.path().join("named.wg"),
            repo.path().join(".wg/child"),
        ] {
            fs::write(dir.join("plan.json"), "{}").unwrap();
            fs::write(dir.join("keymap.json"), "{}").unwrap();
            worktree_root(&dir).unwrap();
            assert_eq!(load_keymap(&dir).unwrap()["nodes"], json!({}));
            assert!(dir.join(".wg/plan.json").is_file(), "{}", dir.display());
        }
    }
}
