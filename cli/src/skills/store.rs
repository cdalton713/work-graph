use super::{Provider, Requirement, Result};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, OpenOptions, Permissions},
    io::{self, ErrorKind},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub(super) struct Store {
    pub home: PathBuf,
    pub path: PathBuf,
    root: PathBuf,
}

impl Store {
    pub fn open() -> Result<Self> {
        let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?);
        if !home.is_absolute() {
            return Err("HOME must be absolute".into());
        }
        let root = home.join(".local/share/work-graph");
        Ok(Self {
            home,
            path: root.join("skills"),
            root,
        })
    }

    pub fn release(&self, verify: bool) -> Result<Release> {
        if let Some(version) = option_env!("WG_RELEASE_VERSION") {
            let release = crate::update::skills_release(&self.root, version, verify)?;
            Ok(Release {
                version,
                previous: release.previous,
                commit: Some(release.commit),
                folder: self.root.join("current/skills/work-graph"),
                copy_from: release.folder,
            })
        } else {
            let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../skills/work-graph");
            Ok(Release {
                version: env!("CARGO_PKG_VERSION"),
                previous: None,
                commit: None,
                copy_from: folder.clone(),
                folder,
            })
        }
    }

    pub fn exists(&self) -> Result<bool> {
        match self.path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => Ok(true),
            Ok(_) => Err(format!("{} must be a folder", self.path.display()).into()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub fn locked<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        fs::create_dir_all(&self.root)?;
        let lock_path = self.path.join(".lock");
        loop {
            match fs::create_dir(&self.path) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    if !self.exists()? {
                        continue;
                    }
                }
                Err(error) => return Err(error.into()),
            }
            let lock = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
                .open(&lock_path);
            let lock = match lock {
                Ok(lock) => lock,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let held = lock.metadata()?;
            if !held.is_file() {
                return Err("skills lock must be a regular file".into());
            }
            lock.lock()?;
            // Uninstall renames the store while it holds the lock. A waiter
            // on that old lock must use the lock in the replacement store.
            match lock_path.symlink_metadata() {
                Ok(current) if (current.dev(), current.ino()) == (held.dev(), held.ino()) => {
                    return f();
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub fn remove(&self) -> Result<()> {
        let scratch = tempfile::tempdir_in(&self.root)?;
        let retired = scratch.path().join("skills");
        fs::rename(&self.path, &retired)?;
        Ok(remove_tree(&retired)?)
    }

    pub fn read<T: DeserializeOwned + Default>(&self, name: &str) -> Result<T> {
        match fs::read(self.path.join(name)) {
            Ok(data) => Ok(serde_json::from_slice(&data)
                .map_err(|error| format!("invalid skills {name}: {error}"))?),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(T::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn write(&self, name: &str, value: &impl Serialize) -> Result<()> {
        use std::io::Write;
        let mut temp = tempfile::NamedTempFile::new_in(&self.path)?;
        serde_json::to_writer_pretty(&mut temp, value)?;
        writeln!(temp)?;
        temp.as_file().sync_all()?;
        temp.persist(self.path.join(name))?;
        Ok(())
    }

    pub fn bundle(&self, release: &Release, requirements: &[Requirement]) -> Result<()> {
        let bundles = self.path.join("bundled");
        match fs::create_dir(&bundles) {
            Ok(()) => {}
            Err(error)
                if error.kind() == ErrorKind::AlreadyExists
                    && bundles.symlink_metadata()?.is_dir() => {}
            Err(error) => return Err(error.into()),
        }
        let destination = bundles.join(release.version);
        let bundled = requirements
            .iter()
            .filter(|r| r.provider == Provider::Bundled)
            .collect::<Vec<_>>();
        let replace = match destination.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {
                // A checkout can change without changing the build's version.
                if release.commit.is_some()
                    && bundled
                        .iter()
                        .all(|r| destination.join(&r.name).join("SKILL.md").is_file())
                {
                    fs::set_permissions(&destination, Permissions::from_mode(0o555))?;
                    return Ok(());
                }
                true
            }
            Ok(_) => return Err(format!("{} must be a folder", destination.display()).into()),
            Err(error) if error.kind() == ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        let scratch = tempfile::tempdir_in(&bundles)?;
        let candidate = scratch.path().join("copy");
        let backup = scratch.path().join("backup");
        fs::create_dir(&candidate)?;
        let copy = (|| {
            for skill in bundled {
                let source = skill
                    .path
                    .as_deref()
                    .ok_or("bundled skill path is missing")?;
                let source = release.copy_from.join(source);
                if !source.join("SKILL.bundled.md").is_file() {
                    return Err(format!("missing SKILL.bundled.md in {}", source.display()).into());
                }
                let target = candidate.join(&skill.name);
                copy_tree(&source, &target)?;
                make_read_only(&target)?;
            }
            if replace {
                fs::set_permissions(&destination, Permissions::from_mode(0o700))?;
                if let Err(error) = fs::rename(&destination, &backup) {
                    fs::set_permissions(&destination, Permissions::from_mode(0o555))?;
                    return Err(error.into());
                }
            }
            if let Err(error) = fs::rename(&candidate, &destination) {
                if replace {
                    fs::rename(&backup, &destination)?;
                    fs::set_permissions(&destination, Permissions::from_mode(0o555))?;
                }
                return Err(error.into());
            }
            fs::set_permissions(&destination, Permissions::from_mode(0o555))?;
            Ok(())
        })();
        if copy.is_err() {
            let _ = remove_tree(&candidate);
        }
        if backup.exists() {
            remove_tree(&backup)?;
        }
        copy
    }

    pub fn record_bundle(&self, release: &Release) -> Result<()> {
        let mut sources: BTreeMap<String, Value> = self.read("sources.json")?;
        let former = sources.get("bundled").unwrap_or(&Value::Null);
        let current = former["version"].as_str();
        let previous = release
            .previous
            .as_deref()
            .or(current.filter(|v| *v != release.version))
            .or(former["previous"].as_str())
            .filter(|v| *v != release.version);
        let keep = previous.map(str::to_owned);
        sources.insert(
            "bundled".into(),
            json!({
                "version": release.version,
                "previous": keep,
                "commit": release.commit,
                "last_check": chrono::Utc::now().to_rfc3339(),
                "result": "installed",
            }),
        );
        self.write("sources.json", &sources)?;
        for entry in fs::read_dir(self.path.join("bundled"))? {
            let entry = entry?;
            let name = entry.file_name();
            if entry.file_type()?.is_dir()
                && name != release.version
                && keep.as_deref().is_none_or(|version| name != version)
            {
                remove_tree(&entry.path())?;
            }
        }
        Ok(())
    }
}

pub(super) struct Release {
    pub version: &'static str,
    pub previous: Option<String>,
    pub commit: Option<String>,
    pub folder: PathBuf,
    pub copy_from: PathBuf,
}

fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        let entry_type = entry.file_type()?;
        if entry_type.is_dir() && name != "__pycache__" {
            copy_tree(&entry.path(), &destination.join(name))?;
        } else if entry_type.is_file() {
            let file = if name == "SKILL.bundled.md" {
                destination.join("SKILL.md")
            } else {
                destination.join(name)
            };
            fs::copy(entry.path(), &file)?;
        }
    }
    Ok(())
}

pub(super) fn make_read_only(path: &Path) -> io::Result<()> {
    let metadata = path.symlink_metadata()?;
    let mode = if metadata.is_dir() {
        for child in fs::read_dir(path)? {
            make_read_only(&child?.path())?;
        }
        0o555
    } else if metadata.is_file() {
        0o444
    } else {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "skill tree entries must be regular files or folders",
        ));
    };
    fs::set_permissions(path, Permissions::from_mode(mode))
}

pub(super) fn remove_tree(path: &Path) -> io::Result<()> {
    if path.symlink_metadata()?.is_dir() {
        fs::set_permissions(path, Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(path)? {
            remove_tree(&entry?.path())?;
        }
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reinstall_copies_changes_from_the_source_checkout() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("checkout/skills/work-graph");
        let skill = folder.join("bundled/example");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.bundled.md"), "example skill").unwrap();
        let edited = skill.join("reference.md");
        fs::write(&edited, "initial contents").unwrap();
        let store = Store {
            home: temp.path().join("home"),
            root: temp.path().join("home/work-graph"),
            path: temp.path().join("home/work-graph/skills"),
        };
        let release = Release {
            version: "0.1.0",
            previous: None,
            commit: None,
            copy_from: folder.clone(),
            folder,
        };
        let requirements = [Requirement {
            name: "example".into(),
            provider: Provider::Bundled,
            path: Some("bundled/example".into()),
            agents: vec![],
            claude_plugin: None,
        }];
        let installed = store.path.join("bundled/0.1.0/example/reference.md");
        let install = || {
            store
                .locked(|| store.bundle(&release, &requirements))
                .unwrap()
        };
        install();
        let initial = fs::read_to_string(&installed).unwrap();
        fs::write(&edited, "edited contents").unwrap();
        install();
        let refreshed = fs::read_to_string(installed).unwrap();
        store.locked(|| store.remove()).unwrap();
        assert_eq!(initial, "initial contents");
        assert_eq!(refreshed, "edited contents");
    }
}
