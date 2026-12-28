#![cfg(debug_assertions)]

use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Cursor, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
};

const LATEST: &str = "/repos/google/elephant-goldfish-model/releases/latest";
const UPSTREAM: &str = "/google/elephant-goldfish-model";

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }

    fn command(&self, origin: &str, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wg"));
        command
            .args(args)
            .current_dir(self.0.path())
            .env("HOME", self.0.path())
            .env("WG_CONFIG", self.0.path().join("config.json"))
            .env("PATH", self.0.path())
            .env("WG_UPDATE", "on")
            .env("WG_SKILLS_FIXTURE_URL", origin)
            .env("WG_TELEMETRY", "off");
        command
    }

    fn store(&self) -> PathBuf {
        self.0.path().join(".local/share/work-graph/skills")
    }

    fn config(&self) -> PathBuf {
        self.0.path().join("config.json")
    }

    fn pin(&self, tag: &str) {
        fs::write(
            self.config(),
            json!({"skills": {"pin": {"egm": tag}}}).to_string(),
        )
        .unwrap();
    }

    fn source(&self) -> serde_json::Value {
        serde_json::from_slice::<serde_json::Value>(
            &fs::read(self.store().join("sources.json")).unwrap(),
        )
        .unwrap()["egm"]
            .clone()
    }

    fn assert_current(&self, tag: &str) {
        assert_eq!(
            fs::read_link(self.store().join("egm/current")).unwrap(),
            Path::new(tag)
        );
    }

    fn install_tag(&self, tag: &str) {
        let output = self.tar_update(tag, tarball(FILES));
        assert!(output.status.success(), "{output:?}");
    }

    fn tar_update(&self, tag: &str, archive: Vec<u8>) -> Output {
        self.serve(tar_routes(tag, archive), &["skills", "--update"])
    }

    fn serve(&self, routes: BTreeMap<String, Vec<u8>>, args: &[&str]) -> Output {
        self.serve_with_status("200 OK", routes, args)
    }

    fn serve_with_status(
        &self,
        status: &'static str,
        mut routes: BTreeMap<String, Vec<u8>>,
        args: &[&str],
    ) -> Output {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for mut stream in listener.incoming().map(Result::unwrap) {
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let Some(route) = line.split_whitespace().nth(1).map(str::to_owned) else {
                    break;
                };
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let body = routes
                    .remove(&route)
                    .unwrap_or_else(|| panic!("unexpected {route}"));
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            }
            routes
        });
        let output = self
            .command(&format!("http://{address}"), args)
            .output()
            .unwrap();
        drop(std::net::TcpStream::connect(address).unwrap());
        assert!(server.join().unwrap().is_empty(), "{output:?}");
        output
    }

    fn zip_update(&self, files: &[(&str, &[u8])], bad_checksum: bool, fallback: bool) -> Output {
        let tag = "v2";
        let name = "egm-claude-2.zip";
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (path, contents) in files {
            zip.start_file(
                *path,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
            zip.write_all(contents).unwrap();
        }
        let zip = zip.finish().unwrap().into_inner();
        let digest = if bad_checksum {
            "0".repeat(64)
        } else {
            format!("{:x}", Sha256::digest(&zip))
        };
        let release = json!({"tag_name": tag, "assets": [{"name": name}]});
        let base = format!("{UPSTREAM}/releases/download/{tag}");
        let mut routes = BTreeMap::from([
            (LATEST.into(), release.to_string().into_bytes()),
            (format!("{base}/{name}"), zip),
            (
                format!("{base}/SHA256SUMS"),
                format!("{digest}  {name}\n").into_bytes(),
            ),
        ]);
        if fallback {
            routes.insert(
                format!("{UPSTREAM}/archive/refs/tags/{tag}.tar.gz"),
                tarball(FILES),
            );
        }
        self.serve(routes, &["skills", "--update"])
    }
}

fn tar_routes(tag: &str, archive: Vec<u8>) -> BTreeMap<String, Vec<u8>> {
    let release = json!({"tag_name": tag, "assets": []});
    BTreeMap::from([
        (LATEST.into(), release.to_string().into_bytes()),
        (
            format!("{UPSTREAM}/archive/refs/tags/{tag}.tar.gz"),
            archive,
        ),
    ])
}

fn pinned_routes(tag: &str) -> BTreeMap<String, Vec<u8>> {
    let mut routes = tar_routes(tag, tarball(FILES));
    let release = routes.remove(LATEST).unwrap();
    routes.insert(format!("/repos{UPSTREAM}/releases/tags/{tag}"), release);
    routes
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = self
            .command("http://127.0.0.1:1", &["skills", "--uninstall"])
            .output();
    }
}

const FILES: &[(&str, &[u8])] = &[
    (
        "skills/egm-example/SKILL.md",
        b"---\nname: egm-example\n---\n",
    ),
    ("agents/design_critic.md", b"persona"),
    ("agents/zoom_out.md", b"persona"),
    ("agents/implementation_readiness.md", b"persona"),
    ("agents/codebase_details.md", b"persona"),
    ("agents/comprehension.md", b"persona"),
    (
        "resources/document_standards/zoom-out-standard.md",
        b"standard",
    ),
    (
        "resources/document_standards/implementation-readiness-standard.md",
        b"standard",
    ),
    ("docs/readme.md", b"docs"),
];

fn archive(files: &[(&str, &[u8])], extra: Option<(&str, tar::EntryType)>) -> Vec<u8> {
    let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (path, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(bytes.len() as u64);
        archive
            .append_data(&mut header, Path::new("source").join(path), *bytes)
            .unwrap();
    }
    if let Some((name, kind)) = extra {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_entry_type(kind);
        header.set_size(0);
        header.set_link_name("target").unwrap();
        header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_cksum();
        archive.append(&header, &[][..]).unwrap();
    }
    archive.into_inner().unwrap().finish().unwrap()
}

fn tarball(files: &[(&str, &[u8])]) -> Vec<u8> {
    archive(files, None)
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[test]
fn update_keeps_the_previous_tag() {
    let home = Home::new();
    home.install_tag("v1");
    let response = home.zip_update(FILES, false, false);
    assert!(response.status.success(), "{response:?}");
    let egm = home.store().join("egm");
    home.assert_current("v2");
    assert_eq!(
        fs::read_link(egm.join("previous")).unwrap(),
        Path::new("v1")
    );
    let skill = egm.join("v2/skills/egm-example/SKILL.md");
    assert_eq!(
        fs::metadata(&skill).unwrap().permissions().mode() & 0o777,
        0o444
    );
    assert_eq!(
        fs::metadata(egm.join("v2")).unwrap().permissions().mode() & 0o777,
        0o555
    );
    assert_eq!(
        fs::read_link(home.0.path().join(".agents/skills/egm-example")).unwrap(),
        egm.join("current/skills/egm-example")
    );
}

#[test]
fn update_prunes_and_uninstall_removes_read_only_egm_trees() {
    let home = Home::new();
    let egm = home.store().join("egm");
    for tag in ["v1", "v2", "v3"] {
        home.install_tag(tag);
        assert_eq!(
            fs::metadata(egm.join(tag)).unwrap().permissions().mode() & 0o777,
            0o555
        );
    }
    assert!(!egm.join("v1").exists());
    assert_eq!(
        fs::read_link(egm.join("previous")).unwrap(),
        Path::new("v2")
    );
    home.assert_current("v3");

    let output = home.serve(BTreeMap::new(), &["skills", "--uninstall"]);
    assert!(output.status.success(), "{output:?}");
    assert!(!home.store().exists());
    for folder in [".claude/skills", ".agents/skills"] {
        assert!(
            home.0
                .path()
                .join(folder)
                .join("egm-example")
                .symlink_metadata()
                .is_err()
        );
    }
}

#[test]
fn bad_checksum_preserves_current() {
    let home = Home::new();
    home.install_tag("v1");
    let output = home.zip_update(FILES, true, false);
    assert!(!output.status.success(), "{output:?}");
    home.assert_current("v1");
    assert!(
        home.source()["result"]
            .as_str()
            .unwrap()
            .contains("checksum")
    );
    assert_eq!(fs::read_dir(home.store().join("egm")).unwrap().count(), 2);
}

#[test]
fn zip_without_agents_uses_source_tarball() {
    let home = Home::new();
    let files = FILES
        .iter()
        .copied()
        .filter(|(name, _)| !name.starts_with("agents/"))
        .collect::<Vec<_>>();
    let output = home.zip_update(&files, false, true);
    assert!(output.status.success(), "{output:?}");
    home.assert_current("v2");
    assert!(
        home.store()
            .join("egm/current/agents/design_critic.md")
            .is_file()
    );
}

#[test]
fn tarball_refuses_unsafe_paths_and_links() {
    let home = Home::new();
    home.install_tag("v1");
    for extra in [
        ("source/../escape", tar::EntryType::Regular),
        ("/absolute", tar::EntryType::Regular),
        ("source/link", tar::EntryType::Symlink),
        ("source/link", tar::EntryType::Link),
    ] {
        let output = home.tar_update("v2", archive(FILES, Some(extra)));
        assert!(!output.status.success(), "{extra:?}: {output:?}");
        home.assert_current("v1");
        assert!(!home.store().join("egm/v2").exists());
    }
}

#[test]
fn missing_persona_refuses_the_release() {
    let home = Home::new();
    home.install_tag("v1");
    let output = home.tar_update(
        "v2",
        tarball(&[FILES[..1].to_vec(), FILES[2..].to_vec()].concat()),
    );
    assert!(!output.status.success(), "{output:?}");
    home.assert_current("v1");
    assert!(
        home.source()["result"]
            .as_str()
            .unwrap()
            .contains("agents/design_critic.md")
    );
}

/// An origin that refuses each connection. A port of a closed listener is not safe here: the system can
/// give it to the server of a parallel test, which then answers. Port 1 is never given out for port 0.
fn offline_origin() -> &'static str {
    "http://127.0.0.1:1"
}

#[test]
fn offline_check_records_the_result_and_preserves_current() {
    let home = Home::new();
    home.install_tag("v1");
    let offline = offline_origin();
    let output = home
        .command(offline, &["skills", "--update"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    home.assert_current("v1");
    let source = home.source();
    let result = source["result"]
        .as_str()
        .unwrap()
        .strip_prefix("offline ")
        .unwrap();
    assert!(chrono::DateTime::parse_from_rfc3339(result).is_ok());
    let output = home
        .command(offline, &["update", "status"])
        .output()
        .unwrap();
    assert!(stdout(&output).contains("egm v1: offline"));
}

#[test]
fn offline_first_install_still_copies_the_bundled_skills() {
    let home = Home::new();
    let offline = offline_origin();
    let output = home
        .command(offline, &["skills", "--install"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        home.0
            .path()
            .join(".agents/skills/grilling/SKILL.md")
            .is_file()
    );
    let output = home.command(offline, &["skills"]).output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(stdout(&output).contains("FAIL egm: not installed; run wg skills --install"));
}

#[test]
fn http_404_records_an_http_error_and_preserves_current() {
    let home = Home::new();
    home.install_tag("v1");
    let output = home.serve_with_status(
        "404 Not Found",
        BTreeMap::from([(LATEST.into(), vec![])]),
        &["skills", "--update"],
    );
    assert!(!output.status.success(), "{output:?}");
    home.assert_current("v1");
    let source = home.source();
    let result = source["result"].as_str().unwrap();
    assert!(
        result.starts_with("error: HTTP 404 http://127.0.0.1:"),
        "{result}"
    );
    assert!(result.ends_with(LATEST), "{result}");
}

#[test]
fn configured_pin_stops_the_update() {
    let home = Home::new();
    home.install_tag("v1");
    home.pin("v1");
    let output = home.serve(BTreeMap::new(), &["skills", "--update"]);
    assert!(output.status.success(), "{output:?}");
    home.assert_current("v1");
    assert_eq!(home.source()["result"], "up to date");
    let status = home.serve(BTreeMap::new(), &["skills"]);
    assert!(stdout(&status).contains("ok egm v1: pinned to v1"));
    let status = home.serve(BTreeMap::new(), &["update", "status"]);
    assert!(stdout(&status).contains("egm v1: pinned to v1"));
}

#[test]
fn first_install_downloads_the_pinned_release() {
    let home = Home::new();
    home.pin("v1");
    let output = home.serve(pinned_routes("v1"), &["skills", "--install"]);
    assert!(output.status.success(), "{output:?}");
    home.assert_current("v1");
}

#[test]
fn first_install_prints_each_user_managed_skip_once() {
    let home = Home::new();
    for folder in [".claude", ".agents"] {
        let skill = home.0.path().join(folder).join("skills/grilling");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "my grilling").unwrap();
    }
    home.pin("v1");
    let output = home.serve(pinned_routes("v1"), &["skills", "--install"]);
    assert!(output.status.success(), "{output:?}");
    home.assert_current("v1");
    for agent in ["claude", "codex"] {
        let skip = format!("skip grilling ({agent}): user-managed at ");
        assert_eq!(stdout(&output).matches(&skip).count(), 1, "{output:?}");
    }
}

#[test]
fn a_different_pin_switches_to_the_selected_tag() {
    let home = Home::new();
    home.install_tag("v1");
    home.pin("v2");
    let output = home.serve(pinned_routes("v2"), &["skills", "--update"]);
    assert!(output.status.success(), "{output:?}");
    home.assert_current("v2");
    assert_eq!(
        fs::read_link(home.store().join("egm/previous")).unwrap(),
        Path::new("v1")
    );

    home.pin("v1");
    let output = home.serve(BTreeMap::new(), &["skills", "--update"]);
    assert!(output.status.success(), "{output:?}");
    home.assert_current("v1");
    assert_eq!(
        fs::read_link(home.store().join("egm/previous")).unwrap(),
        Path::new("v2")
    );
}

#[test]
fn invalid_skills_config_is_rejected_before_a_request() {
    let home = Home::new();
    for settings in [
        json!([]),
        json!({"auto_update": "false"}),
        json!({"pin": []}),
        json!({"pin": {"other": "v1"}}),
        json!({"pin": {"egm": "../v1"}}),
    ] {
        fs::write(
            home.0.path().join("config.json"),
            json!({"skills": settings}).to_string(),
        )
        .unwrap();
        let output = home.serve(BTreeMap::new(), &["skills", "--update"]);
        assert!(!output.status.success(), "{settings}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("skills"));
    }
}

#[test]
fn rollback_restores_the_previous_tag_and_pins_it() {
    let home = Home::new();
    home.install_tag("v1");
    home.install_tag("v2");
    let mut config = json!({"human": "Operator", "skills": {"auto_update": false}});
    fs::write(home.config(), config.to_string()).unwrap();
    let output = home.serve(BTreeMap::new(), &["skills", "--rollback", "egm"]);
    assert!(output.status.success(), "{output:?}");
    assert!(stdout(&output).contains("Remove skills.pin.egm"));
    home.assert_current("v1");
    let written: serde_json::Value =
        serde_json::from_slice(&fs::read(home.config()).unwrap()).unwrap();
    config["skills"]["pin"]["egm"] = json!("v1");
    assert_eq!(written, config);
    assert!(home.source().get("pin").is_none());
    let output = home.serve(BTreeMap::new(), &["skills", "--update"]);
    assert!(output.status.success(), "{output:?}");
    home.assert_current("v1");

    config["skills"]["pin"]
        .as_object_mut()
        .unwrap()
        .remove("egm");
    fs::write(home.config(), config.to_string()).unwrap();
    home.install_tag("v3");
    home.assert_current("v3");
}

#[test]
fn rollback_keeps_current_when_it_cannot_write_the_pin() {
    let home = Home::new();
    home.install_tag("v1");
    home.install_tag("v2");
    let former = home.source();
    let missing = home.0.path().join("missing/settings.json");
    std::os::unix::fs::symlink(&missing, home.config()).unwrap();
    let output = home.serve(BTreeMap::new(), &["skills", "--rollback", "egm"]);
    assert!(!output.status.success(), "{output:?}");
    home.assert_current("v2");
    assert_eq!(home.source(), former);
    assert_eq!(fs::read_link(home.config()).unwrap(), missing);
}

#[test]
fn unpin_reuses_the_retained_latest_release_without_a_download() {
    let home = Home::new();
    home.install_tag("v1");
    home.install_tag("v2");
    let output = home.serve(BTreeMap::new(), &["skills", "--rollback", "egm"]);
    assert!(output.status.success(), "{output:?}");
    home.assert_current("v1");
    let status = home.serve(BTreeMap::new(), &["update", "status"]);
    assert!(stdout(&status).contains("egm v1: pinned to v1"));

    let mut config: serde_json::Value =
        serde_json::from_slice(&fs::read(home.config()).unwrap()).unwrap();
    config["skills"]["pin"]
        .as_object_mut()
        .unwrap()
        .remove("egm");
    fs::write(home.config(), config.to_string()).unwrap();
    let status = home.serve(BTreeMap::new(), &["update", "status"]);
    assert!(!stdout(&status).contains("pinned to"));

    let output = home.serve(
        BTreeMap::from([(
            LATEST.into(),
            br#"{"tag_name":"v2","assets":[{"name":"egm-claude-2.zip"}]}"#.to_vec(),
        )]),
        &["skills", "--update"],
    );
    assert!(output.status.success(), "{output:?}");
    home.assert_current("v2");
    assert_eq!(
        fs::read_link(home.store().join("egm/previous")).unwrap(),
        Path::new("v1")
    );
}

#[test]
fn daily_check_respects_config_and_hold() {
    let home = Home::new();
    let config = home.0.path().join("config.json");
    fs::write(&config, r#"{"skills":{"auto_update":false}}"#).unwrap();
    let output = home.serve(BTreeMap::new(), &["--wg-skills-update"]);
    assert!(output.status.success(), "{output:?}");
    let root = home.store().parent().unwrap().to_owned();
    assert!(!root.join("skills-check").exists());
    home.install_tag("v1");
    fs::remove_file(config).unwrap();
    fs::write(root.join("update-hold"), "").unwrap();
    let output = home.serve(BTreeMap::new(), &["--wg-skills-update"]);
    assert!(output.status.success(), "{output:?}");
    assert!(!root.join("skills-check").exists());
    fs::remove_file(root.join("update-hold")).unwrap();
    let output = home.serve(
        BTreeMap::from([(LATEST.into(), br#"{"tag_name":"v1","assets":[]}"#.to_vec())]),
        &["--wg-skills-update"],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(root.join("skills-check").is_file());
    let output = home.serve(BTreeMap::new(), &["--wg-skills-update"]);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn claude_plugin_list_failure_still_reconciles_links() {
    let home = Home::new();
    let claude = home.0.path().join("claude");
    fs::write(&claude, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(claude, fs::Permissions::from_mode(0o755)).unwrap();
    let output = home.serve(tar_routes("v1", tarball(FILES)), &["skills", "--install"]);
    assert!(output.status.success(), "{output:?}");
    home.assert_current("v1");
    assert!(stdout(&output).contains("warn Claude plugins"));
    for folder in [".claude/skills", ".agents/skills"] {
        assert!(
            home.0
                .path()
                .join(folder)
                .join("egm-example/SKILL.md")
                .is_file()
        );
    }
}
