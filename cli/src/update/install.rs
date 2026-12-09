//! `wg install`: a release's own `wg` checks its signed files and installs
//! itself into the managed layout that `wg` updates (README "Install from a release").
use super::{
    ARCHIVE, LAYOUT, METADATA, Result, TARGET, Verified, activate, finish_switch, generation,
    generation_version, inspect_generation, read, stable,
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
  --key HEX     release key to check the signature with (default: the key of
                the installed release, or on a first install the key in this
                wg; give the earlier key for a key transition release)
";

enum Parsed {
    Help,
    Run {
        assets: Option<PathBuf>,
        key: Option<String>,
    },
}

/// Read the options of `wg install`. Each option needs one value, and the key
/// must be a valid release key.
fn parse(args: &[OsString]) -> std::result::Result<Parsed, String> {
    let (mut assets, mut key) = (None, None);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Parsed::Help),
            Some("--assets") if assets.is_none() => {
                let dir = rest.next().filter(|d| !d.is_empty());
                assets = Some(PathBuf::from(dir.ok_or("--assets needs a folder")?));
            }
            Some("--key") if key.is_none() => {
                let value = rest
                    .next()
                    .and_then(|k| k.to_str())
                    .ok_or("--key needs a key")?;
                release::public_key(value).map_err(|e| format!("--key: {e}"))?;
                key = Some(value.to_owned());
            }
            _ => return Err("unrecognized arguments".into()),
        }
    }
    Ok(Parsed::Run { assets, key })
}

/// Runs `wg install` when it is the command.
pub fn command(args: &[OsString]) -> Option<ExitCode> {
    if args.first()? != "install" {
        return None;
    }
    let (assets, key) = match parse(&args[1..]) {
        Ok(Parsed::Help) => {
            print!("{USAGE}");
            return Some(ExitCode::SUCCESS);
        }
        Ok(Parsed::Run { assets, key }) => (assets, key),
        Err(error) => {
            eprintln!("{USAGE}wg install: error: {error}");
            return Some(ExitCode::from(2));
        }
    };
    Some(match run(assets, key.as_deref()) {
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
        key,
        embedded,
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
    /// The key from --key, in lowercase hexadecimal.
    key: Option<&'a str>,
    /// The key in this wg, for a first install.
    embedded: &'a str,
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
    let root = home.join(".local/share/work-graph");
    let bin = home.join(".local/bin");
    for dir in LAYOUT {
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
    match fs::read_link(&launcher) {
        Ok(target) if target == managed => {}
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
        }
    }
    finish_switch(&root)?;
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
            if current != dest && stable(version) <= stable(&installed) {
                return Err(format!(
                    "wg {installed} is installed, and {version} is not newer. Use wg update rollback to go back."
                )
                .into());
            }
            Some((current, manifest))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err("the current entry in the managed folder is not a link".into()),
    };
    // The key that checks the release: the one given, the signer that checked
    // this version before, the key of the active release, or for a first
    // install the key in this wg.
    let reinstall = active.as_ref().is_some_and(|(current, _)| *current == dest);
    let signer = match (request.key, &active) {
        (Some(key), _) => key.to_owned(),
        (None, Some(_)) if reinstall => String::from_utf8(read(&root.join(&dest), "signer", 64)?)?,
        (None, Some((_, manifest))) => manifest.public_key.clone(),
        (None, None) => request.embedded.to_owned(),
    };
    let trusted = release::public_key(&signer)?;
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
        if e == "release signature mismatch" && request.key.is_none() && active.is_none() {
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
            signer: &signer,
            manifest: &manifest,
            archive: &archive,
        },
        active.as_ref(),
    )
    .map_err(|e| match e.to_string().as_str() {
        "active key mismatch" => "the installed wg has a different release key. Install a release signed with its key first.".into(),
        _ => e,
    })?;
    link_launcher(&launcher, &managed)?;
    Ok(if reinstall {
        format!("wg {version} is already installed. Checked it again.")
    } else {
        format!("Installed wg {version}.")
    })
}

/// Create the launcher link only where nothing is, so that a file another
/// installer made in the meantime stays. Accept a link to the managed wg.
fn link_launcher(launcher: &Path, managed: &Path) -> Result<()> {
    match std::os::unix::fs::symlink(managed, launcher) {
        Ok(()) => Ok(File::open(launcher.parent().ok_or("no launcher folder")?)?.sync_all()?),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::read_link(launcher).is_ok_and(|target| target == managed) {
                Ok(())
            } else {
                Err(format!(
                    "{} appeared during the install, and it is not a link to the managed wg. Keep it if you still use it, or remove it and run wg install again.",
                    launcher.display()
                )
                .into())
            }
        }
        Err(e) => Err(e.into()),
    }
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
            self.install_as(version, key, &self.key, path)
        }
        /// Install as a wg that embeds `embedded`, with an optional --key.
        fn install_as(
            &self,
            version: &str,
            key: Option<&SigningKey>,
            embedded: &SigningKey,
            path: &str,
        ) -> Result<String> {
            let key = key.map(Self::public);
            install(&Request {
                home: &self.home(),
                assets: &self.assets(version),
                version,
                key: key.as_deref(),
                embedded: &Self::public(embedded),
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
        rejects(&f, "2.0.0", "signature mismatch");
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
        let error = f
            .install_as("2.0.0", None, &next, "")
            .unwrap_err()
            .to_string();
        assert!(error.contains("--key"), "{error}");
        f.install_as("2.0.0", Some(&f.key), &next, "").unwrap();
        assert_eq!(
            fs::read_to_string(f.root().join("current/signer")).unwrap(),
            Fixture::public(&f.key)
        );
        // A reinstall checks with the stored signer, not the key in this wg.
        let message = f.install_as("2.0.0", None, &next, "").unwrap();
        assert!(message.contains("already installed"), "{message}");
    }

    #[test]
    fn an_upgrade_checks_with_the_active_key() {
        let f = Fixture::new();
        f.release("1.0.0");
        f.install("1.0.0").unwrap();
        let next = SigningKey::from_bytes(&[9; 32]);
        f.release_with("2.0.0", &next, &f.key, |_, _| {});
        f.install_as("2.0.0", None, &next, "").unwrap();
        assert_eq!(
            fs::read_to_string(f.root().join("current/signer")).unwrap(),
            Fixture::public(&f.key)
        );
    }

    #[test]
    fn options_need_valid_values() {
        let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        for bad in [
            args(&["--key"]),
            args(&["--key", "not-hex"]),
            args(&["--key", &"A".repeat(64)]),
            args(&["--assets"]),
            args(&["--assets", ""]),
            args(&["--other"]),
        ] {
            assert!(parse(&bad).is_err(), "{bad:?}");
        }
        use std::os::unix::ffi::OsStringExt;
        let invalid = vec![OsString::from("--key"), OsString::from_vec(vec![0xff; 64])];
        assert!(parse(&invalid).is_err());
        let key = Fixture::public(&SigningKey::from_bytes(&[7; 32]));
        let Ok(Parsed::Run {
            assets,
            key: Some(parsed),
        }) = parse(&args(&["--assets", "dir", "--key", &key]))
        else {
            panic!("valid options refused");
        };
        assert_eq!((assets, parsed), (Some(PathBuf::from("dir")), key));
    }

    #[test]
    fn the_launcher_link_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let (launcher, managed) = (dir.path().join("wg"), dir.path().join("current/wg"));
        link_launcher(&launcher, &managed).unwrap();
        assert_eq!(fs::read_link(&launcher).unwrap(), managed);
        link_launcher(&launcher, &managed).unwrap();
        fs::remove_file(&launcher).unwrap();
        // Another installer made the launcher after the first check.
        fs::write(&launcher, "package").unwrap();
        assert!(link_launcher(&launcher, &managed).is_err());
        assert_eq!(fs::read_to_string(&launcher).unwrap(), "package");
        fs::remove_file(&launcher).unwrap();
        std::os::unix::fs::symlink("/opt/other/wg", &launcher).unwrap();
        assert!(link_launcher(&launcher, &managed).is_err());
        assert_eq!(
            fs::read_link(&launcher).unwrap(),
            Path::new("/opt/other/wg")
        );
    }

    /// Install 1.0.0 to 3.0.0, then set the links and the journal of an install
    /// of 3.0.0 over 2.0.0 that stopped with these links.
    fn interrupted(previous: &str, current: &str) -> Fixture {
        let f = Fixture::new();
        for version in ["1.0.0", "2.0.0", "3.0.0"] {
            f.release(version);
            f.install(version).unwrap();
        }
        let root = f.root();
        for (name, version) in [("previous", previous), ("current", current)] {
            fs::remove_file(root.join(name)).unwrap();
            std::os::unix::fs::symlink(generation(version), root.join(name)).unwrap();
        }
        fs::write(
            root.join("update-switch"),
            format!("versions/1.0.0-{TARGET}\nversions/2.0.0-{TARGET}\nversions/3.0.0-{TARGET}\n"),
        )
        .unwrap();
        f
    }

    fn links(f: &Fixture) -> (PathBuf, PathBuf) {
        let link = |name| fs::read_link(f.root().join(name)).unwrap();
        (link("previous"), link("current"))
    }

    #[test]
    fn an_interrupted_switch_keeps_the_rollback_target() {
        // Stopped between the two renames, or before the first.
        for current in ["3.0.0", "2.0.0"] {
            let f = interrupted("1.0.0", current);
            // The next run under the lock (install, update or rollback) finishes it.
            finish_switch(&f.root()).unwrap();
            assert_eq!(links(&f), (generation("2.0.0"), generation("3.0.0")));
            assert!(!f.root().join("update-switch").exists());
            let message = f.install("3.0.0").unwrap();
            assert!(message.contains("already installed"), "{message}");
        }
    }

    #[test]
    fn a_switch_does_not_activate_a_changed_version() {
        let f = interrupted("1.0.0", "2.0.0");
        fs::write(f.root().join(generation("3.0.0")).join(SKILL), "edit").unwrap();
        finish_switch(&f.root()).unwrap();
        assert_eq!(links(&f), (generation("1.0.0"), generation("2.0.0")));
        assert!(!f.root().join("update-switch").exists());
        rejects(&f, "3.0.0", "existing generation modified");
    }

    #[test]
    fn a_stale_switch_keeps_what_an_older_updater_installed() {
        // The install of 3.0.0 stopped before its first rename. Then an
        // updater that does not read the journal installed 4.0.0.
        let f = interrupted("1.0.0", "2.0.0");
        let root = f.root();
        let journal = fs::read(root.join("update-switch")).unwrap();
        fs::remove_file(root.join("update-switch")).unwrap();
        f.release("4.0.0");
        f.install("4.0.0").unwrap();
        fs::write(root.join("update-switch"), journal).unwrap();
        // A retry of 3.0.0 drops the stale journal and does not downgrade.
        let error = f.install("3.0.0").unwrap_err().to_string();
        assert!(error.contains("not newer"), "{error}");
        assert_eq!(links(&f), (generation("2.0.0"), generation("4.0.0")));
        assert!(!root.join("update-switch").exists());
    }
}
