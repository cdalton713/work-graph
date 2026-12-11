use super::{
    Provider, REQUIREMENTS, Result, Store, extract,
    store::{make_read_only, remove_tree},
};
use crate::diagnostics::Lines;
use crate::{release::verify_digest, state::Config, update::check};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    error::Error,
    fs::{self, File, Permissions},
    io::{self, ErrorKind, Read, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const DOWNLOAD_LIMIT: u64 = 64 << 20;
const RESPONSE_LIMIT: u64 = 1 << 20;
const SCRATCH_PREFIX: &str = ".egm-work-";
const LAYOUT: [&str; 4] = ["skills", "agents", "resources", "docs"];

#[derive(Deserialize)]
struct Requirement {
    provider: Provider,
    repository: Option<String>,
    asset_pattern: Option<String>,
    #[serde(default)]
    required_files: Vec<PathBuf>,
}

#[derive(Deserialize)]
struct Latest {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

#[derive(Debug)]
pub(super) struct Offline(String);

impl std::fmt::Display for Offline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "offline: {}", self.0)
    }
}

impl std::error::Error for Offline {}

#[derive(Default, Deserialize, Serialize)]
struct Record {
    version: Option<String>,
    previous: Option<String>,
    last_check: Option<String>,
    result: Option<String>,
}

type Sources = BTreeMap<String, Value>;

impl Record {
    fn read(sources: &Sources) -> Result<Self> {
        sources.get("egm").map_or_else(
            || Ok(Self::default()),
            |record| Ok(serde_json::from_value(record.clone())?),
        )
    }

    fn write(&mut self, store: &Store, sources: &mut Sources, result: String) -> Result<()> {
        self.last_check = Some(chrono::Utc::now().to_rfc3339());
        self.result = Some(result);
        sources.insert("egm".into(), serde_json::to_value(self)?);
        store.write("sources.json", sources)
    }
}

pub(super) fn status(store: &Store) -> Result<Option<(&'static str, String)>> {
    let record = Record::read(&store.read("sources.json")?)?;
    // Keep displaying the last check if the config cannot be read.
    let config = Config::discover().ok();
    let pin = config
        .as_ref()
        .and_then(|config| config.skill_settings().pin.egm.as_deref());
    let failed = record
        .result
        .as_deref()
        .is_some_and(|result| result.starts_with("offline") || result.starts_with("error:"));
    let level = if failed || pin.is_some_and(|tag| record.version.as_deref() != Some(tag)) {
        "warn"
    } else {
        "ok"
    };
    let result = match (pin, record.result) {
        (Some(tag), Some(result)) if failed => format!("{result}; pinned to {tag}"),
        (Some(tag), _) => format!("pinned to {tag}"),
        (None, Some(result)) => result,
        (None, None) => return Ok(None),
    };
    let version = record.version.unwrap_or_else(|| "not installed".into());
    Ok(Some((level, format!("egm {version}: {result}"))))
}

pub(super) fn valid_tag(tag: &str) -> bool {
    tag.len() <= 128
        && !matches!(tag, "current" | "previous")
        && tag
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

#[cfg(debug_assertions)]
pub(super) fn fixture_origin() -> Option<String> {
    std::env::var("WG_SKILLS_FIXTURE_URL").ok().filter(|value| {
        value
            .strip_prefix("http://127.0.0.1:")
            .and_then(|port| port.parse::<u16>().ok())
            .is_some()
    })
}

fn origins() -> Result<(String, String)> {
    #[cfg(debug_assertions)]
    if let Some(origin) = fixture_origin() {
        return Ok((origin.clone(), origin));
    }
    #[cfg(all(debug_assertions, feature = "update-fixture"))]
    if option_env!("WG_FIXTURE_PORT").is_some() {
        // Managed-release trials run the updater without an EGM server.
        return Err("no EGM fixture configured".into());
    }
    Ok(("https://api.github.com".into(), "https://github.com".into()))
}

fn response(client: &Client, url: String) -> Result<reqwest::blocking::Response> {
    client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|error| -> Box<dyn Error> {
            if let (Some(status), Some(url)) = (error.status(), error.url()) {
                format!("HTTP {} {url}", status.as_u16()).into()
            } else if error.is_connect() || error.is_timeout() {
                Offline(error.to_string()).into()
            } else {
                error.into()
            }
        })
}

fn body_error(error: io::Error) -> Box<dyn Error> {
    if error.kind() == ErrorKind::TimedOut
        || error
            .get_ref()
            .and_then(|source| source.downcast_ref::<reqwest::Error>())
            .is_some_and(|source| source.is_connect() || source.is_timeout())
    {
        Offline(error.to_string()).into()
    } else {
        error.into()
    }
}

fn download(client: &Client, url: String, limit: u64, path: &Path) -> Result<()> {
    let mut body = response(client, url)?.take(limit + 1);
    let mut file = File::create_new(path)?;
    let mut buffer = [0; 16 * 1024];
    while body.limit() != 0 {
        let count = body.read(&mut buffer).map_err(body_error)?;
        if count == 0 {
            return Ok(());
        }
        file.write_all(&buffer[..count])?;
    }
    Err("EGM download size limit exceeded".into())
}

fn checksum(sums: &Path, name: &str, zip: &Path) -> Result<()> {
    let sums = fs::read_to_string(sums)?;
    let mut matches = sums.lines().filter_map(|line| {
        let (digest, file) = line.split_once(char::is_whitespace)?;
        (file.trim_start().trim_start_matches('*') == name).then_some(digest)
    });
    let digest = matches.next().ok_or("EGM checksum is missing")?;
    if matches.next().is_some()
        || digest.len() != 64
        || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("EGM checksum is invalid".into());
    }
    verify_digest(File::open(zip)?, &digest.to_ascii_lowercase())
        .map_err(|error| format!("EGM checksum verification failed: {error}").into())
}

fn has_layout(path: &Path) -> bool {
    LAYOUT.iter().all(|name| path.join(name).is_dir())
}

fn unpack(
    client: &Client,
    upstream: &str,
    release: &Latest,
    pattern: &str,
    scratch: &Path,
    stage: &Path,
) -> Result<()> {
    let tag = &release.tag_name;
    let version = tag.strip_prefix('v').unwrap_or(tag);
    let names = [
        pattern.replace("{version}", version),
        pattern.replace("{version}", tag),
    ];
    if let Some(zip) = release
        .assets
        .iter()
        .find(|asset| names.contains(&asset.name))
    {
        let base = format!("{upstream}/releases/download/{tag}");
        let archive = scratch.join("release.zip");
        let sums = scratch.join("SHA256SUMS");
        download(
            client,
            format!("{base}/{}", zip.name),
            DOWNLOAD_LIMIT,
            &archive,
        )?;
        download(client, format!("{base}/SHA256SUMS"), DOWNLOAD_LIMIT, &sums)?;
        checksum(&sums, &zip.name, &archive)?;
        extract::zip(stage, File::open(archive)?)?;
        if has_layout(stage) {
            return Ok(());
        }
        fs::remove_dir_all(stage)?;
        fs::create_dir(stage)?;
        fs::set_permissions(stage, Permissions::from_mode(0o700))?;
    }
    let archive = scratch.join("source.tar.gz");
    download(
        client,
        format!("{upstream}/archive/refs/tags/{tag}.tar.gz"),
        DOWNLOAD_LIMIT,
        &archive,
    )?;
    extract::tar(stage, File::open(archive)?)
}

fn skill_name(text: &str, expected: &str) -> bool {
    let mut lines = text.lines();
    if lines.next() != Some("---") {
        return false;
    }
    let mut found = None;
    for line in lines {
        if line.trim_end() == "---" {
            return found == Some(expected);
        }
        if let Some(name) = line.strip_prefix("name:") {
            if found.is_some() {
                return false;
            }
            let name = name.trim();
            found = Some(
                name.strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .or_else(|| name.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                    .unwrap_or(name),
            );
        }
    }
    false
}

fn validate(stage: &Path, requirements: &Requirement) -> Result<()> {
    if !has_layout(stage) {
        return Err("incomplete EGM package layout".into());
    }
    for required in &requirements.required_files {
        if !stage.join(required).is_file() {
            return Err(format!("missing EGM file {}", required.display()).into());
        }
    }
    let mut found = false;
    for path in fs::read_dir(stage.join("skills"))? {
        let path = path?.path();
        if let Some(name) = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| s.starts_with("egm-"))
        {
            let skill = fs::read_to_string(path.join("SKILL.md"))?;
            if !skill_name(&skill, name) {
                return Err(format!("EGM skill name does not match {name}").into());
            }
            found = true;
        }
    }
    if !found {
        return Err("no EGM skills found".into());
    }
    Ok(())
}

fn pointer(root: &Path, name: &str) -> Result<Option<String>> {
    let tag = match fs::read_link(root.join(name)) {
        Ok(tag) => tag,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let tag = tag
        .to_str()
        .filter(|tag| valid_tag(tag))
        .ok_or("invalid EGM pointer")?;
    if !root.join(tag).symlink_metadata()?.is_dir() {
        return Err("EGM pointer does not refer to a version folder".into());
    }
    Ok(Some(tag.into()))
}

struct Selection {
    current: Option<String>,
    previous: Option<String>,
}

impl Selection {
    fn read(root: &Path) -> Result<Self> {
        Ok(Self {
            current: pointer(root, "current")?,
            previous: pointer(root, "previous")?,
        })
    }

    fn switch(
        &self,
        root: &Path,
        scratch: &Path,
        tag: &str,
        finish: impl FnOnce() -> Result<Lines>,
    ) -> Result<Lines> {
        for (slot, target) in [
            ("next-current", Some(tag)),
            ("next-previous", self.current.as_deref()),
            ("old-current", self.current.as_deref()),
            ("old-previous", self.previous.as_deref()),
        ] {
            if let Some(target) = target {
                symlink(target, scratch.join(slot))?;
            }
        }
        let previous = root.join("previous");
        if self.current.is_some() {
            fs::rename(scratch.join("next-previous"), &previous)?;
        } else if self.previous.is_some() {
            fs::remove_file(&previous)?;
        }
        let current = root.join("current");
        if let Err(error) = fs::rename(scratch.join("next-current"), &current) {
            restore(scratch, &previous, "old-previous", self.previous.is_some())?;
            return Err(error.into());
        }
        match finish() {
            Ok(notices) => Ok(notices),
            Err(error) => {
                restore(scratch, &current, "old-current", self.current.is_some())?;
                restore(scratch, &previous, "old-previous", self.previous.is_some())?;
                Err(error)
            }
        }
    }
}

fn restore(scratch: &Path, path: &Path, old: &str, existed: bool) -> io::Result<()> {
    if existed {
        fs::rename(scratch.join(old), path)
    } else {
        match fs::remove_file(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

fn prune(root: &Path, tag: &str, previous: Option<&str>) -> Result<()> {
    for item in fs::read_dir(root)? {
        let item = item?;
        if let Some(name) = item.file_name().to_str()
            && valid_tag(name)
            && name != tag
            && previous != Some(name)
            && item.file_type()?.is_dir()
        {
            remove_tree(&item.path())?;
        }
    }
    Ok(())
}

fn egm_root(store: &Store) -> Result<PathBuf> {
    let root = store.path.join("egm");
    match fs::create_dir(&root) {
        Ok(()) => {}
        Err(error)
            if error.kind() == ErrorKind::AlreadyExists && root.symlink_metadata()?.is_dir() => {}
        Err(error) => return Err(error.into()),
    }
    Ok(root)
}

// The store lock also protects scratch left by a process killed mid-update.
fn scratch(root: &Path) -> Result<TempDir> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(SCRATCH_PREFIX)
            && entry.file_type()?.is_dir()
        {
            remove_tree(&entry.path())?;
        }
    }
    Ok(tempfile::Builder::new()
        .prefix(SCRATCH_PREFIX)
        .tempdir_in(root)?)
}

fn install_candidate(
    root: &Path,
    scratch: &TempDir,
    stage: &Path,
    previous: &Selection,
    tag: &str,
    finish: impl FnOnce() -> Result<Lines>,
) -> Result<Lines> {
    let destination = root.join(tag);
    let result = (|| {
        match destination.symlink_metadata() {
            Ok(meta) if meta.is_dir() => remove_tree(&destination)?,
            Ok(_) => return Err("EGM tag path must be a folder".into()),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        // macOS can reject a rename of a write-disabled directory.
        // Move the tree first and make it read-only before switching current.
        fs::rename(stage, &destination).map_err(|error| {
            format!(
                "could not move EGM package from {} to {}: {error}",
                stage.display(),
                destination.display()
            )
        })?;
        make_read_only(&destination).map_err(|error| {
            format!(
                "could not make EGM package {} read-only: {error}",
                destination.display()
            )
        })?;
        previous.switch(root, scratch.path(), tag, finish)
    })();
    if !stage.exists() && result.is_err() && pointer(root, "current")?.as_deref() != Some(tag) {
        remove_tree(&destination)?;
    }
    result
}

pub(super) fn update(
    store: &Store,
    pin: Option<&str>,
    reconcile: impl Fn() -> Result<Lines>,
) -> Result<Lines> {
    let mut sources = store.read("sources.json")?;
    let mut record = Record::read(&sources)?;
    let root = egm_root(store)?;
    let former = Selection::read(&root)?;
    record.version.clone_from(&former.current);
    record.previous.clone_from(&former.previous);
    let outcome: Result<Lines> = (|| {
        if pin.is_some() && pin == former.current.as_deref() {
            record.write(store, &mut sources, "up to date".into())?;
            return Ok(vec![]);
        }
        let scratch = scratch(&root)?;
        let (tag, stage) =
            if let Some(tag) = pin.filter(|tag| Some(*tag) == former.previous.as_deref()) {
                (tag.to_owned(), None)
            } else if let Some(candidate) = stage_release(scratch.path(), &former, pin)? {
                candidate
            } else {
                record.write(store, &mut sources, "up to date".into())?;
                return Ok(vec![]);
            };
        let finish = || {
            let notices = reconcile()?;
            record.version = Some(tag.clone());
            record.previous.clone_from(&former.current);
            record.write(store, &mut sources, "installed".into())?;
            Ok(notices)
        };
        let result = if let Some(stage) = stage {
            install_candidate(&root, &scratch, stage.path(), &former, &tag, finish)
        } else {
            former.switch(&root, scratch.path(), &tag, finish)
        };
        let mut notices = result.inspect_err(|_| {
            let _ = reconcile();
        })?;
        if let Err(error) = prune(&root, &tag, former.current.as_deref()) {
            notices.push((
                "warn".into(),
                format!("could not remove older EGM versions: {error}"),
            ));
        }
        Ok(notices)
    })();
    match outcome {
        Ok(notices) => Ok(notices),
        Err(error) => {
            record.version = former.current;
            record.previous = former.previous;
            let result = if error.is::<Offline>() {
                format!("offline {}", chrono::Utc::now().to_rfc3339())
            } else {
                format!("error: {error}")
            };
            record.write(store, &mut sources, result)?;
            Err(error)
        }
    }
}

fn stage_release(
    scratch: &Path,
    former: &Selection,
    pin: Option<&str>,
) -> Result<Option<(String, Option<TempDir>)>> {
    let requirement = serde_json::from_str::<Vec<Requirement>>(REQUIREMENTS)?
        .into_iter()
        .find(|r| r.provider == Provider::Egm)
        .ok_or("missing EGM requirements")?;
    let repository = requirement
        .repository
        .as_deref()
        .ok_or("missing EGM repository")?;
    let pattern = requirement
        .asset_pattern
        .as_deref()
        .ok_or("missing EGM asset pattern")?;
    let (api, upstream) = origins()?;
    let client = check::client(api.starts_with("https://"))?;
    let endpoint = pin.map_or_else(|| "latest".to_owned(), |tag| format!("tags/{tag}"));
    let mut metadata = Vec::new();
    response(
        &client,
        format!("{api}/repos/{repository}/releases/{endpoint}"),
    )?
    .take(RESPONSE_LIMIT + 1)
    .read_to_end(&mut metadata)
    .map_err(body_error)?;
    if metadata.len() as u64 > RESPONSE_LIMIT {
        return Err("EGM release metadata size limit exceeded".into());
    }
    let release: Latest = serde_json::from_slice(&metadata)?;
    let tag = release.tag_name.as_str();
    if !valid_tag(tag) || pin.is_some_and(|pin| pin != tag) {
        return Err("unexpected EGM release tag".into());
    }
    if former.current.as_deref() == Some(tag) {
        return Ok(None);
    }
    if former.previous.as_deref() == Some(tag) {
        return Ok(Some((release.tag_name, None)));
    }
    let stage = tempfile::Builder::new()
        .prefix(SCRATCH_PREFIX)
        .tempdir_in(scratch)?;
    unpack(
        &client,
        &format!("{upstream}/{repository}"),
        &release,
        pattern,
        scratch,
        stage.path(),
    )?;
    validate(stage.path(), &requirement)?;
    Ok(Some((release.tag_name, Some(stage))))
}

pub(super) fn rollback(
    store: &Store,
    config: &Config,
    reconcile: impl Fn() -> Result<Lines>,
) -> Result<Lines> {
    let root = egm_root(store)?;
    let former = Selection::read(&root)?;
    let tag = former
        .previous
        .as_deref()
        .ok_or("no previous EGM release")?;
    let scratch = scratch(&root)?;
    let original: Sources = store.read("sources.json")?;
    let mut sources = original.clone();
    let mut record = Record::read(&sources)?;
    let result = former.switch(&root, scratch.path(), tag, || {
        let mut notices = reconcile()?;
        record.version = Some(tag.into());
        record.previous.clone_from(&former.current);
        record.write(store, &mut sources, "rolled back".into())?;
        if let Err(error) = config.pin_egm(tag) {
            store.write("sources.json", &original)?;
            return Err(error.into());
        }
        notices.push((
            "ok".into(),
            format!(
                "egm pinned to {tag}. Remove skills.pin.egm from {} to resume updates.",
                config.path.display()
            ),
        ));
        Ok(notices)
    });
    if result.is_err() {
        let _ = reconcile();
    }
    result
}
