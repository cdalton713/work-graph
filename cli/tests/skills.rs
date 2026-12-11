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
        assert!(status.success(), "{}", String::from_utf8_lossy(&stderr));
        String::from_utf8(stdout).unwrap()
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
fn doctor_checks_only_installed_agents_and_adds_only_a_missing_server() {
    let home = Home::new();
    home.executable("codex", r#"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/codex-calls"
case "$*" in
    "mcp list --json")
        if [ -f "$HOME/mcp-added" ]; then
            printf '%s\n' '[{"name":"tracker","transport":{"url":"https://mcp.linear.app/mcp"}}]'
        else
            printf '%s\n' '[{"name":"linear","transport":{"url":"https://example.invalid/mcp.linear.app"}}]'
        fi
        ;;
    "mcp add linear --url https://mcp.linear.app/mcp") : > "$HOME/mcp-added" ;;
    *) exit 1 ;;
esac
"#);
    let check = home.command().args(["doctor", "--fix"]).output().unwrap();
    let output = String::from_utf8(check.stdout).unwrap();
    assert!(output.contains("ok code-review (codex): wg "), "{output}");
    assert!(output.contains("ok linear mcp (codex): added; run codex mcp login linear to sign in"));
    assert!(!output.contains("(claude)"));
    let calls = home.path("codex-calls");
    assert_eq!(
        fs::read_to_string(&calls).unwrap(),
        "mcp list --json\nmcp add linear --url https://mcp.linear.app/mcp\n"
    );
    let check = home.command().args(["doctor", "--fix"]).output().unwrap();
    let output = String::from_utf8(check.stdout).unwrap();
    assert!(output.contains("ok linear mcp (codex): mcp.linear.app"));
    assert_eq!(fs::read_to_string(calls).unwrap().lines().count(), 3);
}
