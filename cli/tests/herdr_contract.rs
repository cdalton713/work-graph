use chrono::{Duration, Utc};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use wg::{
    automation::precheck::{Decision, wake},
    host::{HOSTS, Outcome, Scope, WorkspaceParent, WorkspaceRequest, for_row},
};

#[test]
fn herdr_runs_a_worker_on_another_machine() {
    herdr_remote("sequence");
}

#[test]
fn a_lost_start_reply_starts_no_finished_remote_worker_again() {
    herdr_remote("lost_start_reply");
}

#[test]
fn an_unreadable_remote_outbox_is_an_error_and_not_empty() {
    herdr_remote("unreadable_outbox");
}

#[test]
fn a_closed_job_never_reaches_or_wakes_a_remote_worker() {
    herdr_remote("cancelled_jobs");
}

#[test]
fn a_remote_worker_gets_no_new_work_before_its_machine_confirms_the_close() {
    herdr_remote("closed_offline");
}

#[test]
fn a_remote_worker_whose_name_herdr_dropped_still_runs() {
    herdr_remote("dropped_name");
}

#[test]
fn another_agent_in_the_pane_of_a_worker_is_not_the_worker() {
    herdr_remote("replaced_worker");
    herdr_remote("replaced_worker_here");
}

#[test]
fn a_worker_of_an_older_release_stays_the_only_worker() {
    herdr_remote("older_worker");
    herdr_remote("older_worker_here");
}

#[test]
fn a_new_worker_starts_only_after_the_worker_of_an_older_release_ended() {
    herdr_remote("older_worker_stop");
    herdr_remote("older_worker_stop_here");
}

#[test]
fn a_dispatch_after_a_lost_reply_sends_the_first_prompt_one_time() {
    herdr_remote("lost_first_prompt");
    herdr_remote("lost_first_prompt_here");
}

#[test]
fn a_worker_whose_name_herdr_dropped_stops() {
    herdr_remote("stop_nameless");
    herdr_remote("stop_nameless_here");
}

#[test]
fn a_claude_worker_on_another_machine_stops() {
    herdr_remote("stop_claude");
}

#[test]
fn a_remote_close_needs_no_active_coordinator() {
    herdr_remote("close_without_coordinator");
}

#[test]
fn a_close_says_that_the_remote_worker_had_read_the_job() {
    herdr_remote("read_before_close");
}

#[test]
fn a_job_closed_before_the_read_never_reaches_or_wakes_a_remote_worker() {
    herdr_remote("closed_unread");
}

#[test]
fn a_late_import_closes_only_the_jobs_that_it_names() {
    herdr_remote("late_import");
}

#[test]
fn a_path_or_state_saved_during_a_remote_call_stays_and_stops_the_start() {
    herdr_remote("reserved_row");
}

#[test]
fn a_lost_dispatch_keeps_the_shared_claim_of_the_other_one() {
    herdr_remote("overlapping_dispatch");
}

#[test]
fn a_restarted_remote_worker_gets_the_exact_spec_of_its_job() {
    herdr_remote("restart_spec");
}

#[test]
fn a_remote_worktree_needs_the_base_that_origin_has_now() {
    herdr_remote("base_checks");
}

#[test]
fn two_versions_of_wg_prepare_no_remote_worker_together() {
    herdr_remote("other_version");
}

#[test]
fn a_retry_finds_one_slow_remote_preparation_through_a_link() {
    herdr_remote("one_preparation");
}

#[test]
fn a_missing_remote_worktree_keeps_no_prompt_from_another_worker() {
    herdr_remote("missing_worktree");
}

fn herdr_remote(part: &str) {
    run_fixture("herdr_remote.py", &[part]);
}

#[test]
fn an_unreadable_local_result_blocks_a_herdr_restart() {
    herdr_workers("unreadable_result");
}

#[test]
fn a_closed_herdr_follow_up_never_reaches_the_worker() {
    herdr_workers("closed_follow_up");
}

#[test]
fn a_row_changed_during_a_local_restart_lookup_stays_and_stops_the_restart() {
    herdr_workers("changed_restart");
}

#[test]
fn the_documented_downgrade_steps_close_all_herdr_work() {
    herdr_workers("downgrade_steps");
}

fn herdr_workers(part: &str) {
    run_fixture("herdr_workers.py", &[part]);
}

fn run_fixture(name: &str, args: &[&str]) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/cli-parity")
        .join(name);
    let output = Command::new("python3")
        .args(["-IB"])
        .arg(script)
        .arg(env!("CARGO_BIN_EXE_wg"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn herdr_recovers_worker_jobs_after_a_session_restart() {
    herdr_workers("session_restart");
}

#[test]
fn herdr_adopts_a_job_that_finished_before_its_start_was_saved() {
    herdr_workers("adopted_jobs");
}

#[test]
fn herdr_adopts_a_job_that_finishes_while_a_resume_looks_for_its_agent() {
    herdr_workers("finish_during_claim");
}

#[test]
fn herdr_keeps_the_agent_of_an_interrupted_restart() {
    herdr_workers("interrupted_restart_lives");
}

#[test]
fn herdr_does_not_start_a_finished_restart_again() {
    herdr_workers("finished_restart");
}

#[test]
fn herdr_refuses_the_result_of_a_replaced_job() {
    herdr_workers("replaced_result");
}

#[test]
fn herdr_finishes_the_message_that_prompted_an_adopted_claim() {
    herdr_workers("prompted_claim");
}

#[test]
fn herdr_finishes_the_receipt_of_a_finished_job() {
    herdr_workers("claim_receipt");
}

#[test]
fn herdr_settles_only_the_current_job_without_mail() {
    herdr_workers("done_without_mail");
}

#[test]
fn herdr_keeps_a_result_from_a_claim() {
    herdr_workers("result_as_claim");
}

#[test]
fn herdr_adopts_a_finished_job_from_a_changed_tab() {
    herdr_workers("split_tab");
}

#[test]
fn herdr_repeats_the_open_steps_of_a_prompted_claim() {
    herdr_workers("repeated_claim");
}

#[test]
fn herdr_does_not_start_a_finished_first_job_again() {
    herdr_workers("first_start");
}

#[test]
fn herdr_can_store_an_agent_binding_before_the_tab_exists() {
    let host = for_row(&json!({"host": "herdr"})).expect("registered herdr host");
    let worker = Regex::new(r"^wg-[a-f0-9]{12}$").unwrap();
    let name = host.agent_name("worker", "");
    assert!(worker.is_match(&name));
    assert_ne!(name, host.agent_name("worker", ""));
    for (role, pattern) in [
        ("coordinator", r"^wgc-[a-f0-9]{10}$"),
        ("status", r"^wgs-[a-f0-9]{10}$"),
    ] {
        let seed = "/example/path with spaces";
        let name = host.agent_name(role, seed);
        assert!(Regex::new(pattern).unwrap().is_match(&name));
        assert_eq!(host.agent_name(role, seed), name);
    }
    let row = json!({
        "herdr_session": "fixture", "herdr_machine": null, "agent_name": name,
        "workspace": null, "tab": null, "pane": null, "step": "claim"
    });
    let entry = HOSTS.iter().find(|entry| entry.name == "herdr").unwrap();
    let binding = (entry.row_binding)(&row).expect("binding before pane assignment");
    assert_eq!(binding["host"], "herdr");
    assert_eq!(binding["agent_name"], row["agent_name"]);
    assert_eq!(binding["herdr_session"], "fixture");
    assert!(binding["pane"].is_null());
}

struct Fixture {
    home: tempfile::TempDir,
}

/// Fail when the marker under the real HOME lists a plan in the temporary directory. Every test
/// effort lives there, and the herdr sender of this machine reads each listed plan. The live sender
/// rewrites the marker, so the check looks for test plans rather than comparing bytes. A plan left
/// by any test binary stays in the marker, so a later check (in this run or the next one) fails.
fn assert_real_marker_has_no_test_plans() {
    let Some(home) = env::var_os("HOME") else {
        return;
    };
    let Ok(bytes) = fs::read(Path::new(&home).join(".local/state/work-graph/hosts.json")) else {
        return;
    };
    let marker: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    let temp = env::temp_dir().canonicalize().unwrap();
    let leaked: Vec<&str> = marker["hosts"]
        .as_object()
        .into_iter()
        .flat_map(|hosts| hosts.values())
        .flat_map(|host| host["plans"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .filter(|plan| Path::new(plan).starts_with(&temp))
        .collect();
    assert!(
        leaked.is_empty(),
        "the real hosts.json lists test plans: {leaked:?}; remove them from its plans lists"
    );
}

#[test]
fn the_real_hosts_json_lists_no_test_plans() {
    assert_real_marker_has_no_test_plans();
}

/// Each fixture runs `wg` with its own HOME; check that nothing reached the real one.
impl Drop for Fixture {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert_real_marker_has_no_test_plans();
        }
    }
}

fn write_executable(path: &Path, contents: &[u8]) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let replayer =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fakes/herdr/0.9.5/replay.py");
        write_executable(
            &dir.join("herdr"),
            format!("#!/bin/sh\nexec python3 '{}' \"$@\"\n", replayer.display()).as_bytes(),
        );
        write_executable(
            &dir.join("orca"),
            b"#!/bin/sh\nprintf '%s' '{\"result\":{\"agents\":[]}}'\n",
        );
        write_executable(
            &dir.join("ssh"),
            b"#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$HOME/ssh-call\"\n",
        );
        Self { home }
    }

    fn command(&self, scenario: &str, test: &str, worktree: &Path) -> Command {
        let mut command = self.command_for(&env::current_exe().unwrap(), scenario, worktree);
        command.args(["--exact", test, "--nocapture"]);
        command
    }

    fn command_for(&self, program: &Path, scenario: &str, worktree: &Path) -> Command {
        let dir = self.home.path();
        let mut command = Command::new(program);
        let path = env::join_paths(
            std::iter::once(dir.to_path_buf())
                .chain(env::split_paths(&env::var_os("PATH").unwrap())),
        )
        .unwrap();
        command
            .env("HERDR_FIXTURE", scenario)
            .env("HOME", dir)
            .env("PATH", path)
            .env("HERDR_CLI_COMMAND", dir.join("herdr"))
            .env("ORCA_CLI_COMMAND", dir.join("orca"))
            .env("CLAUDE_CONFIG_DIR", dir)
            .env("WG_CONFIG", dir.join("config.json"))
            .env("FIXTURE_WORKTREE", worktree)
            .env_remove("HERDR_ENV")
            .env("HERDR_SESSION", "wg-fixture");
        command
    }

    fn run(&self, scenario: &str, test: &str, worktree: &Path) -> String {
        let output = self.command(scenario, test, worktree).output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{scenario}\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        stdout.into_owned()
    }

    fn calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.home.path().join("fixture-calls.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(cwd)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn linked_core(root: &Path, core: &Path) -> PathBuf {
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["commit", "--allow-empty", "-m", "main"]);
    git(
        &repo,
        &["worktree", "add", "-b", "core", core.to_str().unwrap()],
    );
    git(core, &["commit", "--allow-empty", "-m", "core"]);
    repo
}

#[test]
fn herdr_creates_worktrees_from_linked_core_and_lane_parents() {
    let fixture = Fixture::new();
    let root = fixture.home.path().canonicalize().unwrap();
    let core = root.join("efforts/core");
    let repo = linked_core(&root, &core);
    fixture.run("worktree-parents", "herdr_workspace_fixture", &core);
    let lane = root.join("efforts/lane");
    let child = root.join("efforts/child");
    assert_eq!(
        git(&lane, &["rev-parse", "HEAD"]),
        git(&core, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        git(&child, &["rev-parse", "HEAD"]),
        git(&lane, &["rev-parse", "HEAD"])
    );
    assert!(
        fixture
            .calls()
            .iter()
            .filter(|args| args[2..4] == ["worktree", "create"])
            .all(|args| args[4] == "--cwd" && Path::new(&args[5]) == repo)
    );
}

#[test]
fn herdr_health_install_creates_a_sibling_of_the_linked_core_at_its_head() {
    let fixture = Fixture::new();
    let root = fixture.home.path().canonicalize().unwrap();
    let efforts = root.join("efforts");
    let core = efforts.join("sample-core");
    linked_core(&root, &core);
    fs::create_dir(core.join(".wg")).unwrap();
    fs::write(
        core.join(".wg/plan.json"),
        r#"{"effort":{"name":"Sample","team":"EX"}}"#,
    )
    .unwrap();
    fs::write(core.join(".wg/keymap.json"), "{}").unwrap();
    let config = root.join("config.json");
    fs::write(&config, json!({"tick_roots": [efforts]}).to_string()).unwrap();
    let output = fixture
        .command_for(
            Path::new(env!("CARGO_BIN_EXE_wg")),
            "worktree-health",
            &core,
        )
        .env("WG_CONFIG", config)
        .env("HERDR_ENV", "1")
        .env_remove("ORCA_AGENT_SESSION_ID")
        .args(["health", core.to_str().unwrap(), "--install"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let health = efforts.join("sample-health");
    assert_eq!(
        git(&health, &["rev-parse", "HEAD"]),
        git(&core, &["rev-parse", "HEAD"])
    );
    // `load_keymap` records hosted plans under the HOME of this test process, which is the real one.
    let keymap: Value =
        serde_json::from_slice(&fs::read(core.join(".wg/keymap.json")).unwrap()).unwrap();
    assert_eq!(keymap["run"]["effort"]["health_worktree"], json!(health));
}

#[test]
fn herdr_workspace_fixture() {
    if env::var("HERDR_FIXTURE").as_deref() != Ok("worktree-parents") {
        return;
    }
    let core = PathBuf::from(env::var_os("FIXTURE_WORKTREE").unwrap());
    let host = for_row(&json!({"host": "herdr"})).unwrap();
    let lane = host
        .create_workspace(&WorkspaceRequest {
            name: "lane",
            branch: "lane",
            base: "HEAD",
            parent: WorkspaceParent::Core {
                repo: &core,
                selector: "",
            },
            setup: "skip",
        })
        .into_result()
        .unwrap();
    let child = host
        .create_workspace(&WorkspaceRequest {
            name: "child",
            branch: "child",
            base: "lane",
            parent: WorkspaceParent::Child(&lane.details),
            setup: "skip",
        })
        .into_result()
        .unwrap();
    assert_eq!(child.details["parentWorktreeId"], lane.details["id"]);
}

#[test]
fn herdr_starts_codex_with_trust_and_updates_disabled_in_a_plain_folder() {
    let fixture = Fixture::new();
    let worktree = fixture.home.path().canonicalize().unwrap();
    fixture.run("codex-folder", "herdr_start_fixture", &worktree);

    let calls = fixture.calls();
    let call = calls
        .iter()
        .find(|args| args[2..4] == ["agent", "start"])
        .unwrap();
    let separator = call.iter().position(|arg| arg == "--").unwrap();
    let trust = format!(
        r#"projects={{{}={{trust_level="trusted"}}}}"#,
        json!(worktree)
    );
    assert_eq!(
        call[separator + 1..],
        [
            "-c",
            trust.as_str(),
            "-c",
            "check_for_update_on_startup=false",
        ]
    );
}

#[test]
fn herdr_start_recovers_lost_replies_and_handles_startup_refusals() {
    for (scenario, launches, cancel, prompts) in [
        ("lost", 1, 0, 1),
        ("trust", 2, 1, 1),
        ("coordinator-name-lost", 3, 2, 1),
        ("coordinator-timeout", 3, 2, 1),
        ("coordinator-repeat-loss", 3, 2, 0),
        ("coordinator-not-ready", 2, 2, 0),
        ("coordinator-record-error", 2, 1, 1),
        ("coordinator-stale-row", 2, 1, 1),
        ("coordinator-prompt-lost", 3, 2, 2),
        ("coordinator-prompt-unconfirmed", 4, 1, 1),
        ("coordinator-prompt-failed", 4, 1, 1),
        ("coordinator-prompt-foreign", 2, 1, 0),
        ("coordinator-prompt-unknown", 4, 1, 1),
        ("coordinator-busy", 1, 0, 0),
        ("trust-overwritten", 1, 0, 1),
        ("other-dialog", 1, 0, 0),
        ("codex", 1, 0, 1),
        ("codex-dialog", 2, 2, 1),
        ("malformed-config", 0, 0, 0),
        ("trusted", 1, 0, 1),
        ("remote", 1, 0, 1),
        ("setup-failure", 0, 0, 0),
        ("malformed", 0, 0, 0),
        ("unknown-state", 0, 0, 0),
    ] {
        let fixture = Fixture::new();
        let dir = fixture.home.path().canonicalize().unwrap();
        let worktree = dir.join("worktree with spaces");
        let codex = scenario.starts_with("codex");
        if codex {
            let source = dir.join("source with spaces");
            fs::create_dir(&source).unwrap();
            linked_core(&source, &worktree);
        } else {
            fs::create_dir(&worktree).unwrap();
        }
        if scenario == "codex" {
            fs::write(
                dir.join("config.json"),
                r#"{"agent_args":{"codex":["--sandbox","workspace-write"],"claude":["--verbose"]}}"#,
            )
            .unwrap();
        }
        let config = dir.join(".claude.json");
        match scenario {
            "trusted" => fs::write(
                &config,
                format!(
                    "{{ \"projects\": {{{}:{{\"hasTrustDialogAccepted\":true}}}} }}\n",
                    json!(worktree)
                ),
            )
            .unwrap(),
            "malformed-config" => {
                fs::write(&config, r#"{"projects":[]}"#).unwrap();
                fs::write(
                    worktree.join("orca.yaml"),
                    "scripts:\n  setup: touch setup-ran\n",
                )
                .unwrap();
            }
            "trust-overwritten" => {
                fs::write(
                    &config,
                    json!({
                        "fixture": {"flags": [true, false]},
                        "projects": {
                            worktree.to_str().unwrap(): {"fixture": "keep"},
                            "/fixture/other": {"hasTrustDialogAccepted": false, "fixture": 7}
                        }
                    })
                    .to_string(),
                )
                .unwrap();
                fs::write(
                    worktree.join("orca.yaml"),
                    "scripts:\n  setup: touch setup-ran\n",
                )
                .unwrap();
            }
            "setup-failure" => fs::write(
                worktree.join("orca.yaml"),
                "scripts:\n  setup: |\n    echo setup-fixture\n    exit 7\n",
            )
            .unwrap(),
            _ => {}
        };
        let before = fs::read(&config).ok();
        fixture.run(scenario, "herdr_start_fixture", &worktree);
        let calls = fixture.calls();
        let calls_to = |verb, command| {
            calls
                .iter()
                .filter(|args| args[2] == verb && args[3] == command)
                .count()
        };
        assert_eq!(calls_to("agent", "start"), launches, "{scenario}");
        if codex {
            let trust = format!(
                r#"projects={{{}={{trust_level="trusted"}}}}"#,
                json!(worktree)
            );
            let mut expected = vec![
                "-c",
                trust.as_str(),
                "-c",
                "check_for_update_on_startup=false",
            ];
            if scenario == "codex" {
                expected.extend(["--sandbox", "workspace-write"]);
            }
            for call in calls.iter().filter(|args| args[2..4] == ["agent", "start"]) {
                let separator = call.iter().position(|arg| arg == "--").unwrap();
                assert_eq!(call[separator + 1..], expected, "{scenario}");
            }
        }
        assert_eq!(calls_to("agent", "send-keys"), cancel, "{scenario}");
        assert_eq!(calls_to("agent", "prompt"), prompts, "{scenario}");
        assert_eq!(calls_to("agent", "rename"), 0, "{scenario}");
        assert!(calls_to("tab", "create") <= 1, "{scenario}");
        if scenario == "malformed-config" {
            assert_eq!(calls_to("tab", "create"), 0);
            assert!(!worktree.join("setup-ran").exists());
        }
        if scenario == "trust-overwritten" {
            let mut expected: Value = serde_json::from_slice(before.as_ref().unwrap()).unwrap();
            expected["projects"][worktree.to_str().unwrap()]["hasTrustDialogAccepted"] =
                json!(true);
            let actual: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
            assert_eq!(actual, expected);
        }
        if matches!(
            scenario,
            "malformed-config" | "trusted" | "remote" | "codex" | "codex-dialog"
        ) {
            assert_eq!(fs::read(&config).ok(), before, "{scenario}");
        }
        if scenario == "remote" {
            let ssh = fs::read_to_string(dir.join("ssh-call")).unwrap();
            assert!(ssh.contains("example-remote\nwg host trust --agent claude --path '/fixture/worktree with spaces'"));
            assert_eq!(ssh.matches("wg host trust").count(), 1);
        }
    }
}

#[test]
fn coordinator_recovery_requires_the_original_launch_across_invocations() {
    for (change, value) in [
        ("", Value::Null),
        ("terminal_id", json!("term_other")),
        ("cwd", json!("/fixture/other")),
        ("tab_id", json!("w5:t9")),
        ("agent", json!("codex")),
        ("group", json!(16000)),
        ("unrecorded", Value::Null),
    ] {
        let fixture = Fixture::new();
        let worktree = fixture.home.path().canonicalize().unwrap();
        fixture.run("coordinator-resume", "herdr_start_fixture", &worktree);
        let state_file = worktree.join("fixture-state.json");
        let mut state: Value = serde_json::from_slice(&fs::read(&state_file).unwrap()).unwrap();
        let agent = state["agent"].as_object_mut().unwrap();
        agent.remove("name");
        agent.remove("launch_pending");
        agent.insert("agent_status".into(), json!("idle"));
        match change {
            "group" => state["group"] = value,
            "unrecorded" => {
                let file = fs::read_dir(worktree.join(".local/state/work-graph/herdr-start"))
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| path.extension().is_some_and(|ext| ext == "json"))
                    .unwrap();
                fs::remove_file(file).unwrap();
            }
            "" => {}
            _ => state["agent"][change] = value,
        }
        fs::write(state_file, state.to_string()).unwrap();
        let before = fixture.calls().len();
        let output = fixture
            .command("coordinator-resume", "herdr_start_fixture", &worktree)
            .env(
                "RECOVERY_EXPECTATION",
                if change.is_empty() {
                    "ready"
                } else {
                    "occupied"
                },
            )
            .output()
            .unwrap();
        assert!(output.status.success(), "{change}: {output:?}");
        let calls = fixture.calls();
        let mutations: Vec<_> = calls[before..]
            .iter()
            .filter(|args| {
                args[2] == "agent" && matches!(args[3].as_str(), "start" | "send-keys" | "rename")
            })
            .map(|args| args[3].as_str())
            .collect();
        if change.is_empty() {
            assert_eq!(mutations, ["send-keys", "start"]);
        } else {
            assert!(mutations.is_empty(), "{change}: {mutations:?}");
        }
    }
}

#[test]
fn herdr_recovers_coordinator_and_replaces_health_check_after_claude_exit() {
    for (scenario, test, case) in [
        (
            "coordinator-timeout",
            "herdr_wake_recovery_fixture",
            "RECOVERY_CASE",
        ),
        (
            "health-repeat",
            "herdr_health_repeat_fixture",
            "HEALTH_STATE",
        ),
    ] {
        let fixture = Fixture::new();
        marked_home(&fixture);
        let dir = plan(fixture.home.path(), "core");
        let output = fixture
            .command(scenario, test, &dir)
            .env("HERDR_ENV", "1")
            .env(case, "done")
            .env("CLAUDE_DOUBLE_INTERRUPT", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{scenario}: {output:?}");
    }
}

#[test]
fn herdr_stops_a_claude_worker_after_two_interrupts() {
    let fixture = Fixture::new();
    let dir = fixture.home.path().canonicalize().unwrap();
    let output = fixture
        .command("worker-double-interrupt", "herdr_stop_worker_fixture", &dir)
        .env("CLAUDE_DOUBLE_INTERRUPT", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn herdr_stop_worker_fixture() {
    if env::var("HERDR_FIXTURE").as_deref() != Ok("worker-double-interrupt") {
        return;
    }
    let host = for_row(&json!({"host": "herdr"})).unwrap();
    let request = json!({
        "host": "herdr", "herdr_session": "wg-fixture", "agent_name": "wg-13579bdf0246",
        "workspace": "w5", "path": env::var("FIXTURE_WORKTREE").unwrap(),
        "agent": "claude", "prompt": "first prompt"
    });
    let binding = host.start_agent(&request).into_result().unwrap();
    host.stop_worker(&binding).into_result().unwrap();
    assert!(!host.ready_for_input(&binding));
}

#[test]
fn herdr_wake_recovers_only_the_recorded_inactive_coordinator() {
    for case in [
        "done",
        "idle",
        "old-record",
        "aliased-cwd",
        "working",
        "different-terminal",
        "different-pane",
        "unrecorded",
        "other-session",
        "other-agent-here",
        "recovered",
        "fresh-reservation",
        "machine-limit",
        "recovery-at-capacity",
    ] {
        let fixture = Fixture::new();
        marked_home(&fixture);
        let dir = plan(fixture.home.path(), "core");
        let output = fixture
            .command("coordinator-timeout", "herdr_wake_recovery_fixture", &dir)
            .env("HERDR_ENV", "1")
            .env(
                "HERDR_SESSION",
                if case == "other-session" {
                    "wg-other"
                } else {
                    "wg-fixture"
                },
            )
            .env("RECOVERY_CASE", case)
            .output()
            .unwrap();
        assert!(output.status.success(), "{case}: {output:?}");
    }
}

#[test]
fn herdr_wake_recovery_fixture() {
    let Ok(case) = env::var("RECOVERY_CASE") else {
        return;
    };
    let dir = PathBuf::from(env::var_os("FIXTURE_WORKTREE").unwrap());
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    let host = for_row(&json!({"host": "herdr"})).unwrap();
    let name = host.agent_name("coordinator", dir.to_str().unwrap());
    let request = json!({
        "host": "herdr", "herdr_session": "wg-fixture", "agent_name": name,
        "workspace": "w5", "path": dir, "agent": "claude", "prompt": "first prompt"
    });
    let km = json!({"project": {"id": "fixture"}, "nodes": {"task": {}}});
    let first_start_age = if case == "old-record" { 720. } else { 1. };
    let original_start = Utc::now().timestamp_millis() as f64 / 1000. - first_start_age;
    let check = |dir: &Path, now| {
        wake(
            dir,
            &km,
            now,
            || Ok(Decision::Start("fixture would start".into())),
            |_| panic!("the hosted wake does not nudge"),
        )
        .unwrap()
    };

    assert!(matches!(check(&dir, original_start), Decision::Start(_)));
    assert!(matches!(
        host.start_agent(&request),
        Outcome::Unconfirmed(..)
    ));
    let state_path = home.join("fixture-state.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    state["agent"]["agent_status"] = json!(match case.as_str() {
        "working" | "idle" => case.as_str(),
        "old-record" => "idle",
        _ => "done",
    });
    match case.as_str() {
        "different-terminal" => state["agent"]["terminal_id"] = json!("different"),
        "different-pane" => state["agent"]["pane_id"] = json!("w5:p9"),
        "aliased-cwd" => {
            let alias = home.join("alias");
            std::os::unix::fs::symlink(&dir, &alias).unwrap();
            state["agent"]["cwd"] = json!(alias);
        }
        "machine-limit" | "recovery-at-capacity" | "other-agent-here" => {
            let mut extra = state["agent"].clone();
            extra["cwd"] = if case == "other-agent-here" {
                json!(dir)
            } else {
                json!(plan(&home, "other"))
            };
            extra["pane_id"] = json!("w5:p9");
            extra["name"] = json!("manual");
            state["extra_agent"] = extra;
        }
        _ => {}
    }
    if matches!(case.as_str(), "recovered" | "old-record" | "unrecorded") {
        let record_path = fs::read_dir(home.join(".local/state/work-graph/herdr-start"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "json"))
            .unwrap();
        if case == "unrecorded" {
            fs::remove_file(record_path).unwrap();
        } else {
            let mut record: Value =
                serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
            if case == "old-record" {
                let launch = record["launch"].as_object_mut().unwrap();
                launch.remove("at_ms");
                launch.insert("at".into(), json!((original_start + 2.) as i64));
            } else {
                record["launch"]["recovered"] = json!(true);
            }
            fs::write(record_path, record.to_string()).unwrap();
        }
    }
    fs::write(&state_path, state.to_string()).unwrap();

    let now = Utc::now().timestamp_millis() as f64 / 1000. + 1.;
    let wake_dir = if case == "machine-limit" {
        plan(&home, "third")
    } else {
        dir.clone()
    };
    let reservation_file = home.join(".local/state/work-graph/wake-reservations.json");
    if case == "fresh-reservation" {
        // Admit recovery and leave its start pending while another wake runs.
        assert!(matches!(check(&dir, now), Decision::Start(_)));
        let before = fs::read(&reservation_file).unwrap();
        let observer = plan(&home, "observer");
        assert_eq!(
            check(&observer, now + 1.).result().1,
            "skip: coordinators and pending starts fill the machine limit (2)"
        );
        let message = check(&dir, now + 1.).result().1;
        assert!(
            message.starts_with("skip: start pending since "),
            "{message}"
        );
        assert_eq!(fs::read(&reservation_file).unwrap(), before);
        let after: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
        assert_eq!(after["agent"], state["agent"]);
        return;
    }
    let decision = check(&wake_dir, now);
    if matches!(
        case.as_str(),
        "done" | "idle" | "old-record" | "aliased-cwd" | "recovery-at-capacity"
    ) {
        assert!(
            matches!(decision, Decision::Start(_)),
            "{}",
            decision.result().1
        );
        let binding = host.start_agent(&request).into_result().unwrap();
        assert!(host.ready_for_input(&binding));
        assert_eq!(binding["agent_name"], name);
    } else {
        let message = decision.result().1;
        let expected = if case == "machine-limit" {
            "skip: coordinators and pending starts fill the machine limit (2)"
        } else {
            "skip: a coordinator agent runs in this worktree"
        };
        assert_eq!(message, expected);
        let after: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
        assert_eq!(after["agent"], state["agent"]);
    }
}

#[test]
fn herdr_health_replaces_a_finished_status_check_and_keeps_an_active_one() {
    for state in ["done", "idle", "working", "blocked", "other-name"] {
        let fixture = Fixture::new();
        let dir = plan(fixture.home.path(), "core");
        let output = fixture
            .command("health-repeat", "herdr_health_repeat_fixture", &dir)
            .env("HERDR_ENV", "1")
            .env("HEALTH_STATE", state)
            .output()
            .unwrap();
        assert!(output.status.success(), "{state}: {output:?}");
        let commands = fixture.calls();
        let starts = commands
            .iter()
            .filter(|args| args[2..4] == ["agent", "start"])
            .count();
        let stops = commands
            .iter()
            .filter(|args| args[2..4] == ["agent", "send-keys"] && args[5] == "ctrl+c")
            .count();
        let expected = match state {
            "done" => (2, 2),
            "idle" => (2, 1),
            _ => (1, 0),
        };
        assert_eq!((starts, stops), expected, "{state}");
    }
}

#[test]
fn herdr_health_repeat_fixture() {
    use wg::automation::precheck::{HealthReads, due};

    type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

    struct Due;
    impl HealthReads for Due {
        fn paused(&mut self) -> Result<bool> {
            Ok(false)
        }
        fn complete(&mut self) -> Result<bool> {
            Ok(false)
        }
        fn changed_since(&mut self, _: i64) -> Result<bool> {
            Ok(true)
        }
    }

    let Ok(status) = env::var("HEALTH_STATE") else {
        return;
    };
    let dir = PathBuf::from(env::var_os("FIXTURE_WORKTREE").unwrap());
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    let host = for_row(&json!({"host": "herdr"})).unwrap();
    let path = plan(&home, "health");
    let request = json!({
        "host": "herdr", "herdr_session": "wg-fixture", "agent_name": "wgs-13579bdf02",
        "workspace": "w5", "path": path, "agent": "claude", "prompt": "first prompt"
    });
    let now = Utc::now();
    let previous = (now - Duration::hours(2)).to_rfc3339();
    let keymap = json!({
        "project": {"id": "fixture"}, "nodes": {"task": {}},
        "run": {"effort": {"health_worktree": path, "health_at": previous}}
    });
    host.start_agent(&request).into_result().unwrap();
    let state_path = home.join("fixture-state.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    if status == "other-name" {
        state["agent"]["name"] = json!("manual");
        state["agent"]["agent_status"] = json!("idle");
    } else {
        state["agent"]["agent_status"] = json!(status);
    }
    fs::write(&state_path, state.to_string()).unwrap();

    assert_eq!(
        host.live_coordinators().into_result().unwrap().items,
        [path]
    );
    let decision = due(&dir, &keymap, 1., now, &mut Due).unwrap();
    if matches!(status.as_str(), "done" | "idle") {
        assert!(
            matches!(decision, Decision::Start(_)),
            "{}",
            decision.result().1
        );
        let binding = host.start_agent(&request).into_result().unwrap();
        assert!(host.ready_for_input(&binding));
    } else {
        assert_eq!(decision.result().1, "skip: a status check agent runs");
    }
}

#[test]
fn herdr_start_fixture() {
    let Ok(scenario) = env::var("HERDR_FIXTURE") else {
        return;
    };
    if scenario.starts_with("wake-") {
        return;
    }
    let host = for_row(&json!({"host": "herdr"})).unwrap();
    if matches!(scenario.as_str(), "malformed" | "unknown-state") {
        assert!(matches!(host.agents(Scope::Local), Outcome::Unavailable(_)));
        return;
    }
    let path = if scenario == "remote" {
        PathBuf::from("/fixture/worktree with spaces")
    } else {
        let path = PathBuf::from(env::var_os("FIXTURE_WORKTREE").unwrap());
        if matches!(scenario.as_str(), "codex" | "lost") {
            let link = path.with_file_name("worktree link");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            link
        } else {
            path
        }
    };
    let request = json!({
        "host": "herdr", "herdr_session": "wg-fixture",
        "herdr_machine": (scenario == "remote").then_some("remote"),
        "ssh_alias": (scenario == "remote").then_some("example-remote"),
        "agent_name": match scenario.as_str() {
            "codex-dialog" => "wg-fedcba987654",
            name if name.starts_with("coordinator-") => "wgc-13579bdf02",
            _ => "wg-13579bdf0246",
        },
        "workspace": "w5", "tab": null, "pane": null,
        "path": path, "agent": if scenario.starts_with("codex") { "codex" } else { "claude" },
        "prompt": "first prompt", "setup": "run"
    });
    let result = host.start_agent(&request);
    if scenario == "coordinator-resume" {
        let expectation = env::var("RECOVERY_EXPECTATION");
        if expectation.as_deref() != Ok("ready") {
            let expected = if expectation.as_deref() == Ok("occupied") {
                "pane w5:p2 already contains an agent"
            } else {
                "Allow the proposed command?"
            };
            assert!(
                matches!(result, Outcome::Refused(ref reason) if reason.contains(expected)),
                "{result:?}"
            );
            return;
        }
    }
    match scenario.as_str() {
        "coordinator-name-lost" | "coordinator-timeout" | "coordinator-repeat-loss" => {
            let expected = if scenario == "coordinator-timeout" {
                "timed out waiting for agent startup"
            } else {
                "coordinator started without herdr readiness"
            };
            assert!(
                matches!(result, Outcome::Unconfirmed(ref text, _) if text.contains(expected)),
                "{result:?}"
            );
            assert_doctor_coordinator_failure(expected);

            let state_file = PathBuf::from(env::var_os("HOME").unwrap()).join("fixture-state.json");
            let mut state: Value = serde_json::from_slice(&fs::read(&state_file).unwrap()).unwrap();
            assert_eq!(state["agent"]["agent_status"], "working");
            state["agent"]["agent_status"] = json!("done");
            fs::write(state_file, state.to_string()).unwrap();

            let retry = host.start_agent(&request);
            if scenario == "coordinator-repeat-loss" {
                assert!(matches!(retry, Outcome::Unconfirmed(..)), "{retry:?}");
                let repeated = host.start_agent(&request);
                assert!(
                    matches!(repeated, Outcome::Refused(ref text) if text.contains("recovery already attempted")),
                    "{repeated:?}"
                );
                assert_doctor_coordinator_failure("recovery already attempted");
            } else {
                let binding = retry.into_result().unwrap();
                assert!(host.ready_for_input(&binding));
                assert!(doctor_coordinator_failures().is_empty());
            }
        }
        "coordinator-prompt-lost" => {
            let lost = "coordinator first prompt was not sent (agent is not ready); wg stopped the coordinator";
            assert!(
                matches!(result, Outcome::Unconfirmed(ref text, _) if text.contains(lost)),
                "{result:?}"
            );
            assert_doctor_coordinator_failure(lost);
            let binding = host.start_agent(&request).into_result().unwrap();
            assert!(host.ready_for_input(&binding));
            assert!(doctor_coordinator_failures().is_empty());
            assert_eq!(host.start_agent(&request).into_result().unwrap(), binding);
        }
        "coordinator-prompt-unknown"
        | "coordinator-prompt-unconfirmed"
        | "coordinator-prompt-failed" => {
            // No stop and no second prompt: either could repeat the first turn.
            // A started turn is no proof, because other input can start one.
            let unknown = "coordinator first prompt was not sent (delivery is unknown";
            assert!(
                matches!(result, Outcome::Unconfirmed(ref text, _) if text.contains(unknown)),
                "{result:?}"
            );
            assert_doctor_coordinator_failure(unknown);
            assert!(host.start_agent(&request).into_result().is_ok());
            assert_doctor_coordinator_failure(unknown);

            // The problem applies only while the launched process runs.
            let state_file = PathBuf::from(env::var_os("HOME").unwrap()).join("fixture-state.json");
            let edit = |change: &dyn Fn(&mut Value)| {
                let mut state: Value =
                    serde_json::from_slice(&fs::read(&state_file).unwrap()).unwrap();
                change(&mut state);
                fs::write(&state_file, state.to_string()).unwrap();
            };
            let group = read_group(&state_file);
            // A later process in the same shell has another foreground group.
            edit(&|state| state["group"] = json!(group + 100));
            assert!(doctor_coordinator_failures().is_empty());
            edit(&|state| state["group"] = json!(group));
            assert_doctor_coordinator_failure(unknown);
            // Unreadable liveness data keeps the problem.
            edit(&|state| state["no_group"] = json!(true));
            assert_doctor_coordinator_failure(unknown);
            edit(&|state| {
                state.as_object_mut().unwrap().remove("no_group");
                state["agent_list"] = json!("unreadable");
            });
            assert_doctor_coordinator_failure(unknown);
            edit(&|state| {
                state.as_object_mut().unwrap().remove("agent_list");
            });
            edit(&|state| {
                state.as_object_mut().unwrap().remove("agent");
            });
            assert!(doctor_coordinator_failures().is_empty());
            // A retry that herdr rejects before it starts a process keeps the
            // identity of the earlier launch.
            edit(&|state| state["reject_start"] = json!("invalid_agent_argument"));
            let retry = host.start_agent(&request);
            assert!(!matches!(retry, Outcome::Done(_)), "{retry:?}");
            assert!(doctor_coordinator_failures().is_empty());
            // It does so also when herdr cannot be read right after the refusal.
            edit(&|state| state["unreadable_after_reject"] = json!(true));
            let retry = host.start_agent(&request);
            assert!(!matches!(retry, Outcome::Done(_)), "{retry:?}");
            assert!(doctor_coordinator_failures().is_empty());
            // When herdr cannot be read, the problem stays.
            for list in ["connection-error", "unreadable"] {
                edit(&|state| state["session_list"] = json!(list));
                assert_doctor_coordinator_failure(unknown);
            }
        }
        "coordinator-prompt-foreign" => {
            let foreign = "coordinator first prompt was not sent (the launched agent is no longer in its pane)";
            assert!(
                matches!(result, Outcome::Unconfirmed(ref text, _) if text.contains(foreign)),
                "{result:?}"
            );
            assert_doctor_coordinator_failure(foreign);
        }
        "coordinator-busy" => {
            for result in [result, host.start_agent(&request)] {
                assert!(
                    matches!(result, Outcome::Refused(ref text) if text.contains("pane w5:p2 already contains an agent")),
                    "{result:?}"
                );
            }
        }
        "coordinator-not-ready" => {
            let reason = "coordinator started without herdr readiness; wg cannot prompt it";
            assert!(
                matches!(result, Outcome::Unconfirmed(ref text, _) if text.contains(reason)),
                "{result:?}"
            );
            assert_doctor_coordinator_failure(reason);
        }
        "other-dialog" => {
            for result in [result, host.start_agent(&request)] {
                assert!(
                    matches!(result, Outcome::Refused(reason) if reason.contains("Allow the proposed command?"))
                );
            }
        }
        "malformed-config" => {
            assert!(
                matches!(result, Outcome::Refused(reason) if reason.contains("projects must be an object"))
            );
        }
        "setup-failure" => {
            let Outcome::Refused(reason) = result else {
                panic!("{result:?}");
            };
            let (_, log) = reason.split_once("; log ").unwrap();
            assert!(reason.contains("setup step"));
            assert!(fs::read_to_string(log).unwrap().contains("setup-fixture"));
        }
        _ => {
            if scenario == "coordinator-record-error" {
                // The launch could not be observed, so no earlier launch identifies it.
                let records = PathBuf::from(env::var_os("HOME").unwrap())
                    .join(".local/state/work-graph/herdr-start");
                for record in fs::read_dir(records).unwrap() {
                    let path = record.unwrap().path();
                    if path.extension().is_some_and(|ext| ext == "json") {
                        let record: Value =
                            serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
                        assert!(record["launch"].is_null(), "{record}");
                    }
                }
            }
            let binding = result.into_result().unwrap();
            assert_eq!(
                binding["tab"],
                if scenario == "codex-dialog" {
                    "w5:t3"
                } else {
                    "w5:t2"
                }
            );
            assert_eq!(
                binding["pane"],
                if scenario == "codex-dialog" {
                    "w5:p3"
                } else {
                    "w5:p2"
                }
            );
            assert!(host.ready_for_input(&binding));
            assert_eq!(host.start_agent(&request).into_result().unwrap(), binding);
        }
    }
}

fn read_group(state_file: &Path) -> u64 {
    let state: Value = serde_json::from_slice(&fs::read(state_file).unwrap()).unwrap();
    state["group"].as_u64().unwrap()
}

fn assert_doctor_coordinator_failure(reason: &str) {
    let failures = doctor_coordinator_failures();
    assert!(
        failures.iter().any(|line| line.contains(reason)),
        "{failures:?}"
    );
}

fn doctor_coordinator_failures() -> Vec<String> {
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    fs::write(
        home.join(".local/state/work-graph/hosts.json"),
        r#"{"version":1,"hosts":{"herdr":{"sessions":{},"plans":[]}}}"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wg"))
        .args(["doctor"])
        .env("WG_CONFIG", home.join("config.json"))
        .env("WG_UI_URL", "http://127.0.0.1:1")
        .output()
        .unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter(|line| line.starts_with("FAIL herdr coordinator"))
        .map(str::to_owned)
        .collect()
}

fn marked_home(fixture: &Fixture) -> PathBuf {
    let state = fixture.home.path().join(".local/state/work-graph");
    fs::create_dir_all(&state).unwrap();
    fs::write(
        state.join("hosts.json"),
        json!({"version": 1, "hosts": {"herdr": {
            "sessions": {"wg-fixture": {"seen": "2026-01-01T00:00:00Z"}},
            "plans": []
        }}})
        .to_string(),
    )
    .unwrap();
    state
}

#[test]
fn doctor_reports_herdr_agent_args() {
    let fixture = Fixture::new();
    let home = fixture.home.path();
    let dir = plan(home, "example-core");
    let marker = marked_home(&fixture).join("hosts.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
    state["hosts"]["herdr"]["plans"] = json!([dir]);
    fs::write(marker, state.to_string()).unwrap();

    let config = home.join("config.json");
    let doctor = || {
        let output = fixture
            .command_for(Path::new(env!("CARGO_BIN_EXE_wg")), "doctor", &dir)
            .arg("doctor")
            .env("WG_UI_URL", "http://127.0.0.1:1")
            .env_remove("LINEAR_API_KEY")
            .env_remove("LINEAR_DEFAULT_API_KEY")
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    fs::write(
        &config,
        r#"{"tick_roots":[],"agent_args":{"codex":[],"claude":["--verbose"]}}"#,
    )
    .unwrap();
    let output = doctor();
    let warning = "warn herdr Codex workers stop at the first git commit in a linked worktree; set agent_args.codex (README Config)";
    assert!(output.lines().any(|line| line == warning), "{output}");
    assert!(
        output
            .lines()
            .any(|line| line == r#"ok herdr agent_args.claude: ["--verbose"]"#),
        "{output}"
    );

    fs::write(
        &config,
        r#"{"tick_roots":[],"agent_args":{"codex":["--sandbox","workspace-write"]}}"#,
    )
    .unwrap();
    let output = doctor();
    assert!(
        output
            .lines()
            .any(|line| line == r#"ok herdr agent_args.codex: ["--sandbox","workspace-write"]"#),
        "{output}"
    );
    assert!(!output.contains(warning), "{output}");
    assert!(
        output
            .lines()
            .any(|line| line == "ok herdr agent_args.claude: []"),
        "{output}"
    );
}

#[test]
fn doctor_needs_orca_only_outside_herdr() {
    let fixture = Fixture::new();
    let home = fixture.home.path();
    let dir = plan(home, "example-core");
    // This PATH and this home have no Orca, so wg uses the bare name.
    let tools = home.join("tools");
    fs::create_dir(&tools).unwrap();
    let doctor = |in_herdr: bool| {
        let mut command = fixture.command_for(Path::new(env!("CARGO_BIN_EXE_wg")), "doctor", &dir);
        command
            .arg("doctor")
            .env("WG_UI_URL", "http://127.0.0.1:1")
            .env("PATH", &tools)
            .env("ORCA_CLI_COMMAND", "orca")
            .env_remove("LINEAR_API_KEY")
            .env_remove("LINEAR_DEFAULT_API_KEY");
        if in_herdr {
            command.env("HERDR_ENV", "1");
        }
        String::from_utf8(command.output().unwrap().stdout).unwrap()
    };
    fs::write(home.join("config.json"), r#"{"tick_roots":[]}"#).unwrap();
    let output = doctor(false);
    assert!(output.contains("FAIL orca: orca: "), "{output}");
    let output = doctor(true);
    assert!(output.contains("FAIL st: "), "{output}");
    assert!(
        !output.lines().any(|line| line.contains(" orca:")),
        "{output}"
    );
}

#[test]
fn bad_host_markers_allow_loading_but_block_wake_and_warn_in_doctor() {
    for (scenario, contents) in [
        ("wake-marker-unreadable", None),
        ("wake-marker-malformed", Some("{")),
        (
            "wake-marker-wrong-shape",
            Some(r#"{"version":1,"hosts":{"herdr":{"plans":[],"sessions":[]}}}"#),
        ),
    ] {
        let fixture = Fixture::new();
        let state = marked_home(&fixture);
        let marker = state.join("hosts.json");
        fs::remove_file(&marker).unwrap();
        if let Some(contents) = contents {
            fs::write(&marker, contents).unwrap();
        } else {
            fs::create_dir(&marker).unwrap();
        }
        let dir = plan(fixture.home.path(), "plan");
        let keymap = json!({"project":{"id":"fixture"},"nodes":{"task":{}},"run":{"hosted":{"herdr":{
            "nodes":{"task":{"state":"running","herdr_session":"wg-fixture"}}
        }}}});
        fs::write(dir.join(".wg/keymap.json"), keymap.to_string()).unwrap();
        assert!(
            fixture
                .run(scenario, "wake_fixture", &dir)
                .contains("skip: herdr cannot be read")
        );
        let config = fixture.home.path().join("config.json");
        fs::write(
            &config,
            r#"{"tick_roots":[],"workspaces":[{"id":"fixture"}]}"#,
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_wg"))
            .env_clear()
            .env("HOME", fixture.home.path())
            .env("PATH", fixture.home.path())
            .env("WG_CONFIG", &config)
            .env("WG_UI_URL", "http://127.0.0.1:1")
            .args(["doctor"])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("hosts.json cannot be read"),
            "{scenario}: {output:?}"
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("installation:"),
            "{scenario}: {output:?}"
        );
    }
}

#[test]
fn herdr_caller_refreshes_an_old_heartbeat_without_rewriting_a_recent_one() {
    let fixture = Fixture::new();
    let state = marked_home(&fixture);
    let marker = state.join("hosts.json");
    let config = fixture.home.path().join("config.json");
    let dir = plan(fixture.home.path(), "plan");
    fs::write(
        &config,
        r#"{"tick_roots":[],"workspaces":[{"id":"fixture"}]}"#,
    )
    .unwrap();
    for (age, changes) in [(11, true), (2, false)] {
        let seen = (Utc::now() - Duration::minutes(age)).to_rfc3339();
        let data = json!({"version":1,"hosts":{"herdr":{"plans":[],"sessions":{"wg-fixture":{"seen":seen}}}}});
        fs::write(&marker, data.to_string()).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_wg"))
            .env_clear()
            .env("HOME", fixture.home.path())
            .env("PATH", fixture.home.path())
            .env("WG_CONFIG", &config)
            .env("HERDR_ENV", "1")
            .env("HERDR_SESSION", "wg-fixture")
            .args(["health", dir.to_str().unwrap(), "--due"])
            .output()
            .unwrap();
        let updated: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
        assert_eq!(updated != data, changes, "{age}: {output:?}");
        if changes {
            let stamp = updated["hosts"]["herdr"]["sessions"]["wg-fixture"]["seen"]
                .as_str()
                .unwrap();
            assert!(
                chrono::DateTime::parse_from_rfc3339(stamp).unwrap()
                    > chrono::DateTime::parse_from_rfc3339(&seen).unwrap()
            );
        }
    }
}

fn plan(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir_all(dir.join(".wg")).unwrap();
    for name in ["plan.json", "keymap.json"] {
        fs::write(dir.join(".wg").join(name), "{}").unwrap();
    }
    dir.canonicalize().unwrap()
}

fn clear_wake(fixture: &Fixture, dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wg"))
        .env("HOME", fixture.home.path())
        .arg("wake")
        .arg(dir)
        .arg("--clear")
        .output()
        .unwrap()
}

#[test]
fn clear_wake_without_reservations_keeps_legacy_start_history_and_creates_no_files() {
    let fixture = Fixture::new();
    let dir = plan(fixture.home.path(), "plan");
    let state = fixture.home.path().join(".local/state/work-graph");
    fs::create_dir_all(&state).unwrap();
    let starts = json!({dir.to_str().unwrap(): [Utc::now().timestamp() as f64]});
    let wake = state.join("wake.json");
    fs::write(&wake, starts.to_string()).unwrap();
    let output = clear_wake(&fixture, &dir);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read_to_string(wake).unwrap(), starts.to_string());
    assert_eq!(fs::read_dir(state).unwrap().count(), 1);
}

#[test]
fn wake_warns_and_discards_an_invalid_reservation_timestamp() {
    let fixture = Fixture::new();
    let state = marked_home(&fixture);
    let dir = plan(fixture.home.path(), "plan");
    let other = plan(fixture.home.path(), "other");
    let third = plan(fixture.home.path(), "third");
    let path = state.join("wake-reservations.json");
    fs::write(
        &path,
        json!({
            other.to_str().unwrap(): {"at":"invalid", "host":"orca"},
            third.to_str().unwrap(): {"at":"1970-01-01T02:45:00Z", "host":"herdr"}
        })
        .to_string(),
    )
    .unwrap();
    let out = fixture
        .command("wake-readable", "wake_fixture", &dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("start: fixture would start"));
    let warning = String::from_utf8_lossy(&out.stderr);
    assert!(
        warning.contains("invalid start time") && warning.contains(other.to_str().unwrap()),
        "{warning}"
    );
    let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(saved.get(other.to_str().unwrap()).is_none());
    assert!(saved[third.to_str().unwrap()].is_object());
    assert!(saved[dir.to_str().unwrap()].is_object());
}

#[test]
fn wake_uses_herdr_liveness_and_preserves_reservations_during_outages() {
    let fixture = Fixture::new();
    let state = marked_home(&fixture);
    let dir = plan(fixture.home.path(), "plan");
    let run = |scenario| fixture.run(scenario, "wake_fixture", &dir);
    assert!(run("wake-live").contains("skip: a coordinator agent runs in this worktree"));
    assert!(run("wake-unreadable").contains("skip: herdr cannot be read"));
    fs::remove_file(state.join("wake-reservations.json")).unwrap();
    fs::write(
        state.join("wake.json"),
        json!({dir.to_str().unwrap(): [9000.]}).to_string(),
    )
    .unwrap();
    assert!(run("wake-readable").contains("skip: start pending since"));
    assert!(run("wake-unreadable-late").contains("cannot be read"));
    assert!(run("wake-readable-after-outage").contains("skip: start pending since"));
    assert!(run("wake-expire").contains("start: fixture would start"));
    let wake: Value = serde_json::from_slice(&fs::read(state.join("wake.json")).unwrap()).unwrap();
    assert_eq!(wake[dir.to_str().unwrap()], json!([9000., 12400.]));
    let clear = clear_wake(&fixture, &dir);
    assert!(clear.status.success(), "{clear:?}");
    assert_eq!(
        fs::read_to_string(state.join("wake-reservations.json"))
            .unwrap()
            .trim(),
        "{}"
    );
    let after: Value = serde_json::from_slice(&fs::read(state.join("wake.json")).unwrap()).unwrap();
    assert_eq!(after, wake);
}

#[test]
fn wake_serializes_two_machine_slots_across_efforts() {
    let fixture = Fixture::new();
    marked_home(&fixture);
    let dir = fixture.home.path();
    let children = ["a", "b", "c"].map(|name| {
        fixture
            .command("wake-readable", "wake_fixture", &plan(dir, name))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let outcomes = children.map(|child| {
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    });
    assert_eq!(
        outcomes
            .iter()
            .filter(|outcome| outcome.contains("start:"))
            .count(),
        2,
        "{outcomes:?}"
    );
    assert!(
        outcomes
            .iter()
            .any(|outcome| outcome.contains("fill the machine limit"))
    );
}

#[test]
fn wake_fixture() {
    let Ok(scenario) = env::var("HERDR_FIXTURE") else {
        return;
    };
    if !scenario.starts_with("wake-") {
        return;
    }
    let dir = PathBuf::from(env::var_os("FIXTURE_WORKTREE").unwrap());
    let now = match scenario.as_str() {
        "wake-unreadable-late" => 11000.,
        "wake-readable-after-outage" => 11200.,
        "wake-expire" => 12400.,
        _ => 10000.,
    };
    let km = if scenario.starts_with("wake-marker-") {
        let keymap = wg::state::load_keymap(&dir).unwrap();
        assert_eq!(
            keymap["run"]["hosted"]["herdr"]["nodes"]["task"]["state"],
            "running"
        );
        assert_eq!(wg::host::installed().count(), HOSTS.len());
        keymap
    } else {
        json!({"project": {"id": "fixture"}, "nodes": {"task": {}}})
    };
    let (_, message) = wake(
        &dir,
        &km,
        now,
        || Ok(Decision::Start("fixture would start".into())),
        |_| panic!("the hosted wake does not nudge"),
    )
    .unwrap()
    .result();
    println!("{message}");
}
