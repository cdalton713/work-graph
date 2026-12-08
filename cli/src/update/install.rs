//! `wg install`: a release's own `wg` checks its signed files and installs
//! itself into the managed layout that `wg` updates (README "Install from a release").
use super::{
    ARCHIVE, METADATA, Result, TARGET, Verified, activate, generation, generation_version,
    inspect_generation, read, stable, switch,
};
use crate::release;
use std::{
    env,
    ffi::OsString,
    fs::{self, DirBuilder, File},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "usage: wg install [--assets DIR] [--key HEX]

Check the signed release files and install this wg, its skill and its Orca
plugin under ~/.local/share/work-graph, with the launcher ~/.local/bin/wg.

options:
  --assets DIR  folder with the release's .tar.gz, .json and .sig files
                (default: the folder of this wg)
  --key HEX     release key to check the signature with (default: the key in
                this wg; give the earlier key for a key transition release)
";

/// Runs `wg install` when it is the command.
pub fn command(args: &[OsString]) -> Option<ExitCode> {
    if args.first()? != "install" {
        return None;
    }
    let (mut assets, mut key) = (None, None);
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                print!("{USAGE}");
                return Some(ExitCode::SUCCESS);
            }
            Some("--assets") if assets.is_none() => assets = rest.next().map(PathBuf::from),
            Some("--key") if key.is_none() => key = rest.next().and_then(|k| k.to_str()),
            _ => {
                eprintln!("{USAGE}wg install: error: unrecognized arguments");
                return Some(ExitCode::from(2));
            }
        }
    }
    Some(match run(assets, key) {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("wg install: {error}");
            ExitCode::FAILURE
        }
    })
}

fn run(assets: Option<PathBuf>, key: Option<&str>) -> Result<String> {
    let version = option_env!("WG_RELEASE_VERSION")
        .ok_or("this wg is not a release build. Download a release and run its ./wg install.")?;
    let embedded = option_env!("WG_RELEASE_PUBLIC_KEY").ok_or("no embedded release key")?;
    let exe = env::current_exe()?;
    let assets = match assets {
        Some(dir) => dir,
        None => exe.parent().ok_or("no folder for this wg")?.to_owned(),
    };
    let home = PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?);
    let path = env::var_os("PATH").unwrap_or_default();
    let installed = install(&Request {
        home: &home,
        assets: &assets,
        version,
        key: key.unwrap_or(embedded),
        key_given: key.is_some(),
        path: &path,
        exe: &exe,
    })?;
    let bin = home.join(".local/bin");
    let on_path = env::split_paths(&path).any(|dir| dir == bin);
    let mut message = format!(
        "{installed}\nLauncher: {}\nSkill:    {}",
        bin.join("wg").display(),
        home.join(".local/share/work-graph/current/skills/work-graph")
            .display()
    );
    if !on_path {
        message.push_str("\nPut ~/.local/bin on PATH: export PATH=\"$HOME/.local/bin:$PATH\"");
    }
    Ok(message)
}

struct Request<'a> {
    home: &'a Path,
    assets: &'a Path,
    version: &'a str,
    /// The trusted key, in lowercase hexadecimal.
    key: &'a str,
    key_given: bool,
    /// PATH, searched for another `wg` before the first install.
    path: &'a OsString,
    /// This executable, which may itself be on PATH.
    exe: &'a Path,
}

fn install(request: &Request) -> Result<String> {
    let Request { home, version, .. } = *request;
    if !home.is_absolute() || stable(version).is_none() {
        return Err("HOME must be absolute and the version a stable release".into());
    }
    let trusted = release::public_key(request.key)?;
    let root = home.join(".local/share/work-graph");
    let bin = home.join(".local/bin");
    for dir in [
        ".local",
        ".local/share",
        ".local/share/work-graph",
        ".local/share/work-graph/versions",
        ".local/bin",
    ] {
        let dir = home.join(dir);
        match DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
        if !dir.symlink_metadata()?.is_dir() {
            return Err(format!(
                "{} is not a folder. Keep it, or move it away first.",
                dir.display()
            )
            .into());
        }
    }
    let lock = File::open(&root)?;
    lock.lock()?;
    let launcher = bin.join("wg");
    let managed = root.join("current/wg");
    let link_launcher = match fs::read_link(&launcher) {
        Ok(target) if target == managed => false,
        Ok(target) => {
            return Err(format!(
                "{} links to {}, not to the managed wg. Keep it if you still use it. To switch, save what you need, remove the link, and run wg install again.",
                launcher.display(),
                target.display()
            )
            .into());
        }
        Err(_) if launcher.symlink_metadata().is_ok() => {
            return Err(format!(
                "{} is not a link to the managed wg. Keep it if you still use it. To switch, remove it with the tool that installed it, and run wg install again.",
                launcher.display()
            )
            .into());
        }
        Err(_) => {
            if let Some(other) = other_wg(request.path, request.exe) {
                return Err(format!(
                    "another wg is on PATH: {}. Keep it if you still use it. To switch, remove it with the tool that installed it, and run wg install again.",
                    other.display()
                )
                .into());
            }
            true
        }
    };
    let dest = generation(version);
    let active = match fs::read_link(root.join("current")) {
        Ok(current) => {
            let installed = generation_version(&current)
                .map_err(|_| "the current link does not point at a managed version")?
                .to_owned();
            let manifest = inspect_generation(&root, &current).map_err(|e| {
                format!(
                    "the installed wg {installed} has local changes or is incomplete ({e}). Save your edits outside {}, restore the signed files, and try again.",
                    root.display()
                )
            })?;
            if current != dest {
                if stable(version) <= stable(&installed) {
                    return Err(format!(
                        "wg {installed} is installed, and {version} is not newer. Use wg update rollback to go back."
                    )
                    .into());
                }
                if manifest.public_key != request.key {
                    return Err(format!(
                        "the installed wg {installed} has a different release key. Install a release signed with its key first."
                    )
                    .into());
                }
            }
            Some((current, manifest))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err("the current entry in the managed folder is not a link".into()),
    };
    let prefix = format!("wg-v{version}-{TARGET}");
    let file = |ext: &str, limit| {
        read(request.assets, &format!("{prefix}.{ext}"), limit).map_err(|e| {
            format!(
                "cannot read {prefix}.{ext} in {} ({e}). Download the .tar.gz, .json and .sig files of the release into one folder.",
                request.assets.display()
            )
        })
    };
    let (raw, signature, archive) = (
        file("json", METADATA)?,
        file("sig", 64)?,
        file("tar.gz", ARCHIVE)?,
    );
    let manifest = release::verify_manifest(&trusted, &raw, &signature, version, TARGET).map_err(|e| {
        if e == "release signature mismatch" && !request.key_given {
            "the manifest is not signed with the key in this wg. For a key transition release, give the earlier key with --key (wg --release-key of the earlier wg).".into()
        } else {
            e.to_string()
        }
    })?;
    activate(
        &root,
        &Verified {
            raw: &raw,
            signature: &signature,
            signer: request.key,
            manifest: &manifest,
            archive: &archive,
        },
        active.as_ref(),
    )?;
    if link_launcher {
        let scratch = tempfile::Builder::new()
            .prefix(".wg-install-")
            .tempdir_in(&bin)?;
        switch(&bin, scratch.path(), "wg", &managed)?;
    }
    Ok(match &active {
        Some((current, _)) if *current == dest => {
            format!("wg {version} is already installed. Checked it again.")
        }
        _ => format!("Installed wg {version}."),
    })
}

/// An executable `wg` on PATH other than this one.
fn other_wg(path: &OsString, exe: &Path) -> Option<PathBuf> {
    let me = exe.canonicalize().ok();
    env::split_paths(path).map(|dir| dir.join("wg")).find(|wg| {
        wg.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            && wg.canonicalize().ok() != me
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;

    const SKILL: &str = "skills/work-graph/SKILL.md";
    const PLUGIN: &str = "orca-plugin/orca-plugin.json";
    type Members = Vec<(String, u32, Vec<u8>)>;
    type Digests = BTreeMap<String, String>;
    type Damage = fn(&mut Members, &mut Digests);

    /// Replace text in the fixture binary and record its new digest, as a
    /// release of a wrong binary would.
    fn rebuild(members: &mut Members, files: &mut Digests, from: &str, to: &str) {
        let script = String::from_utf8(members[0].2.clone()).unwrap();
        members[0].2 = script.replace(from, to).into_bytes();
        files.insert("wg".into(), format!("{:x}", Sha256::digest(&members[0].2)));
    }

    struct Fixture {
        temp: tempfile::TempDir,
        key: SigningKey,
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            fs::create_dir(temp.path().join("home")).unwrap();
            Fixture {
                temp,
                key: SigningKey::from_bytes(&[7; 32]),
            }
        }
        fn home(&self) -> PathBuf {
            self.temp.path().join("home")
        }
        fn root(&self) -> PathBuf {
            self.home().join(".local/share/work-graph")
        }
        fn public(key: &SigningKey) -> String {
            hex(key.verifying_key().as_bytes())
        }
        fn assets(&self, version: &str) -> PathBuf {
            self.temp.path().join(format!("assets-{version}"))
        }

        /// Write the three assets of a release whose binary embeds `embedded`
        /// and whose manifest `signer` signs. `change` can alter the archive
        /// members and the digests that the manifest records.
        fn release_with(
            &self,
            version: &str,
            embedded: &SigningKey,
            signer: &SigningKey,
            change: impl FnOnce(&mut Members, &mut Digests),
        ) {
            let script = format!(
                "#!/bin/sh\ncase $1 in --version) echo 'wg {version} {TARGET}';; --release-key) echo {};; esac\n",
                Self::public(embedded)
            );
            let mut members = vec![
                ("wg".to_owned(), 0o755, script.into_bytes()),
                (
                    SKILL.to_owned(),
                    0o644,
                    format!("skill {version}").into_bytes(),
                ),
                (PLUGIN.to_owned(), 0o644, b"{}".to_vec()),
            ];
            let mut files: BTreeMap<_, _> = members
                .iter()
                .map(|(name, _, data)| (name.clone(), format!("{:x}", Sha256::digest(data))))
                .collect();
            change(&mut members, &mut files);
            let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
                Vec::new(),
                flate2::Compression::fast(),
            ));
            for (name, mode, data) in &members {
                let mut header = tar::Header::new_gnu();
                header.set_mode(*mode);
                header.set_size(data.len() as u64);
                tar.append_data(&mut header, name, data.as_slice()).unwrap();
            }
            let archive = tar.into_inner().unwrap().finish().unwrap();
            let manifest = serde_json::json!({
                "commit": "a".repeat(40),
                "files": files,
                "public_key": Self::public(embedded),
                "schema": 1,
                "sha256": format!("{:x}", Sha256::digest(&archive)),
                "target": TARGET,
                "version": version,
            });
            let raw = format!("{}\n", serde_json::to_string_pretty(&manifest).unwrap());
            let dir = self.assets(version);
            fs::create_dir_all(&dir).unwrap();
            let prefix = |ext: &str| dir.join(format!("wg-v{version}-{TARGET}.{ext}"));
            fs::write(prefix("tar.gz"), archive).unwrap();
            fs::write(prefix("json"), &raw).unwrap();
            fs::write(prefix("sig"), signer.sign(raw.as_bytes()).to_bytes()).unwrap();
        }
        fn release(&self, version: &str) {
            self.release_with(version, &self.key, &self.key, |_, _| {});
        }

        fn install_with(
            &self,
            version: &str,
            key: Option<&SigningKey>,
            path: &str,
        ) -> Result<String> {
            let key_hex = Self::public(key.unwrap_or(&self.key));
            install(&Request {
                home: &self.home(),
                assets: &self.assets(version),
                version,
                key: &key_hex,
                key_given: key.is_some(),
                path: &OsString::from(path),
                exe: Path::new("/nonexistent/wg"),
            })
        }
        fn install(&self, version: &str) -> Result<String> {
            self.install_with(version, None, "")
        }

        /// Names, modes, bytes and link targets under home, without following links.
        fn snapshot(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
            let mut out = BTreeMap::new();
            let mut pending = vec![self.home()];
            while let Some(dir) = pending.pop() {
                for entry in fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    // The record of the last scratch folder changes with each run.
                    if path.ends_with("update-work") {
                        continue;
                    }
                    let meta = path.symlink_metadata().unwrap();
                    let data = if meta.is_symlink() {
                        fs::read_link(&path)
                            .unwrap()
                            .into_os_string()
                            .into_encoded_bytes()
                    } else if meta.is_dir() {
                        pending.push(path.clone());
                        Vec::new()
                    } else {
                        fs::read(&path).unwrap()
                    };
                    out.insert(path, (meta.permissions().mode(), data));
                }
            }
            out
        }
    }

    fn generation(version: &str) -> PathBuf {
        PathBuf::from(format!("versions/{version}-{TARGET}"))
    }

    fn rejects(f: &Fixture, version: &str, reason: &str) {
        let before = f.snapshot();
        let error = f.install(version).unwrap_err().to_string();
        assert!(error.contains(reason), "{error:?} lacks {reason:?}");
        assert_eq!(before, f.snapshot(), "a refused install changed files");
    }

    #[test]
    fn installs_reinstalls_and_upgrades() {
        let f = Fixture::new();
        f.release("1.0.0");
        assert_eq!(f.install("1.0.0").unwrap(), "Installed wg 1.0.0.");
        let root = f.root();
        let launcher = f.home().join(".local/bin/wg");
        assert_eq!(fs::read_link(&launcher).unwrap(), root.join("current/wg"));
        assert_eq!(
            fs::read_link(root.join("current")).unwrap(),
            generation("1.0.0")
        );
        assert_eq!(
            fs::read_to_string(root.join("current/signer")).unwrap(),
            Fixture::public(&f.key)
        );
        assert_eq!(
            fs::read_to_string(root.join("current").join(SKILL)).unwrap(),
            "skill 1.0.0"
        );
        // The updater accepts the layout that the installer builds.
        inspect_generation(&root, &generation("1.0.0")).unwrap();

        let before = f.snapshot();
        assert!(f.install("1.0.0").unwrap().contains("already installed"));
        assert_eq!(before, f.snapshot());

        f.release("2.0.0");
        assert_eq!(f.install("2.0.0").unwrap(), "Installed wg 2.0.0.");
        assert_eq!(
            fs::read_link(root.join("current")).unwrap(),
            generation("2.0.0")
        );
        assert_eq!(
            fs::read_link(root.join("previous")).unwrap(),
            generation("1.0.0")
        );
        // Edits in an inactive version stay, and do not stop a later install.
        let old = root.join(generation("1.0.0")).join(SKILL);
        fs::write(&old, "inactive edit").unwrap();
        f.release("3.0.0");
        f.install("3.0.0").unwrap();
        assert_eq!(fs::read_to_string(old).unwrap(), "inactive edit");
        assert_eq!(
            fs::read_link(root.join("previous")).unwrap(),
            generation("2.0.0")
        );
        rejects(&f, "2.0.0", "not newer");
    }

    #[test]
    fn refuses_damaged_releases_without_changes() {
        let damage: [(&str, Damage); 9] = [
            ("extra member", |m, _| {
                m.push(("orca-plugin/extra".into(), 0o644, b"x".to_vec()))
            }),
            ("duplicate", |m, _| m.push(m[1].clone())),
            ("missing", |m, _| m.truncate(2)),
            ("member bytes", |m, _| m[1].2 = b"changed".to_vec()),
            ("resource mode", |m, _| m[1].1 = 0o666),
            ("binary mode", |m, _| m[0].1 = 0o644),
            ("member digest", |_, f| {
                f.insert(SKILL.into(), "0".repeat(64));
            }),
            ("binary version", |m, f| {
                rebuild(m, f, "wg 2.0.0", "wg 3.0.0")
            }),
            ("binary key", |m, f| {
                rebuild(m, f, "--release-key) echo ", "--release-key) echo 0")
            }),
        ];
        for (name, change) in damage {
            let f = Fixture::new();
            f.release("1.0.0");
            f.install("1.0.0").unwrap();
            f.release_with("2.0.0", &f.key, &f.key, change);
            let before = f.snapshot();
            assert!(f.install("2.0.0").is_err(), "{name} was accepted");
            assert_eq!(before, f.snapshot(), "{name} changed files");
        }
        let f = Fixture::new();
        f.release("1.0.0");
        f.install("1.0.0").unwrap();
        f.release("2.0.0");
        let sig = f.assets("2.0.0").join(format!("wg-v2.0.0-{TARGET}.sig"));
        fs::write(&sig, [0; 64]).unwrap();
        rejects(&f, "2.0.0", "not signed with the key");
        fs::remove_file(sig).unwrap();
        rejects(&f, "2.0.0", "Download the .tar.gz, .json and .sig files");
    }

    #[test]
    fn preserves_what_it_does_not_own() {
        let setup = || {
            let f = Fixture::new();
            f.release("1.0.0");
            f.install("1.0.0").unwrap();
            f.release("2.0.0");
            f
        };
        let f = setup();
        fs::write(f.root().join("current").join(SKILL), "user edit").unwrap();
        rejects(&f, "2.0.0", "local changes");

        let f = setup();
        let launcher = f.home().join(".local/bin/wg");
        fs::remove_file(&launcher).unwrap();
        fs::write(&launcher, "user launcher").unwrap();
        rejects(&f, "2.0.0", "is not a link to the managed wg");

        let f = setup();
        fs::remove_file(launcher_of(&f)).unwrap();
        std::os::unix::fs::symlink("/opt/checkout/wg.py", launcher_of(&f)).unwrap();
        rejects(&f, "2.0.0", "links to /opt/checkout/wg.py");

        let f = setup();
        let root = f.root();
        fs::rename(&root, f.home().join("saved")).unwrap();
        std::os::unix::fs::symlink(f.home().join("saved"), &root).unwrap();
        rejects(&f, "2.0.0", "is not a folder");

        // A release with a new key installs only on a fresh layout.
        let f = setup();
        let other = SigningKey::from_bytes(&[9; 32]);
        f.release_with("2.0.0", &other, &other, |_, _| {});
        let before = f.snapshot();
        let error = f
            .install_with("2.0.0", Some(&other), "")
            .unwrap_err()
            .to_string();
        assert!(error.contains("different release key"), "{error}");
        assert_eq!(before, f.snapshot());
    }

    fn launcher_of(f: &Fixture) -> PathBuf {
        f.home().join(".local/bin/wg")
    }

    #[test]
    fn refuses_another_wg_on_path() {
        let f = Fixture::new();
        f.release("1.0.0");
        let package = f.temp.path().join("package");
        fs::create_dir(&package).unwrap();
        fs::write(package.join("wg"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(package.join("wg"), fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("/usr/bin:{}", package.display());
        let error = f
            .install_with("1.0.0", None, &path)
            .unwrap_err()
            .to_string();
        assert!(error.contains("another wg is on PATH"), "{error}");
        assert!(fs::read_link(launcher_of(&f)).is_err());
    }

    #[test]
    fn a_key_transition_release_needs_the_earlier_key() {
        let f = Fixture::new();
        let next = SigningKey::from_bytes(&[9; 32]);
        // Signed by the earlier key, with the next key embedded.
        f.release_with("2.0.0", &next, &f.key, |_, _| {});
        let key_hex = Fixture::public(&next);
        let error = install(&Request {
            home: &f.home(),
            assets: &f.assets("2.0.0"),
            version: "2.0.0",
            key: &key_hex,
            key_given: false,
            path: &OsString::new(),
            exe: Path::new("/nonexistent/wg"),
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("--key"), "{error}");
        f.install_with("2.0.0", Some(&f.key), "").unwrap();
        assert_eq!(
            fs::read_to_string(f.root().join("current/signer")).unwrap(),
            Fixture::public(&f.key)
        );
    }
}
