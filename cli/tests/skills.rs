use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Home {
    temp: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        Self {
            temp: tempfile::tempdir().unwrap(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn store(&self, name: &str) -> PathBuf {
        self.path(".local/share/work-graph/skills").join(name)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wg"));
        command
            .env("HOME", self.temp.path())
            .env("PATH", self.path("bin"))
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env("WG_UPDATE", "off")
            .env("WG_TELEMETRY", "off")
            .current_dir(self.temp.path());
        command
    }

    fn wg(&self, args: &[&str]) -> String {
        let Output {
            status,
            stdout,
            stderr,
        } = self.command().args(args).output().unwrap();
        assert!(
            status.success(),
            "{args:?}: {status}\n{}\n{}",
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
        String::from_utf8(stdout).unwrap()
    }

    fn doctor(&self, args: &[&str]) -> String {
        // Use the same loopback HTTPS fixture as the doctor parity tests.
        let out = Command::new("python3")
            .args(["-I", "-c", r#"
import hashlib, json, runpy, subprocess, sys
from pathlib import Path
from unittest.mock import patch

wg, repo, home, *args = sys.argv[1:]
home, repo = Path(home), Path(repo)
fixture = runpy.run_path(str(repo / "tests/cli-parity/services.py"))
config = home / "config.json"
config.write_text(json.dumps({"page_url": "https://page.invalid", "tick_roots": []}))
contract = hashlib.sha256((repo / "skills/work-graph/contract.json").read_bytes()).hexdigest()[:12]

def get(handler):
    handler.reply({"ok": True, "contract": contract})

def post(handler):
    handler.rfile.read(int(handler.headers["Content-Length"]))
    handler.reply({"data": {"viewer": {"id": "me"}}})

with patch.object(fixture["Handler"], "do_GET", get), patch.object(fixture["Handler"], "do_POST", post):
    with fixture["fixture_service"]() as (tls, _):
        env = dict(tls, HOME=str(home), PATH=str(home / "bin"), WG_CONFIG=str(config),
                   ORCA_CLI_COMMAND=str(home / "bin/orca"), WG_LINK="off",
                   WG_UPDATE="off", WG_TELEMETRY="off")
        sys.exit(subprocess.run([wg, "doctor", *args], env=env, cwd=home, timeout=20).returncode)
"#])
            .arg(env!("CARGO_BIN_EXE_wg"))
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
            .arg(self.temp.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "doctor {args:?}: {}\n{}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn link(&self, name: &str, target: &Path) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(target, &path).unwrap();
        path
    }

    fn write(&self, name: &str, data: &str) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path
    }

    fn executable(&self, name: &str, script: &str) {
        let path = self.write(&format!("bin/{name}"), script);
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = self.command().args(["skills", "--uninstall"]).output();
    }
}

#[test]
fn first_install_links_both_agents_and_copies_the_source_checkout() {
    let home = Home::new();
    home.wg(&["skills", "--install"]);
    for folder in [".claude/skills", ".agents/skills"] {
        for name in [
            "code-review",
            "grilling",
            "diagnosing-bugs",
            "resolving-merge-conflicts",
            "gh-close-review-loop",
        ] {
            let link = home.path(folder).join(name);
            let target = fs::read_link(link).unwrap();
            assert!(target.starts_with(home.store("bundled")));
            let source = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../skills/work-graph/bundled")
                .join(name)
                .join("SKILL.bundled.md");
            let skill = target.join("SKILL.md");
            assert_eq!(fs::read(&skill).unwrap(), fs::read(source).unwrap());
            assert!(!target.join("SKILL.bundled.md").exists());
            assert_eq!(
                fs::metadata(&skill).unwrap().permissions().mode() & 0o777,
                0o444
            );
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o555
            );
        }
        assert!(home.path(folder).join("work-graph/SKILL.md").is_file());
    }
    let status = home.wg(&["skills"]);
    for agent in ["claude", "codex"] {
        assert!(status.contains(&format!(
            "warn egm-* ({agent}): not installed; EGM download is not available in this version"
        )));
    }
}

#[test]
fn egm_update_and_rollback_report_that_they_are_unavailable() {
    let home = Home::new();
    let expected = "EGM updates and rollback are not available in this version.\n";
    assert_eq!(home.wg(&["skills", "--update"]), expected);
    assert_eq!(home.wg(&["skills", "--rollback", "egm"]), expected);
}

#[test]
fn entries_in_all_agent_folders_are_user_managed() {
    let home = Home::new();
    let claude = home.write(".claude/skills/code-review/SKILL.md", "my review");
    let agents = home.write(".agents/skills/grilling/SKILL.md", "my grilling");
    let codex = home.write(".codex/skills/diagnosing-bugs/SKILL.md", "my diagnosis");
    let target = home
        .store("bundled")
        .join(env!("CARGO_PKG_VERSION"))
        .join("gh-close-review-loop");
    let hand_link = home.link(".agents/skills/gh-close-review-loop", &target);
    let output = home.wg(&["skills", "--install"]);
    for (name, agent) in [
        ("code-review", "claude"),
        ("grilling", "codex"),
        ("diagnosing-bugs", "codex"),
        ("gh-close-review-loop", "codex"),
    ] {
        assert!(output.contains(&format!("skip {name} ({agent}): user-managed at ")));
    }
    assert!(!home.path(".agents/skills/diagnosing-bugs").exists());
    home.wg(&["skills", "--uninstall"]);
    assert_eq!(fs::read_to_string(claude).unwrap(), "my review");
    assert_eq!(fs::read_to_string(agents).unwrap(), "my grilling");
    assert_eq!(fs::read_to_string(codex).unwrap(), "my diagnosis");
    assert_eq!(fs::read_link(hand_link).unwrap(), target);
}

#[test]
fn adopts_only_the_readme_work_graph_link() {
    let home = Home::new();
    let target = home.path(".local/share/work-graph/current/skills/work-graph");
    let claude = home.link(".claude/skills/work-graph", &target);
    let codex = home.link(".agents/skills/work-graph", &target);
    assert!(
        !home
            .wg(&["skills", "--install"])
            .contains("skip work-graph")
    );
    assert!(claude.join("SKILL.md").is_file());
    assert!(codex.join("SKILL.md").is_file());
    home.wg(&["skills", "--uninstall"]);
    assert!(claude.symlink_metadata().is_err());
    assert!(codex.symlink_metadata().is_err());
}

#[test]
fn install_repairs_a_broken_owned_link() {
    let home = Home::new();
    home.wg(&["skills", "--install"]);
    let link = home.path(".claude/skills/code-review");
    let target = fs::read_link(&link).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_file(target.join("SKILL.md")).unwrap();
    assert!(!link.join("SKILL.md").exists());
    let output = home.wg(&["skills", "--install"]);
    assert!(!output.contains("skip code-review"));
    assert!(link.join("SKILL.md").is_file());
}

#[test]
fn keeps_one_previous_bundle_and_prunes_older_versions() {
    let home = Home::new();
    let previous = home.write(
        ".local/share/work-graph/skills/bundled/0.0.2/code-review/SKILL.md",
        "previous",
    );
    let older = home.write(
        ".local/share/work-graph/skills/bundled/0.0.1/code-review/SKILL.md",
        "older",
    );
    home.write(
        ".local/share/work-graph/skills/sources.json",
        r#"{"bundled":{"version":"0.0.2","previous":"0.0.1"}}"#,
    );
    for _ in 0..2 {
        home.wg(&["skills", "--install"]);
        assert_eq!(fs::read_to_string(&previous).unwrap(), "previous");
        assert!(!older.exists());
    }
}

#[test]
fn enabled_egm_plugin_manages_claude_only_and_obsolete_links_are_removed() {
    let home = Home::new();
    let egm = home.write(
        ".local/share/work-graph/skills/egm/v1/skills/egm-example/SKILL.md",
        "example",
    );
    home.link(
        ".local/share/work-graph/skills/egm/current",
        Path::new("v1"),
    );
    home.wg(&["skills", "--install"]);
    let claude_link = home.path(".claude/skills/egm-example");
    let codex_link = home.path(".agents/skills/egm-example");
    assert!(claude_link.join("SKILL.md").is_file());
    home.executable("claude", r#"#!/bin/sh
case "$*" in
    "plugin list --json") printf '%s\n' '[{"id":"egm@registry","enabled":true,"installPath":"/plugins/egm"}]' ;;
    *) exit 1 ;;
esac
"#);
    let output = home.wg(&["skills", "--install"]);
    assert!(output.contains("skip egm-example (claude): user-managed at /plugins/egm"));
    assert!(claude_link.symlink_metadata().is_err());
    assert!(codex_link.join("SKILL.md").is_file());
    fs::remove_file(egm).unwrap();
    home.wg(&["skills", "--install"]);
    assert!(codex_link.symlink_metadata().is_err());
}

#[test]
fn uninstall_keeps_entries_that_no_longer_match_the_ledger() {
    let home = Home::new();
    home.wg(&["skills", "--install"]);
    let path = ".claude/skills/grilling";
    fs::remove_file(home.path(path)).unwrap();
    let target = home.path("my-grilling");
    let user = home.link(path, &target);
    home.wg(&["skills", "--uninstall"]);
    assert_eq!(fs::read_link(user).unwrap(), target);
    assert!(
        home.path(".agents/skills/grilling")
            .symlink_metadata()
            .is_err()
    );
    assert!(!home.store("").exists());
    home.wg(&["skills", "--uninstall"]);
}

#[test]
fn doctor_checks_codex_servers_without_running_interactive_setup() {
    let home = Home::new();
    for tool in ["gh", "st", "orca"] {
        home.executable(
            tool,
            "#!/bin/sh\nprintf '%s\\n' '{\"ok\":true,\"result\":{}}'\n",
        );
    }
    home.executable(
        "codex",
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/codex-calls"
case "$*" in
    "mcp list --json") IFS= read -r servers < "$HOME/codex-servers"; printf '%s\n' "$servers" ;;
    *) exit 1 ;;
esac
"#,
    );
    home.write(".codex/skills/code-review/SKILL.md", "user skill");
    for (servers, expected) in [
        (
            r#"[{"name":"linear","enabled":true,"transport":{"command":"npx","args":["-y","mcp-remote","https://mcp.linear.app/sse"]}}]"#,
            "ok linear mcp (codex): mcp.linear.app",
        ),
        (
            r#"[{"name":"tracker","transport":{"command":"bridge --endpoint='https://mcp.linear.app/sse'"}}]"#,
            "ok linear mcp (codex): mcp.linear.app",
        ),
        (
            r#"[{"name":"tracker","enabled":false,"transport":{"url":"https://mcp.linear.app/mcp"}}]"#,
            "warn linear mcp (codex): tracker is disabled; set enabled = true",
        ),
        (
            r#"[{"name":"linear","transport":{"url":"https://example.invalid/mcp.linear.app"}}]"#,
            "warn linear mcp (codex): the name linear is already in use",
        ),
        (
            "[]",
            "warn linear mcp (codex): not set up; run codex mcp add linear --url https://mcp.linear.app/mcp",
        ),
    ] {
        home.write("codex-servers", &format!("{servers}\n"));
        let output = home.doctor(&["--fix"]);
        assert!(output.contains(expected), "{output}");
        assert!(output.contains("ok code-review (codex): user-managed"));
        assert!(output.contains(
            "warn egm-* (codex): not installed; EGM download is not available in this version"
        ));
        assert!(!output.contains("(claude)"));
        assert!(
            output
                .lines()
                .all(|line| line.starts_with("ok ") || line.starts_with("warn "))
        );
    }
    let output = home.doctor(&[]);
    assert!(output.contains("codex mcp login linear"));
    assert_eq!(
        fs::read_to_string(home.path("codex-calls")).unwrap(),
        "mcp list --json\n".repeat(6)
    );
}
