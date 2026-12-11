use serde_json::{Value, json};
use std::{
    fs, io,
    path::Path,
    process::{Command, ExitCode},
};
use tempfile::TempDir;
use wg::local::{CardWriter, command};
const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/cli-parity/fixture");
const BIN: &str = env!("CARGO_BIN_EXE_wg");
fn fixture() -> TempDir {
    let root = tempfile::tempdir().unwrap();
    for name in ["journal.jsonl", "plan.json", "keymap.json"] {
        fs::copy(
            Path::new(FIXTURE).join(".wg").join(name),
            wgd(root.path()).join(name),
        )
        .unwrap();
    }
    root
}
fn km(dir: &Path) -> Value {
    serde_json::from_slice(&fs::read(wgd(dir).join("keymap.json")).unwrap()).unwrap()
}

#[test]
fn recorded_local_commands() {
    assert!(
        Command::new("python3")
            .args([
                "-IB",
                concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/cli-parity/local.py"),
                BIN
            ])
            .status()
            .unwrap()
            .success()
    )
}

#[test]
fn status_metrics_counts_worker_asks_from_both_journals() {
    let root = fixture();
    let dir = root.path();
    let folder = wgd(dir);
    let plan_path = folder.join("plan.json");
    let mut plan: Value = serde_json::from_slice(&fs::read(&plan_path).unwrap()).unwrap();
    plan["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"key":"sp","kind":"spike","phase":"1","title":"Investigate"}));
    fs::write(plan_path, plan.to_string()).unwrap();
    let mut keymap = km(dir);
    keymap["collab"] = json!({"project":"unreachable"});
    keymap["run"] = json!({
        "effort":{"reviewer_tokens":"42"},
        "nodes":{"a":{"review_blocking":"3"}, "sp":{"review_blocking":2}}
    });
    fs::write(folder.join("keymap.json"), keymap.to_string()).unwrap();

    let entry = |kind, key, changes| json!({"time":"2026-01-01T00:00:00Z","kind":kind,"key":key,"changes":changes});
    let initial = [
        entry(
            "run",
            "a",
            json!({"dispatch":[null,"first"],"state":[null,"running"]}),
        ),
        entry(
            "status",
            "a",
            json!({"status":["In Progress","Needs Human"]}),
        ),
        entry(
            "run",
            "a",
            json!({"dispatch":["first",null],"state":["running",null]}),
        ),
        entry(
            "run",
            "merge",
            json!({"dispatch":[null,"merge"],"state":[null,"running"]}),
        ),
        entry(
            "status",
            "merge",
            json!({"status":["In Progress","Needs Human"]}),
        ),
        entry("run", "a", json!({"review_round":[null,"1"]})),
    ];
    let current = [
        entry("status", "a", json!({"status":["In Review","Needs Human"]})),
        entry(
            "run",
            "a",
            json!({"dispatch":[null,"second"],"state":[null,"running"]}),
        ),
        entry("run", "a", json!({"review_round":["1","2"]})),
        entry(
            "run",
            "sp",
            json!({"dispatch":[null,"spike"],"state":[null,"running"]}),
        ),
    ];
    for (file, entries) in [
        ("journal.1.jsonl", initial.as_slice()),
        ("journal.jsonl", current.as_slice()),
    ] {
        let lines = entries
            .iter()
            .map(|entry| format!("{entry}\n"))
            .collect::<String>();
        fs::write(folder.join(file), lines).unwrap();
    }
    let output = Command::new(BIN)
        .env_clear()
        .env("HOME", dir)
        .env("WG_CONFIG", dir.join("config"))
        .args(["status", "--metrics"])
        .arg(dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Example\nnodes=2 asks=1 pr_rounds=2 pr_blocking=5 plan_blocking=0 plan_notes=0 reviewer_jobs=0 reviewer_minutes=0 reviewer_tokens=42\nreviewer_retries=0 reviewer_fallbacks=0\n"
    );
}
#[test]
fn status_metrics_sums_the_blocking_count_of_each_review_round() {
    for (first, second, expected) in [("3", "0", 3), ("2", "2", 4)] {
        let root = fixture();
        let dir = root.path();
        let run = |verb, args: &[&str]| {
            let output = Command::new(BIN)
                .env_clear()
                .env("HOME", dir)
                .env("WG_CONFIG", dir.join("config"))
                .args(verb)
                .arg(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        run(
            ["run", "set"],
            &["a", "review_round=1", "review_blocking=1"],
        );
        let first_result = format!("review_blocking={first}");
        run(["run", "set"], &["a", &first_result]);
        let folder = wgd(dir);
        fs::rename(folder.join("journal.jsonl"), folder.join("journal.1.jsonl")).unwrap();
        run(["run", "set"], &["a", "review_round=2"]);
        let second_result = format!("review_blocking={second}");
        run(["run", "set"], &["a", &second_result]);

        let status = run(["status", "--metrics"], &[]);
        assert!(
            status.contains(&format!("pr_rounds=2 pr_blocking={expected} ")),
            "{status}"
        );
        run(["run", "set"], &["a", "review_blocking="]);
        assert_eq!(run(["status", "--metrics"], &[]), status);
    }
}

#[test]
fn status_metrics_matches_the_oracle_for_findings_cost_and_pruned_results() {
    let root = fixture();
    let dir = root.path();
    let case: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/cli-parity/fixture/status-metrics.json"
    )))
    .unwrap();
    let mut keymap = km(dir);
    keymap["run"] = json!({"effort":case["effort"], "nodes":{}});
    fs::write(wgd(dir).join("keymap.json"), keymap.to_string()).unwrap();
    fs::write(
        wgd(dir).join("journal.jsonl"),
        format!("{}\n", case["journal"]),
    )
    .unwrap();
    let expected = case["stdout"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let mut oracle = Command::new("python3");
    oracle.args([
        "-IB",
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tests/cli-parity/reference/wg.py"
        ),
    ]);
    for command in [&mut Command::new(BIN), &mut oracle] {
        let output = command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", dir)
            .env("WG_CONFIG", dir.join("config"))
            .args(["status", "--metrics"])
            .arg(dir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    }
}

#[test]
fn mapped_changes_persist_after_credential_failure() {
    let root = fixture();
    let dir = root.path();
    for (mode, args) in [
        ("set", vec!["a", "branch=wg/example"]),
        ("reset", vec!["a"]),
    ] {
        let o = Command::new(BIN)
            .env_clear()
            .env("HOME", dir)
            .env("WG_CONFIG", dir.join("config"))
            .args(["run", mode])
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success());
        assert!(String::from_utf8_lossy(&o.stderr).contains("node card not updated"));
        let data = km(dir);
        assert!(data["nodes"]["a"]["card"].is_null());
        assert_eq!(
            data["run"]["nodes"]["a"]["branch"].as_str(),
            (mode == "set").then_some("wg/example")
        );
    }
}
#[test]
fn mapped_card_retry_and_reset() {
    // Isolate config discovery from the developer's installation and other tests.
    let Ok(path) = std::env::var("WG_TEST_CARD_DIR") else {
        let root = fixture();
        assert!(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "mapped_card_retry_and_reset"])
                .env("WG_TEST_CARD_DIR", root.path())
                .env("WG_CONFIG", root.path().join("config"))
                .status()
                .unwrap()
                .success()
        );
        return;
    };
    struct Cards {
        requests: Vec<(Option<String>, String)>,
    }
    impl CardWriter for Cards {
        fn write(&mut self, id: &str, previous: Option<&str>, body: &str) -> io::Result<String> {
            assert_eq!(id, "issue-a");
            self.requests
                .push((previous.map(String::from), body.to_owned()));
            if self.requests.len() == 1 {
                return Err(io::Error::other("temporary read failure"));
            }
            Ok(format!("card-{}", self.requests.len()))
        }
    }
    let dir = Path::new(&path);
    let mut cards = Cards { requests: vec![] };
    let run = |mode: &str, cards: &mut Cards| {
        let mut args = vec!["run", mode, &path, "a"];
        if mode == "set" {
            args.push("branch=wg/example")
        }
        assert_eq!(
            command(args.into_iter().map(String::from).collect(), Some(cards)),
            ExitCode::SUCCESS
        );
    };
    run("set", &mut cards);
    assert!(km(dir)["nodes"]["a"]["card"].is_null());
    assert_eq!(km(dir)["run"]["nodes"]["a"]["branch"], "wg/example");
    run("set", &mut cards);
    assert_eq!(
        km(dir)["nodes"]["a"]["card"],
        json!({"id":"card-2","sha":"4607013abae94fb05e74a79159b6ad5b43f8416f2b9b83703d6620c6be6f9ebb"})
    );
    run("set", &mut cards);
    assert_eq!(cards.requests.len(), 2);
    run("reset", &mut cards);
    assert_eq!(cards.requests[2].0.as_deref(), Some("card-2"));
    assert_eq!(km(dir)["nodes"]["a"]["card"]["id"], "card-3");
    assert!(km(dir)["run"]["nodes"]["a"].is_null());
}
#[test]
fn journal_recovery_and_invalid_graph_match_reference() {
    let roots = [fixture(), fixture()];
    let mut results = vec![];
    for (i, root) in roots.iter().enumerate() {
        let dir = root.path();
        let mut results_for_dir = vec![];
        fs::write(wgd(dir).join("journal.1.jsonl"),r#"{"time":"2019-01-01","command":"run set","kind":"baseline","changes":{},"run":{"effort":{"base":"one"},"nodes":{"deleted":{"obsolete":"yes"}}}}"#).unwrap();
        for args in [
            "log . --since 2020-01-01",
            "run rebuild .",
            "run rebuild . --apply",
            "run show . --json",
            "run set . merge branch=two",
            "run reset . merge",
            "log . --times",
            "check .",
        ] {
            if args == "check ." {
                let path = wgd(dir).join("plan.json");
                let mut p: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                p["nodes"][0]["title"] = "".into();
                p["edges"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"from":"a","to":"merge"}));
                fs::write(path, p.to_string()).unwrap();
            }
            let mut cmd = if i == 0 {
                let mut c = Command::new("python3");
                c.args([
                    "-I",
                    concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../tests/cli-parity/reference/wg.py"
                    ),
                ]);
                c
            } else {
                Command::new(BIN)
            };
            let o = cmd
                .current_dir(dir)
                .env("WG_CONFIG", dir.join("config"))
                .args(args.split_whitespace())
                .output()
                .unwrap();
            results_for_dir.push((args, o.status.code(), o.stdout, o.stderr, km(dir)));
        }
        results.push(results_for_dir);
    }
    for (a, b) in results[0].iter().zip(&results[1]) {
        assert_eq!(a, b)
    }
}

#[test]
fn hosted_baselines_survive_two_rotations_and_a_torn_generation() {
    let root = fixture();
    let dir = root.path();
    let folder = wgd(dir);
    let journal = folder.join("journal.jsonl");
    let previous = folder.join("journal.1.jsonl");
    let mut original = km(dir);
    let row = json!({"state":"failed","binding":{"agent_name":"fixture"}});
    let effort = json!({"autostart":"schedule-1"});
    original["run"]["hosted"]["testhost"] = json!({"nodes":{"a":row},"effort":effort});
    fs::write(folder.join("keymap.json"), original.to_string()).unwrap();
    let invoke = |args: &[&str]| {
        let output = Command::new(BIN)
            .env_clear()
            .env("HOME", dir)
            .env("WG_CONFIG", dir.join("config"))
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    for wave in ["a", "merge"] {
        let mut file = fs::OpenOptions::new().write(true).open(&journal).unwrap();
        use std::io::{Seek, Write};
        file.seek(std::io::SeekFrom::End(0)).unwrap();
        file.write_all(&vec![b' '; 5 * 1024 * 1024]).unwrap();
        file.write_all(b"\n").unwrap();
        invoke(&["run", "set", ".", "@effort", &format!("wave={wave}")]);
        let lines = fs::read_to_string(&journal).unwrap();
        assert!(
            lines.lines().any(|line| {
                serde_json::from_str::<Value>(line)
                    .is_ok_and(|entry| entry["kind"] == "hosted-baseline")
            }),
            "{lines}"
        );
    }
    let complete = fs::read_to_string(&journal).unwrap();
    invoke(&["run", "rebuild", ".", "--apply"]);
    assert_eq!(km(dir)["run"]["hosted"], original["run"]["hosted"]);

    // Leave the legacy baseline but omit the hosted baseline that the frame promises.
    fs::write(&previous, complete).unwrap();
    let torn = [
        json!({"kind":"hosted-generation","hosts":["testhost"]}),
        json!({"kind":"baseline","time":"2026-01-01","command":"run set","key":"@baseline",
               "changes":{},"run":{"effort":{"wave":"torn"},"nodes":{}}}),
        json!({"kind":"run","time":"2026-01-01","command":"run set","key":"@effort",
               "changes":{"wave":[null,"also torn"]}}),
    ]
    .map(|row| row.to_string())
    .join("\n");
    fs::write(&journal, torn).unwrap();
    invoke(&["run", "rebuild", ".", "--apply"]);
    assert_eq!(km(dir)["run"]["effort"]["wave"], "merge");
    assert_eq!(km(dir)["run"]["hosted"], original["run"]["hosted"]);
}

#[test]
fn run_reset_deletes_the_selected_hosted_row_without_copying_it_to_orca() {
    let root = fixture();
    let dir = root.path();
    let mut original = km(dir);
    original["run"]["hosted"]["testhost"]["nodes"]["a"] = json!({"state":"failed"});
    fs::write(wgd(dir).join("keymap.json"), original.to_string()).unwrap();
    let records = [
        json!({"kind":"hosted-generation","hosts":["testhost"]}),
        json!({"kind":"baseline","time":"2026-01-01","key":"@baseline","changes":{},
               "run":{"effort":{},"nodes":{}}}),
        json!({"kind":"hosted-baseline","host":"testhost","nodes":{"a":{"state":"failed"},"merge":{}},
               "effort":{}}),
    ];
    fs::write(
        wgd(dir).join("journal.jsonl"),
        records
            .iter()
            .map(|record| format!("{record}\n"))
            .collect::<String>(),
    )
    .unwrap();
    for args in [
        ["run", "reset", ".", "a"],
        ["run", "rebuild", ".", "--apply"],
    ] {
        let output = Command::new(BIN)
            .env_clear()
            .env("HOME", dir)
            .env("WG_CONFIG", dir.join("config"))
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        let actual = km(dir);
        assert!(actual["run"].get("hosted").is_none());
        assert!(actual["run"]["nodes"]["a"].is_null());
    }
}

#[test]
fn legacy_fields_stay_in_the_orca_store_across_workflow_writes() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tests/cli-parity/reference/host_storage_trial.py");
    assert!(
        Command::new("python3")
            .arg("-IB")
            .arg(fixture)
            .args(["legacy-rows", BIN])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn contract_write_uses_the_selected_checkout() {
    let root = tempfile::tempdir().unwrap();
    let skill = root.path().join("skills/work-graph");
    fs::create_dir_all(&skill).unwrap();
    let scripts = root.path().join("tests/cli-parity/reference");
    fs::create_dir_all(&scripts).unwrap();
    let oracle = scripts.join("wg.py");
    fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tests/cli-parity/reference/wg.py"
        ),
        &oracle,
    )
    .unwrap();
    let path = skill.join("contract.json");
    for stale in [false, true] {
        let mut expected = Vec::new();
        for python in [true, false] {
            if stale {
                fs::write(&path, b"outdated contract").unwrap();
            }
            let mut cmd = if python {
                let mut cmd = Command::new("python3");
                cmd.arg("-I").arg(&oracle);
                cmd
            } else {
                Command::new(BIN)
            };
            let o = cmd
                .current_dir(root.path())
                .env("WG_CONFIG", root.path().join("config"))
                .args(["contract", "--write"])
                .output()
                .unwrap();
            assert!(o.status.success());
            assert!(o.stdout.is_empty());
            assert!(o.stderr.is_empty());
            let bytes = fs::read(&path).unwrap();
            if python {
                expected = bytes;
            } else {
                let contract: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(
                    contract["setup"]["workspace_issue_labels"],
                    serde_json::json!(["answered"])
                );
                assert_eq!(bytes, expected);
            }
            fs::remove_file(&path).unwrap();
        }
    }
}

#[test]
fn reviewed_command_parity() {
    assert!(
        Command::new("python3")
            .args([
                "-IB",
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../tests/cli-parity/local-regressions.py"
                ),
                BIN
            ])
            .status()
            .unwrap()
            .success()
    );
}

/// `wg check` on merge-point branch phases (ordering.md "Merge-point branch") prints the same errors and
/// warnings as the reference.
#[test]
fn merge_point_branch_check_matches_reference() {
    let task = |k: &str, extra: Value| {
        let mut n = json!({"key": k, "kind": "task", "phase": "1", "title": k, "lane": "one"});
        n.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        n
    };
    let other = |k: &str, kind: &str| json!({"key": k, "kind": kind, "phase": "1", "title": k});
    let edges = |pairs: &[(&str, &str)]| {
        Value::Array(
            pairs
                .iter()
                .map(|(a, b)| json!({"from": a, "to": b}))
                .collect(),
        )
    };
    let integration = json!({"role": "integration", "lane": null});
    let shaped = |phase: Value, nodes: Vec<Value>, pairs: &[(&str, &str)]| json!({"effort": {"name": "Example", "workspace": "default", "team": "EX"}, "phases": [phase], "nodes": nodes, "edges": edges(pairs)});
    let core = |first: Value| {
        vec![
            first,
            other("mp", "merge-point"),
            other("sp", "ship-point"),
            other("qa", "ops"),
            task("merge", integration.clone()),
            other("deploy", "ops"),
        ]
    };
    let good = [
        ("mp", "a"),
        ("qa", "mp"),
        ("merge", "qa"),
        ("deploy", "merge"),
        ("sp", "deploy"),
    ];
    let mp_phase = json!({"key": "1", "target": "mp/topic-p1"});
    let mut release_nodes = core(task("a", json!({"role": "hotfix"})));
    release_nodes.push(task("sync", json!({"role": "sync"})));
    let plans = [
        shaped(mp_phase.clone(), core(task("a", json!({}))), &good),
        shaped(
            mp_phase.clone(),
            core(task("a", json!({}))),
            &[
                ("mp", "a"),
                ("qa", "mp"),
                ("merge", "mp"),
                ("deploy", "merge"),
                ("sp", "deploy"),
                ("sp", "qa"),
            ],
        ),
        shaped(
            json!({"key": "1", "target": "mp/topic-p1", "base": "release"}),
            release_nodes.clone(),
            &[good.as_slice(), &[("sync", "merge"), ("sp", "sync")]].concat(),
        ),
        shaped(
            json!({"key": "1", "target": "mp/topic-p1", "base": "release"}),
            release_nodes,
            &[good.as_slice(), &[("sync", "mp"), ("sp", "sync")]].concat(),
        ),
        shaped(
            json!({"key": "1", "target": "mp/topic-p1", "base": "feature"}),
            core(task("a", json!({}))),
            &good,
        ),
        shaped(
            json!({"key": "1", "target": "main"}),
            vec![
                task("a", json!({})),
                task("b", json!({})),
                other("mp", "merge-point"),
                other("sp", "ship-point"),
            ],
            &[("mp", "a"), ("mp", "b"), ("sp", "mp")],
        ),
        shaped(
            json!({"key": "1", "target": "main", "base": "main"}),
            vec![
                task("a", json!({})),
                other("mp", "merge-point"),
                other("sp", "ship-point"),
            ],
            &[("mp", "a"), ("sp", "mp")],
        ),
    ];
    let reference = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/cli-parity/reference/wg.py"
    );
    for p in plans {
        let mut outputs = vec![];
        for native in [false, true] {
            let root = fixture();
            let dir = root.path();
            fs::write(wgd(dir).join("plan.json"), p.to_string()).unwrap();
            let mut cmd = if native {
                Command::new(BIN)
            } else {
                let mut c = Command::new("python3");
                c.args(["-I", reference]);
                c
            };
            let o = cmd
                .current_dir(dir)
                .env("WG_CONFIG", dir.join("config"))
                .args(["check", "."])
                .output()
                .unwrap();
            outputs.push((
                o.status.code(),
                String::from_utf8_lossy(&o.stdout).into_owned(),
            ));
        }
        assert_eq!(outputs[0], outputs[1], "plan {p}");
        assert!(
            !outputs[0].1.is_empty() || outputs[0].0 == Some(0),
            "plan {p}"
        );
    }
}

fn wgd(dir: &std::path::Path) -> std::path::PathBuf {
    let folder = dir.join(".wg");
    std::fs::create_dir_all(&folder).unwrap();
    folder
}
