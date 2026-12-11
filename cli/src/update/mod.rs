//! Managed release updates. WG_UPDATE=off disables checks. WG_UPDATE_PIN
//! restricts checks to one stable version. "wg update rollback" recovers the
//! previous generation and suspends checks until the update-hold file is removed.
use crate::release::{self, Manifest};
use std::{
    collections::BTreeSet,
    env,
    error::Error,
    fs::{self, File},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::{Duration, SystemTime},
};
use tempfile::{Builder, NamedTempFile};

pub(crate) mod check;
mod install;
pub use install::command as install_command;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const TARGET: &str = env!("WG_BUILD_TARGET");
const METADATA: u64 = 4 << 20;
const ARCHIVE: u64 = 128 << 20;
const LIMIT: u64 = 512 << 20;
/// The folders of a managed installation, relative to HOME, parents first.
const LAYOUT: [&str; 5] = [
    ".local",
    ".local/share",
    ".local/share/work-graph",
    ".local/share/work-graph/versions",
    ".local/bin",
];

fn stable(version: &str) -> Option<Vec<(usize, &str)>> {
    let parts: Vec<_> = version.split('.').collect();
    (parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
        }))
    .then(|| parts.into_iter().map(|p| (p.len(), p)).collect())
}

fn generation(version: &str) -> PathBuf {
    PathBuf::from(format!("versions/{version}-{TARGET}"))
}

fn managed(version: &str) -> Result<PathBuf> {
    let home = PathBuf::from(env::var_os("HOME").ok_or("no home")?);
    let root = home.join(".local/share/work-graph");
    if !home.is_absolute() || stable(version).is_none() {
        return Err("not managed".into());
    }
    for dir in LAYOUT {
        if !home.join(dir).symlink_metadata()?.is_dir() {
            return Err("redirected installation".into());
        }
    }
    let active = root.join(generation(version));
    if !active.symlink_metadata()?.is_dir()
        || !active.join("wg").symlink_metadata()?.is_file()
        || fs::read_link(home.join(".local/bin/wg"))? != root.join("current/wg")
        || fs::read_link(root.join("current"))? != generation(version)
        || env::current_exe()?.canonicalize()? != active.join("wg").canonicalize()?
    {
        return Err("not the active installation".into());
    }
    Ok(root)
}

fn atomic(root: &Path, name: &str, data: &[u8]) -> Result<()> {
    let mut file = NamedTempFile::new_in(root)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    file.persist(root.join(name))?;
    Ok(())
}

// The installer and updater lock the same root directory. Record the identity
// of the private scratch directory before writing any payload into it.
fn cleanup(root: &Path) -> Result<()> {
    let Ok(record) = read(root, "update-work", 256) else {
        return Ok(());
    };
    let record = std::str::from_utf8(&record)?;
    let fields: Vec<_> = record.split_whitespace().collect();
    if let [name, device, inode] = fields.as_slice()
        && name.strip_prefix(".update-").is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
        })
    {
        let path = root.join(name);
        if let Ok(meta) = path.symlink_metadata()
            && meta.is_dir()
            && meta.dev().to_string() == *device
            && meta.ino().to_string() == *inode
            && read(&path, "owner", 256).ok().as_deref() == Some(record.as_bytes())
        {
            fs::remove_dir_all(path)?;
        }
    }
    Ok(())
}

fn scratch(root: &Path) -> Result<tempfile::TempDir> {
    cleanup(root)?;
    let tmp = Builder::new().prefix(".update-").tempdir_in(root)?;
    let meta = tmp.path().metadata()?;
    let record = format!(
        "{} {} {}",
        tmp.path().file_name().unwrap().to_string_lossy(),
        meta.dev(),
        meta.ino()
    );
    fs::write(tmp.path().join("owner"), &record)?;
    atomic(root, "update-work", record.as_bytes())?;
    Ok(tmp)
}

fn switch(root: &Path, scratch: &Path, name: &str, target: &Path) -> Result<()> {
    let path = scratch.join("link");
    symlink(target, &path)?;
    fs::rename(path, root.join(name))?;
    File::open(root)?.sync_all()?;
    Ok(())
}

fn limited(reader: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("size limit exceeded".into());
    }
    Ok(bytes)
}

fn read(dir: &Path, name: &str, limit: u64) -> Result<Vec<u8>> {
    let path = dir.join(name);
    if !path.symlink_metadata()?.is_file() {
        return Err("unexpected file type".into());
    }
    limited(File::open(path)?, limit)
}

fn inspect(root: &Path, link: &str) -> Result<(PathBuf, Manifest)> {
    let relative = fs::read_link(root.join(link))?;
    let manifest = inspect_generation(root, &relative)?;
    Ok((relative, manifest))
}

fn generation_version(relative: &Path) -> Result<&str> {
    let version = relative
        .to_str()
        .and_then(|s| s.strip_prefix("versions/"))
        .and_then(|s| s.strip_suffix(&format!("-{TARGET}")))
        .ok_or("invalid generation")?;
    stable(version).ok_or("invalid installed version")?;
    Ok(version)
}

fn inspect_generation(root: &Path, relative: &Path) -> Result<Manifest> {
    let version = generation_version(relative)?;
    let dir = root.join(relative);
    if !dir.symlink_metadata()?.is_dir() {
        return Err("redirected generation".into());
    }
    let signer = read(&dir, "signer", 64)?;
    let key = release::public_key(std::str::from_utf8(&signer)?)?;
    let manifest = release::verify_manifest(
        &key,
        &read(&dir, "manifest.json", METADATA)?,
        &read(&dir, "manifest.sig", 64)?,
        version,
        TARGET,
    )?;
    let mut pending = vec![dir.clone()];
    let mut count = 0;
    while let Some(parent) = pending.pop() {
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            let path = entry.path();
            let name = path
                .strip_prefix(&dir)?
                .to_str()
                .ok_or("invalid file name")?;
            if entry.file_type()?.is_dir() {
                pending.push(path);
            } else if !entry.file_type()?.is_file() {
                return Err("preserve redirected file".into());
            } else if !matches!(name, "signer" | "manifest.json" | "manifest.sig") {
                let digest = manifest.files.get(name).ok_or("preserve added file")?;
                release::verify_digest(File::open(path)?, digest)?;
                count += 1;
            }
        }
    }
    if dir.join("wg").metadata()?.permissions().mode() & 0o100 == 0 {
        return Err("binary is not executable".into());
    }
    if count != manifest.files.len() {
        return Err("incomplete generation".into());
    }
    Ok(manifest)
}

fn extract(dir: &Path, data: &[u8], manifest: &Manifest) -> Result<()> {
    release::verify_digest(data, &manifest.sha256)?;
    let decoder = flate2::read::GzDecoder::new(data);
    let mut tar = tar::Archive::new(decoder.take(LIMIT + 1));
    let mut seen = BTreeSet::new();
    let mut directories = BTreeSet::new();
    for entry in tar.entries()? {
        let mut entry = entry?;
        let name = String::from_utf8(entry.path_bytes().into_owned())?;
        let digest = manifest.files.get(&name).ok_or("unknown archive member")?;
        let mode = entry.header().mode()?;
        if !entry.header().entry_type().is_file()
            || !seen.insert(name.clone())
            || !matches!(mode, 0o644 | 0o755)
            || (name == "wg" && mode != 0o755)
        {
            return Err("invalid archive member".into());
        }
        let path = dir.join(name);
        let parent = path.parent().ok_or("invalid member")?;
        fs::create_dir_all(parent)?;
        directories.extend(
            parent
                .ancestors()
                .take_while(|p| p.starts_with(dir))
                .map(Path::to_owned),
        );
        let mut file = File::create_new(&path)?;
        std::io::copy(&mut entry, &mut file)?;
        release::verify_digest(File::open(&path)?, digest)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
    }
    if tar.into_inner().limit() == 0 || seen.len() != manifest.files.len() {
        return Err("incomplete archive".into());
    }
    for directory in directories.iter().rev() {
        File::open(directory)?.sync_all()?;
    }
    Ok(())
}

fn fetch(client: &reqwest::blocking::Client, url: String, limit: u64) -> Result<Vec<u8>> {
    limited(client.get(url).send()?.error_for_status()?, limit)
}

fn stable_tag(info: &serde_json::Value) -> Option<&str> {
    if info["draft"] != false || info["prerelease"] != false {
        return None;
    }
    let version = info["tag_name"].as_str()?.strip_prefix("wg-v")?;
    stable(version)?;
    Some(version)
}

struct Candidate {
    prefix: String,
    raw: Vec<u8>,
    signature: Vec<u8>,
    manifest: Manifest,
}

fn authenticate(
    client: &reqwest::blocking::Client,
    assets: &str,
    repo: &str,
    version: &str,
) -> Result<Candidate> {
    let tag = format!("wg-v{version}");
    let prefix = format!("{assets}/{repo}/releases/download/{tag}/{tag}-{TARGET}");
    let raw = fetch(client, format!("{prefix}.json"), METADATA)?;
    let signature = fetch(client, format!("{prefix}.sig"), 64)?;
    let manifest =
        release::verify_manifest(&release::embedded_key()?, &raw, &signature, version, TARGET)?;
    Ok(Candidate {
        prefix,
        raw,
        signature,
        manifest,
    })
}

fn check(root: &Path, version: &str, repo: &str) -> Result<&'static str> {
    let (api, assets) = (
        "https://api.github.com".to_owned(),
        "https://github.com".to_owned(),
    );
    #[cfg(all(debug_assertions, feature = "update-fixture"))]
    let (api, assets) = match option_env!("WG_FIXTURE_PORT") {
        Some(port) => {
            let origin = format!("http://127.0.0.1:{}", port.parse::<u16>()?);
            (origin.clone(), origin)
        }
        None => (api, assets),
    };
    let client = check::client(api.starts_with("https://"))?;
    let pin = env::var("WG_UPDATE_PIN").ok();
    let endpoint = match &pin {
        Some(v) => {
            stable(v).ok_or("invalid pin")?;
            format!("tags/wg-v{v}")
        }
        None => "latest".to_owned(),
    };
    let bytes = fetch(
        &client,
        format!("{api}/repos/{repo}/releases/{endpoint}"),
        METADATA,
    )?;
    let info: serde_json::Value = serde_json::from_slice(&bytes)?;
    let Some(next) = stable_tag(&info) else {
        return Ok("No stable release selected.");
    };
    if pin.as_deref().is_some_and(|v| v != next) || stable(next) <= stable(version) {
        return Ok("No newer matching stable release.");
    }
    let candidate = match authenticate(&client, &assets, repo, next) {
        Ok(c) => c,
        Err(error) if error.to_string() == "release signature mismatch" && pin.is_none() => {
            // The old pin must authenticate every transition. Bound both the list
            // size and number of manifest requests, in addition to the watchdog.
            let list = fetch(
                &client,
                format!("{api}/repos/{repo}/releases?per_page=100"),
                METADATA,
            )?;
            let releases: Vec<serde_json::Value> = serde_json::from_slice(&list)?;
            let mut versions: Vec<_> = releases
                .iter()
                .filter_map(stable_tag)
                .filter(|v| stable(v) > stable(version) && stable(v) < stable(next))
                .collect();
            versions.sort_unstable_by_key(|v| std::cmp::Reverse(stable(v)));
            versions.dedup();
            versions
                .into_iter()
                .take(8)
                .find_map(|v| {
                    authenticate(&client, &assets, repo, v).ok().filter(|c| {
                        Some(c.manifest.public_key.as_str()) != option_env!("WG_RELEASE_PUBLIC_KEY")
                    })
                })
                .ok_or("no authenticated bridge")?
        }
        Err(e) => return Err(e),
    };
    let Candidate {
        prefix,
        raw,
        signature: sig,
        manifest,
    } = candidate;
    let archive = fetch(&client, format!("{prefix}.tar.gz"), ARCHIVE)?;
    let lock = File::open(root)?;
    lock.try_lock()?;
    managed(version)?;
    if root.join("update-hold").try_exists()? {
        return Ok("Updates are on hold.");
    }
    let signer = option_env!("WG_RELEASE_PUBLIC_KEY").ok_or("missing key")?;
    let active = inspect(root, "current").map_err(|_| "active generation modified")?;
    activate(
        root,
        &Verified {
            raw: &raw,
            signature: &sig,
            signer,
            manifest: &manifest,
            archive: &archive,
        },
        Some(&active),
    )?;
    start_skills_update(root);
    Ok("Installed verified release.")
}

/// A release whose manifest the caller authenticated with `signer`.
struct Verified<'a> {
    raw: &'a [u8],
    signature: &'a [u8],
    signer: &'a str,
    manifest: &'a Manifest,
    archive: &'a [u8],
}

/// Under the held root lock: stage the release, check its binary, keep or add
/// its version directory, then point `previous` at `active` and `current` at it.
/// A switch needs a release signed with the active release's key. The
/// installer and the updater share this step.
fn activate(root: &Path, release: &Verified, active: Option<&(PathBuf, Manifest)>) -> Result<()> {
    let manifest = release.manifest;
    let version = &manifest.version;
    let dest = generation(version);
    if let Some((current, former)) = active
        && *current != dest
        && former.public_key != release.signer
    {
        return Err("active key mismatch".into());
    }
    let scratch = scratch(root)?;
    let stage = scratch.path().join("release");
    fs::create_dir(&stage)?;
    extract(&stage, release.archive, manifest)?;
    for (flag, expected) in [
        ("--version", format!("wg {version} {TARGET}")),
        ("--release-key", manifest.public_key.clone()),
    ] {
        let out = Command::new(stage.join("wg"))
            .arg(flag)
            .env("WG_UPDATE", "off")
            .output()?;
        if !out.status.success() || out.stdout != format!("{expected}\n").as_bytes() {
            return Err("invalid release binary".into());
        }
    }
    for (name, bytes) in [
        ("manifest.json", release.raw),
        ("manifest.sig", release.signature),
        ("signer", release.signer.as_bytes()),
    ] {
        atomic(&stage, name, bytes)?;
    }
    File::open(&stage)?.sync_all()?;
    match root.join("previous").symlink_metadata() {
        Ok(_) => {
            generation_version(&fs::read_link(root.join("previous"))?)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let path = root.join(&dest);
    match path.symlink_metadata() {
        Ok(_) => {
            inspect_generation(root, &dest).map_err(|_| "existing generation modified")?;
            if read(&path, "manifest.json", METADATA)? != release.raw
                || read(&path, "manifest.sig", 64)? != release.signature
                || read(&path, "signer", 64)? != release.signer.as_bytes()
            {
                return Err("preserve existing version".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::rename(stage, &path)?,
        Err(e) => return Err(e.into()),
    }
    File::open(root.join("versions"))?.sync_all()?;
    match active {
        Some((current, _)) if *current == dest => {}
        Some((current, former)) => {
            plugin_notice(root, former, manifest)?;
            switch(root, scratch.path(), "previous", current)?;
            switch(root, scratch.path(), "current", &dest)?;
        }
        None => switch(root, scratch.path(), "current", &dest)?,
    }
    Ok(())
}

fn same_plugin_files(former: &Manifest, next: &Manifest) -> bool {
    former
        .files
        .iter()
        .filter(|(p, _)| p.starts_with("orca-plugin/"))
        .eq(next
            .files
            .iter()
            .filter(|(p, _)| p.starts_with("orca-plugin/")))
}

pub(crate) fn retained_plugin_matches(reference: &Path) -> Result<bool> {
    let version = option_env!("WG_RELEASE_VERSION").ok_or("not a release")?;
    let root = managed(version)?.canonicalize()?;
    let Some(dir) = reference.parent() else {
        return Ok(false);
    };
    if reference.file_name() != Some("orca-plugin".as_ref())
        || dir.parent() != Some(root.join("versions").as_path())
        || reference != reference.canonicalize()?
    {
        return Ok(false);
    }
    let relative = dir.strip_prefix(&root)?;
    let (active_dir, active) = inspect(&root, "current")?;
    if active_dir == relative
        || Some(active.public_key.as_str()) != option_env!("WG_RELEASE_PUBLIC_KEY")
    {
        return Ok(false);
    }
    let retained = inspect_generation(&root, relative)?;
    Ok(same_plugin_files(&retained, &active))
}

fn plugin_notice(root: &Path, former: &Manifest, next: &Manifest) -> Result<()> {
    if !same_plugin_files(former, next) {
        atomic(root,"update-plugin-review", b"Plugin files changed. Run wg agents --install to review the registered plugin and any requested access.")?;
    }
    Ok(())
}

fn rollback(root: &Path, version: &str) -> Result<()> {
    let lock = File::open(root)?;
    lock.try_lock()?;
    managed(version)?;
    let (previous, manifest) = inspect(root, "previous")?;
    crate::host::rollback_guard(
        stable(&manifest.version) < stable(crate::host::HOST_SUPPORT_SINCE),
    )?;
    let work = scratch(root)?;
    if let Ok((_, active)) = inspect(root, "current") {
        plugin_notice(root, &active, &manifest)?;
    }

    atomic(root, "update-hold", b"rollback\n")?;
    switch(root, work.path(), "current", &previous)
}

/// Launch the newly active binary so it uses its own bundled skills.
fn start_skills_update(root: &Path) {
    if let Err(error) = Command::new(root.join("current/wg"))
        // Keep the argument compatible with a retained binary from before the daily job.
        .arg(SKILLS_JOB.flag)
        .env("WG_SKILLS_REFRESH_BUNDLED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        eprintln!("wg skills: {error}; run wg skills --install");
    }
}

fn claim_skills_bootstrap(root: &Path) -> Result<bool> {
    // Keep the marker outside the store so an explicit uninstall survives a restart.
    match File::create_new(root.join("skills-bootstrap")) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn bootstrap_skills(root: &Path) -> Result<()> {
    if root
        .join("current/skills/work-graph/requires.json")
        .is_file()
        && !root.join("skills").try_exists()?
        && claim_skills_bootstrap(root)?
    {
        start_skills_update(root);
    }
    Ok(())
}

pub(crate) struct SkillRelease {
    pub previous: Option<String>,
    pub commit: String,
    pub folder: PathBuf,
}

pub(crate) fn skills_release(root: &Path, version: &str, verify: bool) -> Result<SkillRelease> {
    let current = fs::read_link(root.join("current"))?;
    if generation_version(&current)? != version {
        return Err(
            "the active release changed; run wg skills --install from the active wg".into(),
        );
    }
    let manifest = if verify {
        inspect_generation(root, &current)?
    } else {
        serde_json::from_slice(&read(&root.join(&current), "manifest.json", METADATA)?)?
    };
    let previous = match fs::read_link(root.join("previous")) {
        Ok(path) => Some(generation_version(&path)?.to_owned()).filter(|v| v != version),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    Ok(SkillRelease {
        previous,
        commit: manifest.commit,
        folder: root.join(current).join("skills/work-graph"),
    })
}

#[derive(Clone, Copy)]
enum JobLock {
    ReleaseRoot,
    SkillsStore,
}

struct DailyJob {
    flag: &'static str,
    stamp: &'static str,
    lock: JobLock,
    limit: Duration,
}

const RELEASE_JOB: DailyJob = DailyJob {
    flag: "--wg-background-update",
    stamp: "update-check",
    lock: JobLock::ReleaseRoot,
    limit: Duration::from_secs(60),
};

const SKILLS_JOB: DailyJob = DailyJob {
    flag: "--wg-skills-update",
    stamp: "skills-check",
    lock: JobLock::SkillsStore, // Store::locked holds skills/.lock.
    limit: Duration::from_secs(5 * 60),
};

pub(crate) fn checks_disabled() -> bool {
    env::var_os("WG_UPDATE").is_some_and(|v| v == "off")
}

fn due(root: &Path, job: &DailyJob) -> Result<bool> {
    if checks_disabled() || root.join("update-hold").try_exists()? {
        return Ok(false);
    }
    let stamp = root.join(job.stamp);
    match stamp.symlink_metadata() {
        Ok(meta)
            if !meta.is_file()
                || SystemTime::now()
                    .duration_since(meta.modified()?)
                    .unwrap_or_default()
                    < Duration::from_secs(86400) =>
        {
            return Ok(false);
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    match job.lock {
        JobLock::ReleaseRoot => Ok(true),
        JobLock::SkillsStore => crate::skills::auto_update(),
    }
}

// Call the skills claim while Store::locked holds the store lock. Release
// downloads leave their root lock free until verification and activation.
fn claim(root: &Path, version: Option<&str>, job: &DailyJob) -> Result<bool> {
    let _lock = if let JobLock::ReleaseRoot = job.lock {
        let lock = File::open(root)?;
        lock.try_lock()?;
        managed(version.ok_or("release job needs a managed version")?)?;
        Some(lock)
    } else {
        None
    };
    if !due(root, job)? {
        return Ok(false);
    }
    if let JobLock::ReleaseRoot = job.lock {
        cleanup(root)?;
        atomic(
            root,
            "update-result",
            b"Check started. If interrupted, the current version remains usable.",
        )?;
    }
    atomic(root, job.stamp, b"")?;
    Ok(true)
}

fn schedule(root: &Path, version: &str, job: &DailyJob) -> Result<()> {
    // Bootstrap handles new installations. A daily check must not recreate an
    // explicitly uninstalled store.
    if matches!(job.lock, JobLock::SkillsStore) && !root.join("skills").is_dir() {
        return Ok(());
    }
    if !due(root, job)? {
        return Ok(());
    }
    if root.metadata()?.permissions().readonly() {
        return Ok(());
    }
    // Check effective write access (including read-only mounts) before spawning.
    drop(NamedTempFile::new_in(root)?);
    Command::new(root.join(generation(version)).join("wg"))
        .arg(job.flag)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

fn watchdog(job: &DailyJob) {
    let limit = job.limit;
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        std::process::exit(1)
    });
}

fn skills_job(root: &Path, refresh_bundled: bool) -> ExitCode {
    watchdog(&SKILLS_JOB);
    let result = (|| {
        if refresh_bundled || due(root, &SKILLS_JOB)? {
            return crate::skills::background(refresh_bundled, || claim(root, None, &SKILLS_JOB));
        }
        Ok(vec![])
    })();
    match result {
        Ok(notices) => crate::skills::print_status(notices),
        Err(error) => {
            eprintln!("wg skills: {error}; run wg skills --install");
            ExitCode::FAILURE
        }
    }
}

fn print_egm_status() {
    match crate::skills::egm_status() {
        Ok(Some(line)) => println!("{line}"),
        Ok(None) => println!("egm: no recorded check."),
        Err(error) => println!("egm: {error}"),
    }
}

pub fn on_start() -> Option<ExitCode> {
    let mut args = env::args_os().skip(1);
    let first = args.next();
    let second = args.next();
    let third = args.next();
    #[cfg(debug_assertions)]
    if first.as_deref().is_some_and(|arg| arg == SKILLS_JOB.flag)
        && second.is_none()
        && third.is_none()
        && crate::skills::has_fetch_fixture()
    {
        let root = PathBuf::from(env::var_os("HOME")?).join(".local/share/work-graph");
        fs::create_dir_all(&root).ok()?;
        return Some(skills_job(&root, false));
    }
    if option_env!("WG_RELEASE_VERSION").is_none()
        && matches!((first.as_deref(), second.as_deref(), third.as_deref()),
            (Some(cmd), Some(arg), None) if cmd == "update" && arg == "status")
    {
        print_egm_status();
        return Some(ExitCode::SUCCESS);
    }
    let version = option_env!("WG_RELEASE_VERSION")?;
    let repo = option_env!("WG_RELEASE_REPOSITORY")?;
    let root = managed(version).ok()?;
    match (first.as_deref(), second.as_deref(), third) {
        (Some(flag), None, None) if flag == SKILLS_JOB.flag => {
            let refresh_bundled =
                env::var_os("WG_SKILLS_REFRESH_BUNDLED").is_some_and(|v| v == "1");
            Some(skills_job(&root, refresh_bundled))
        }
        (Some(flag), None, None) if flag == RELEASE_JOB.flag => {
            watchdog(&RELEASE_JOB);
            if claim(&root, Some(version), &RELEASE_JOB).unwrap_or(false) {
                let result = check(&root, version, repo);
                let message = match result {
                    Ok(message) => message,
                    Err(e) if e.is::<reqwest::Error>() => "Release service unavailable.",
                    Err(e) => match e.to_string().as_str() {
                        "active generation modified" => {
                            "Active release has local changes or is incomplete."
                        }
                        "existing generation modified" => {
                            "Existing candidate has local changes or is incomplete."
                        }
                        "no authenticated bridge" => {
                            "No verified key transition found. Pin a verified bridge release."
                        }
                        "invalid pin" => "Invalid release pin.",
                        _ => "Release verification or activation failed.",
                    },
                };
                let _ = atomic(&root, "update-result", message.as_bytes());
            }
            Some(ExitCode::SUCCESS)
        }
        (Some(cmd), Some(arg), None) if cmd == "update" && arg == "status" => {
            let _ = bootstrap_skills(&root);
            println!("Active version {version}");
            if root.metadata().is_ok_and(|m| m.permissions().readonly()) {
                println!("Installation is read-only.");
            }
            if root.join("update-hold").is_file() {
                println!("Updates are on hold.");
            }
            println!(
                "{}",
                String::from_utf8_lossy(
                    &read(&root, "update-result", 256)
                        .unwrap_or_else(|_| b"No recorded check.".to_vec())
                )
            );
            if root.join("update-plugin-review").is_file() {
                println!(
                    "Plugin files changed. Run wg agents --install to review the registered plugin and any requested access."
                );
            }
            print_egm_status();
            Some(ExitCode::SUCCESS)
        }
        (Some(cmd), Some(arg), None) if cmd == "update" && arg == "rollback" => {
            Some(match rollback(&root, version) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("rollback failed: {e}");
                    ExitCode::FAILURE
                }
            })
            .inspect(|status| {
                if *status == ExitCode::SUCCESS {
                    start_skills_update(&root);
                }
            })
        }
        (Some(cmd), Some(arg), None)
            if cmd == "skills" && (arg == "--install" || arg == "--uninstall") =>
        {
            if arg == "--uninstall" {
                let _ = claim_skills_bootstrap(&root);
            }
            let _ = schedule(&root, version, &RELEASE_JOB);
            None
        }
        _ => {
            let _ = bootstrap_skills(&root);
            let _ = schedule(&root, version, &RELEASE_JOB);
            let _ = schedule(&root, version, &SKILLS_JOB);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn first_start_of_an_upgraded_release_schedules_skills_once() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let active = root.join("current");
        let skill = active.join("skills/work-graph");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("requires.json"), "[]").unwrap();
        let binary = active.join("wg");
        fs::write(
            &binary,
            "#!/bin/sh\nprintf '%s\\n' \"$1\" >> \"${0%/*}/../starts\"\n",
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();

        fs::create_dir(root.join("skills")).unwrap();
        bootstrap_skills(root).unwrap();
        assert!(!root.join("skills-bootstrap").exists());
        fs::remove_dir(root.join("skills")).unwrap();

        bootstrap_skills(root).unwrap();
        assert!(!claim_skills_bootstrap(root).unwrap());
        bootstrap_skills(root).unwrap();

        let log = root.join("starts");
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !fs::metadata(&log).is_ok_and(|info| info.len() > 0) {
            assert!(
                std::time::Instant::now() < deadline,
                "skill refresh did not start"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(fs::read_to_string(log).unwrap(), "--wg-skills-update\n");
    }

    fn archive(names: &[&str]) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for &name in names {
            let mut header = tar::Header::new_gnu();
            header.set_mode(if name == "wg" { 0o755 } else { 0o644 });
            header.set_size(1);
            tar.append_data(&mut header, name, &b"x"[..]).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn stage_requires_the_complete_authenticated_set() {
        let members = [
            "wg",
            "orca-plugin/orca-plugin.json",
            "skills/work-graph/SKILL.md",
        ];
        let mut manifest = Manifest {
            schema: 1,
            version: "1.1.0".into(),
            target: TARGET.into(),
            commit: String::new(),
            public_key: String::new(),
            sha256: String::new(),
            files: members
                .iter()
                .map(|p| (p.to_string(), format!("{:x}", Sha256::digest(b"x"))))
                .collect(),
        };
        for (names, valid) in [
            (members.to_vec(), true),
            (members[..2].to_vec(), false),
            (vec!["wg", "wg"], false),
            (vec!["unexpected"], false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let bytes = archive(&names);
            manifest.sha256 = format!("{:x}", Sha256::digest(&bytes));
            assert_eq!(extract(dir.path(), &bytes, &manifest).is_ok(), valid);
        }
        let bytes = archive(&members);
        let dir = tempfile::tempdir().unwrap();
        assert!(extract(dir.path(), &bytes, &manifest).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        manifest.sha256 = format!("{:x}", Sha256::digest(&bytes));
        manifest.files.insert("wg".into(), "0".repeat(64));
        assert!(extract(dir.path(), &bytes, &manifest).is_err());
    }
}
