#![cfg(feature = "testhost")]

use serde_json::json;
use std::{fs, process::Command};
use wg::host::{HOSTS, Outcome, Scope, for_row};

#[test]
fn test_host_is_selectable_and_returns_an_empty_complete_inventory() {
    assert!(HOSTS.iter().any(|entry| entry.name == "testhost"));
    let host = for_row(&serde_json::json!({"host": "testhost"})).unwrap();
    assert_eq!(host.name(), "testhost");
    let Outcome::Done(agents) = host.agents(Scope::Local) else {
        panic!("test host did not return agents");
    };
    assert!(agents.complete);
    assert!(agents.items.is_empty());
}

#[test]
fn legacy_rows_select_orca_and_unknown_hosts_are_rejected() {
    assert_eq!(for_row(&serde_json::json!({})).unwrap().name(), "orca");
    assert!(for_row(&serde_json::json!({"host": "unknown"})).is_none());
}

#[test]
fn file_mail_drives_the_worker_and_replays_interrupted_effects() {
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/cli-parity/host_mail.py");
    assert!(
        Command::new("python3")
            .args(["-IB"])
            .arg(fixture)
            .arg(env!("CARGO_BIN_EXE_wg"))
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn plain_shell_refuses_before_refresh_when_hosted_work_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join(".wg");
    fs::create_dir(&folder).unwrap();
    let keymap = folder.join("keymap.json");
    let data = json!({
        "collab": {"unexpected": "refresh must not run"},
        "run": {"hosted": {"testhost": {
            "nodes": {"task": {"state": "running"}},
            "effort": {"autostart": "schedule-id"}
        }}}
    })
    .to_string();
    fs::write(&keymap, &data).unwrap();
    let journal = folder.join("journal.jsonl");
    let spec = folder.join("specs/a.md");
    fs::write(&journal, b"existing journal\n").unwrap();
    fs::create_dir(spec.parent().unwrap()).unwrap();
    fs::write(&spec, b"existing spec\n").unwrap();
    for (command, args) in [
        ("dispatch", vec!["task"]),
        ("claim", vec!["task", "dispatch"]),
        ("move", vec!["task", "Done"]),
        ("cleanup", vec![]),
        ("next", vec![]),
        ("autostart", vec![]),
        ("health", vec![]),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_wg"))
            .env_clear()
            .env("HOME", dir.path())
            .env("WG_CONFIG", dir.path().join("config"))
            .arg(command)
            .arg(dir.path())
            .args(args)
            .output()
            .unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(2), "{command}: {stderr}");
        assert!(stderr.contains("testhost"), "{command}: {stderr}");
        assert!(stderr.contains("task"), "{command}: {stderr}");
        assert!(stderr.contains("autostart"), "{command}: {stderr}");
        assert_eq!(fs::read_to_string(&keymap).unwrap(), data);
        assert_eq!(fs::read(&journal).unwrap(), b"existing journal\n");
        assert_eq!(fs::read(&spec).unwrap(), b"existing spec\n");
        assert_eq!(fs::read_dir(spec.parent().unwrap()).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 3);
    }
}

#[test]
fn dispatch_checks_again_under_the_existing_job_lock() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/cli-parity/reference/host_storage_trial.py");
    assert!(
        Command::new("python3")
            .args(["-IB"])
            .arg(fixture)
            .arg("race")
            .arg(env!("CARGO_BIN_EXE_wg"))
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn test_host_names_the_orca_work_that_blocks_admission() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join(".wg");
    fs::create_dir(&folder).unwrap();
    let keymap = json!({"run": {
        "nodes": {"task": {"state": "starting"}},
        "effort": {"health_automation": "health-id"}
    }});
    fs::write(folder.join("keymap.json"), keymap.to_string()).unwrap();
    for (command, arg) in [
        ("dispatch", "task"),
        ("autostart", "--install"),
        ("health", "--install"),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_wg"))
            .env_clear()
            .env("HOME", dir.path())
            .env("WG_CONFIG", dir.path().join("config"))
            .env("WG_TEST_HOST", "1")
            .env("ORCA_TERMINAL_HANDLE", "fixture-terminal")
            .arg(command)
            .arg(dir.path())
            .arg(arg)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert_eq!(
            String::from_utf8(result.stderr).unwrap(),
            "cannot act from testhost: open work on orca (row task, schedule health_automation). Finish or stop the jobs and remove the schedules from their host.\n"
        );
    }
    assert_eq!(
        fs::read_to_string(folder.join("keymap.json")).unwrap(),
        keymap.to_string()
    );
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
}
