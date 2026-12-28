use super::*;
use serde_json::json;
use std::collections::VecDeque;

#[derive(Default)]
struct Service {
    refreshes: VecDeque<Result<Refresh, String>>,
    arrivals: VecDeque<Option<Value>>,
    received: Vec<Vec<Value>>,
    events: Vec<String>,
}

impl Coordinator for Service {
    fn receive(&mut self, interval: Duration) -> Result<Option<Value>, String> {
        assert_eq!(interval, Duration::from_secs(60));
        Ok(self.arrivals.pop_front().expect("unexpected wait"))
    }
    fn refresh(&mut self, messages: &[Value]) -> Result<Refresh, String> {
        self.received.push(messages.to_vec());
        self.refreshes.pop_front().expect("extra refresh")
    }
    fn report(&mut self, _: &Refresh, finished: bool) -> Result<(), String> {
        self.events.push(format!("report {finished}"));
        Ok(())
    }
    fn acknowledge(&mut self, ids: &[String]) {
        self.events.push(format!("ack {}", ids.join(",")));
    }
}

fn idle() -> Refresh {
    Refresh {
        complete: false,
        actionable: false,
        claims_unavailable: false,
        settled: vec![],
    }
}

#[test]
fn waits_through_read_error_and_timeout_until_an_answer_is_printed() {
    let change = json!({"type":"changed","id":"a"});
    let answer = json!({"type":"answer","id":"b"});
    let mut service = Service::default();
    service.refreshes.extend([
        Err("read failed".into()),
        Ok(Refresh {
            settled: vec!["a".into()],
            ..idle()
        }),
        Ok(idle()),
        Ok(Refresh {
            actionable: true,
            settled: vec!["b".into()],
            ..idle()
        }),
    ]);
    let interval = Duration::from_secs(60);
    service.arrivals = VecDeque::from([None, Some(change.clone()), Some(answer.clone())]);
    let mut warnings = Vec::new();
    next(
        &mut service,
        true,
        interval,
        vec![change.clone(), change.clone()],
        &mut warnings,
    )
    .unwrap();
    assert_eq!(warnings, b"warn next: read failed\n");
    assert_eq!(
        service.received,
        [vec![change.clone()], vec![change], vec![], vec![answer]]
    );
    assert_eq!(
        service.events,
        [
            "report false",
            "ack a",
            "ack a",
            "report false",
            "report true",
            "ack b"
        ]
    );
}

#[test]
fn single_read_and_terminal_states_exit_without_sleeping() {
    for (wait, refresh) in [
        (false, idle()),
        (
            true,
            Refresh {
                complete: true,
                ..idle()
            },
        ),
        (
            true,
            Refresh {
                claims_unavailable: true,
                ..idle()
            },
        ),
    ] {
        let mut service = Service::default();
        service.refreshes.push_back(Ok(refresh));
        next(
            &mut service,
            wait,
            Duration::from_secs(1),
            vec![],
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(service.events, ["report true"]);
    }
}

#[test]
fn one_shot_errors_exit_without_retry() {
    let mut service = Service::default();
    service.refreshes.push_back(Err("snapshot failed".into()));
    let result = next(
        &mut service,
        false,
        Duration::from_secs(1),
        vec![],
        &mut Vec::new(),
    );
    assert_eq!(result, Err("snapshot failed".into()));
}

#[test]
fn health_report_uses_first_fault_drops_early_reviews_and_records_published_update() {
    use super::findings::Findings;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("report");
    std::fs::write(
        &path,
        json!({"summary":"Example","findings":[
        {"kind":"stale-review","hours":24,"subject":"a","text":"Early"},
        {"kind":"worker","subject":"b","text":"Missing reply","fix":"Read the terminal"},
        {"kind":"worker","subject":"b","text":"Duplicate"}]})
        .to_string(),
    )
    .unwrap();
    let mut report = Findings::read(&path).unwrap();
    assert_eq!(report.value(), "atRisk");
    report
        .include_checks(
            &[("FAIL".into(), "link: disconnected".into())],
            temp.path(),
            100,
            false,
        )
        .unwrap();
    assert_eq!(report.value(), "offTrack");
    let body = report.body(&Default::default(), "now");
    assert!(body.contains("offTrack doctor:link: link: disconnected"));
    assert!(body.contains("Missing reply Fix: Read the terminal"));
    assert!(!body.contains("Duplicate"));
    assert!(body.contains("dropped stale-review a: 24 hours is less than 48"));
    report.save_published(temp.path(), "now", "update").unwrap();
    let row = &crate::state::load_keymap(temp.path()).unwrap()["run"]["effort"];
    assert_eq!(row["health_faults"], "doctor:link,worker:b");
    assert_eq!(row["health_update"], "update");
}

#[test]
fn failed_tick_delivery_survives_retry() {
    let mut record = json!({"members":{"old":"old"}});
    let members = json!({"new":"value"});
    let mut persisted = vec![];
    let result = scheduled::deliver_members(
        &mut record,
        members.as_object().unwrap(),
        |r| {
            persisted.push(r.clone());
            Ok(())
        },
        |_| Err("channel failed".into()),
    );
    assert!(result.is_err());
    let mut restarted = persisted.pop().unwrap();
    assert_eq!(restarted["pending"], members);
    scheduled::deliver_members(
        &mut restarted,
        members.as_object().unwrap(),
        |_| Ok(()),
        |v| {
            assert_eq!(v, [json!("value")]);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(restarted["pending"], json!({}));
}

#[test]
fn machine_commands_in_private_home() {
    // A separate test process isolates HOME, PATH and the Orca binary from concurrent tests.
    use chrono::{TimeZone, Utc};
    use std::{
        env, fs,
        os::unix::fs::PermissionsExt,
        process::Command,
        time::{Duration, Instant},
    };
    let marker = "WG_FIXTURE_MACHINE_CHILD";
    if env::var_os(marker).is_none() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let stub = home.join("orca");
        fs::write(&stub,r#"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/calls"
case "$1 $2" in
  'agent list') printf '{"result":{"agents":[{"orcaSessionId":"s","state":"waiting","agent":"sample","worktreeId":"repo::%s/test-core"}]}}\n' "$HOME";;
  'plugin list') printf '{"ok":true,"result":{"plugins":[]}}\n';;
  'plugin inspect') printf '{"ok":true,"result":{"contentHash":"hash"}}\n';;
  'plugin install') printf '{"ok":false,"error":{"code":"approval_required","data":{"command":"wg agents --install --approve example"}}}\n'; exit 1;;
  *) exit 1;;
esac
"#).unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        let result = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "automation::tests::machine_commands_in_private_home",
                "--nocapture",
            ])
            .env_clear()
            .env("HOME", &home)
            .env("ORCA_CLI_COMMAND", stub)
            .env(marker, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }

    let home = env::home_dir().unwrap();
    let dir = home.join("test-core");
    fs::create_dir(&dir).unwrap();
    let km = json!({"project":{"id":"project"},"nodes":{"a":{"id":"issue"}}});
    fs::write(dir.join("keymap.json"), km.to_string()).unwrap();
    fs::write(dir.join("plan.json"), "{}").unwrap();
    let mut out = vec![];
    let local = || {
        activity::collect(
            std::slice::from_ref(&home),
            true,
            |_| Ok(json!({"effort":{"name":"test"}})),
            |p, _, rows| {
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0]["role"], "coordinator");
                let mut seen = Default::default();
                assert!(activity::notice_entries(rows, &mut seen).is_empty());
                assert_eq!(activity::notice_entries(rows, &mut seen).len(), 1);
                let mut beat = activity::Heartbeat::default();
                let now = Instant::now();
                assert!(beat.due(rows, now, false));
                beat.sent(rows.to_vec(), now);
                assert!(!beat.due(rows, now, false));
                assert!(beat.due(rows, now + Duration::from_secs(60), false));
                assert!(beat.due(&[], now, false));
                activity::record_send(p)
            },
        )
    };
    activity::monitor(
        true,
        false,
        &env::current_exe().unwrap(),
        local,
        &mut out,
        &mut vec![],
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "test: coordinator sample waiting -: \n"
    );
    assert_eq!(
        fs::read_to_string(home.join("calls")).unwrap(),
        "agent list --environment local --json\n"
    );
    let path = home.join(".local/state/work-graph/agents.json");
    let lock = machine::state_lock(&path).unwrap();
    lock.lock().unwrap();
    let mut out = vec![];
    activity::monitor(
        false,
        false,
        &env::current_exe().unwrap(),
        || panic!(),
        &mut out,
        &mut vec![],
    )
    .unwrap();
    assert_eq!(out, b"skipped: wg agents is already running\n");

    struct TestTick;
    impl scheduled::TickServices for TestTick {
        fn refresh(
            &mut self,
            _: &std::path::Path,
            _: &mut Value,
            _: &std::path::Path,
            _: bool,
        ) -> machine::Result<String> {
            Err("fixture timeout".into())
        }
        fn archive(&mut self, paths: &[std::path::PathBuf]) -> machine::Result<()> {
            assert_eq!(paths.len(), 1);
            Ok(())
        }
    }
    let mut tick_output = vec![];
    assert_eq!(
        scheduled::tick(
            std::slice::from_ref(&home),
            false,
            &mut TestTick,
            &mut tick_output
        )
        .unwrap(),
        1
    );
    assert!(
        String::from_utf8(tick_output)
            .unwrap()
            .contains("error: fixture timeout")
    );
    let tick_path = home.join(".local/state/work-graph/tick.json");
    let tick_state = machine::read_state(&tick_path).unwrap();
    assert_eq!(
        tick_state["path-errors"][dir.to_str().unwrap()]["result"],
        "error: fixture timeout"
    );
    assert_eq!(
        fs::metadata(&tick_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let tick_lock = machine::state_lock(&tick_path).unwrap();
    tick_lock.lock().unwrap();
    let mut tick_output = vec![];
    assert_eq!(
        scheduled::tick(
            std::slice::from_ref(&home),
            false,
            &mut TestTick,
            &mut tick_output
        )
        .unwrap(),
        0
    );
    assert_eq!(tick_output, b"skipped: a tick is already running\n");

    // An agent in the worktree is not the coordinator until it runs wg next.
    let unregistered = precheck::wake(
        &dir,
        &km,
        100.,
        || Ok(precheck::Decision::Skip("nothing to do: phase 1".into())),
        |_| panic!(),
    )
    .unwrap()
    .result();
    assert_eq!(unregistered, (1, "skip: nothing to do: phase 1".into()));
    let other = home.join("other");
    fs::create_dir(&other).unwrap();
    for i in 0..3 {
        let result = precheck::wake(
            &other,
            &km,
            100. + 1000. * f64::from(i),
            || Ok(precheck::Decision::Start("pending answer".into())),
            |_| panic!(),
        )
        .unwrap();
        assert_eq!(result.result().0, 0);
    }
    assert_eq!(
        precheck::wake(
            &other,
            &km,
            3050.,
            || Ok(precheck::Decision::Start("pending answer".into())),
            |_| panic!()
        )
        .unwrap()
        .result(),
        (
            1,
            "skip: 3 starts in the last hour (limit 3); start one by hand".into()
        )
    );
    let wake = home.join(".local/state/work-graph/wake.json");
    assert_eq!(
        fs::metadata(&wake).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        machine::read_state(&wake).unwrap()[other.to_str().unwrap()]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    struct Health;
    impl precheck::HealthReads for Health {
        fn paused(&mut self) -> machine::Result<bool> {
            Ok(false)
        }
        fn complete(&mut self) -> machine::Result<bool> {
            Ok(false)
        }
        fn changed_since(&mut self, _: i64) -> machine::Result<bool> {
            Ok(false)
        }
    }
    let now = Utc.timestamp_opt(1700000000, 0).unwrap();
    assert_eq!(
        precheck::due(&dir, &km, 1., now, &mut Health)
            .unwrap()
            .result(),
        (0, "start: no check yet".into())
    );
    let km = crate::state::load_keymap(&dir).unwrap();
    assert_eq!(
        precheck::due(&dir, &km, 1., now, &mut Health)
            .unwrap()
            .result(),
        (1, "skip: the last check was 0m ago (interval 1h00m)".into())
    );
    fs::write(dir.join("orca-plugin.json"), "{}").unwrap();
    let mut message = vec![];
    let code = activity::plugin(&dir, "fixture", false, None, &mut message).unwrap();
    assert_eq!(code, 3);
    assert!(
        String::from_utf8(message)
            .unwrap()
            .contains("--approve example")
    );
    let error = machine::output(
        Command::new("/bin/sleep").arg("10"),
        Duration::from_millis(10),
    )
    .unwrap_err();
    assert!(error.to_string().contains("timed out"));
}

/// The two stalls of 2026-12-10, with a fake Orca. A reviewer in the core worktree blocked the
/// start, and an idle coordinator with a `do` line got no nudge and no replacement.
#[test]
fn wake_nudges_then_replaces_an_idle_coordinator_and_ignores_reviewers() {
    use std::{env, fs, os::unix::fs::PermissionsExt, process::Command};
    let marker = "WG_FIXTURE_WAKE_CHILD";
    if env::var_os(marker).is_none() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let stub = home.join("orca");
        fs::write(
            &stub,
            r#"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/calls"
case "$1 $2" in
  'agent list') cat "$HOME/agents.json";;
  'terminal list') printf '{"ok":true,"result":{"terminals":[{"handle":"term_coord","worktreeId":"%s","tabId":"t","leafId":"l"}]}}\n' "$(cat "$HOME/tree")";;
  'orchestration worker-show') printf '{"ok":true,"result":{"dispatch":{"processIncarnation":"structured:reviewer"}}}\n';;
  'orchestration send') if [ -f "$HOME/send-fails" ]; then echo 'error: session_caller_unknown' >&2; exit 1; fi; printf '{"ok":true,"result":{"message":{"id":"m"}}}\n';;
  *) exit 1;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        let result = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "automation::tests::wake_nudges_then_replaces_an_idle_coordinator_and_ignores_reviewers",
                "--nocapture",
            ])
            .env_clear()
            .env("HOME", &home)
            .env("ORCA_CLI_COMMAND", stub)
            .env(marker, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let home = env::home_dir().unwrap();
    let agents = |list: Value| {
        fs::write(
            home.join("agents.json"),
            json!({"result":{"agents":list}}).to_string(),
        )
        .unwrap()
    };
    let core = |name: &str| {
        let dir = home.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("plan.json"), "{}").unwrap();
        dir
    };
    let agent = |dir: &std::path::Path, id: &str, state: &str| {
        json!({"orcaSessionId":id,"state":state,"agent":"claude","kind":"chat",
            "worktreeId":format!("repo::{}", dir.display()),"paneKey":"t:l"})
    };
    let calls = || fs::read_to_string(home.join("calls")).unwrap_or_default();
    let start = || Ok(precheck::Decision::Start("ask-merge b EX-2: #7".into()));
    let now = 1796893200.;

    // Stall 1, as found: a loaded effort with no recorded coordinator, a reviewer that works in
    // its core worktree, and work to do. The reviewer does not block the start.
    let dir = core("effort-core");
    let unregistered = json!({"project":{"id":"project"},"nodes":{"a":{"id":"issue"}}});
    agents(json!([agent(&dir, "reviewer", "working")]));
    assert_eq!(
        precheck::wake(&dir, &unregistered, now, start, |_| panic!())
            .unwrap()
            .result(),
        (0, "start: ask-merge b EX-2: #7".into())
    );

    // Stall 2: the recorded coordinator is idle with a do line. Wake nudges it through Orca.
    let dir = core("other-core");
    let km = json!({"project":{"id":"project"},"nodes":{"a":{"id":"issue"}},
        "run":{"effort":{"coordinator_session":"coord","coordinator_seen":"2026-12-10T08:00:00Z"}}});
    fs::write(dir.join("keymap.json"), km.to_string()).unwrap();
    agents(json!([
        agent(&dir, "reviewer", "working"),
        agent(&dir, "coord", "done")
    ]));
    let first = precheck::wake(&dir, &km, now, start, precheck::nudge)
        .unwrap()
        .result();
    assert_eq!(
        first,
        (
            1,
            "skip: nudged the idle coordinator coord: ask-merge b EX-2: #7".into()
        )
    );
    assert!(
        calls().contains("orchestration send --to orca_session_id:coord --type handoff"),
        "{}",
        calls()
    );
    // The next wake inside the bound waits for the nudge, without a read.
    let waiting = precheck::wake(&dir, &km, now + 300., || panic!(), |_| panic!())
        .unwrap()
        .result();
    assert_eq!(
        waiting,
        (1, "skip: the coordinator coord was nudged 5m ago".into())
    );
    // No progress within the bound: wake starts a fresh coordinator and says why.
    let replaced = precheck::wake(&dir, &km, now + 660., start, |_| panic!())
        .unwrap()
        .result();
    let why = "the coordinator coord stayed idle 11m after a nudge: ask-merge b EX-2: #7";
    assert_eq!(replaced, (0, format!("start: {why}")));
    let notes =
        machine::read_state(&home.join(".local/state/work-graph/wake-nudges.json")).unwrap();
    assert_eq!(notes[format!("{}#last", dir.display())]["reason"], why);
    // The replacement releases the record, and the started coordinator gets time for its first
    // wg next.
    let released = crate::state::load_keymap(&dir).unwrap();
    assert!(released["run"]["effort"]["coordinator_session"].is_null());
    assert_eq!(released["run"]["effort"]["coordinator_released"], "coord");
    assert_eq!(
        precheck::wake(&dir, &released, now + 720., start, |_| panic!())
            .unwrap()
            .result(),
        (
            1,
            "skip: a coordinator started 1m ago and has not run wg next yet".into()
        )
    );
    // A working coordinator blocks a start.
    agents(json!([
        agent(&dir, "reviewer", "working"),
        agent(&dir, "coord", "working")
    ]));
    assert_eq!(
        precheck::wake(&dir, &km, now, || panic!(), |_| panic!())
            .unwrap()
            .result(),
        (1, "skip: the coordinator coord is working".into())
    );

    // A terminal coordinator is nudged through its pane; a failed nudge starts a fresh one.
    let dir = core("third-core");
    fs::write(home.join("tree"), format!("repo::{}", dir.display())).unwrap();
    let idle = json!({"project":{"id":"project"},"nodes":{"a":{"id":"issue"}},
        "run":{"effort":{"coordinator_session":"coord"}}});
    fs::write(dir.join("keymap.json"), idle.to_string()).unwrap();
    let mut terminal = agent(&dir, "coord", "done");
    terminal["kind"] = json!("terminal");
    agents(json!([terminal]));
    assert_eq!(
        precheck::wake(&dir, &idle, now, start, precheck::nudge)
            .unwrap()
            .result()
            .0,
        1
    );
    assert!(
        calls().contains("orchestration send --to term_coord"),
        "{}",
        calls()
    );
    let dir = core("fourth-core");
    fs::write(dir.join("keymap.json"), idle.to_string()).unwrap();
    agents(json!([agent(&dir, "coord", "done")]));
    fs::write(home.join("send-fails"), "").unwrap();
    assert_eq!(
        precheck::wake(&dir, &idle, now, start, precheck::nudge)
            .unwrap()
            .result(),
        (
            0,
            "start: the nudge to the idle coordinator coord failed (orca orchestration send: error: session_caller_unknown): ask-merge b EX-2: #7"
                .into()
        )
    );
    // Registration: the reviewer of a run row does not become the coordinator; another session
    // in the plan worktree does.
    let dir = core("fifth-core");
    let rows = json!({"project":{"id":"project"},"nodes":{"a":{"id":"issue"}},
        "run":{"nodes":{"a":{"review_dispatch":"ctx_rev"}},"effort":{}}});
    fs::write(dir.join("keymap.json"), rows.to_string()).unwrap();
    env::set_current_dir(&dir).unwrap();
    let register = |session: &str| {
        // SAFETY: this child test process runs one test on one thread.
        unsafe { env::set_var("ORCA_AGENT_SESSION_ID", session) };
        precheck::record_coordinator(&dir, chrono::Utc::now()).unwrap();
        crate::state::load_keymap(&dir).unwrap()["run"]["effort"]["coordinator_session"].clone()
    };
    assert_eq!(register("reviewer"), Value::Null);
    assert_eq!(register("coordinator"), "coordinator");
    // Nothing to do: no nudge, no start.
    assert_eq!(
        precheck::wake(
            &dir,
            &idle,
            now + 4000.,
            || Ok(precheck::Decision::Skip("nothing to do: phase 1".into())),
            |_| panic!()
        )
        .unwrap()
        .result(),
        (1, "skip: nothing to do: phase 1".into())
    );
}

#[test]
fn human_moves_get_one_reminder_per_channel_after_15_minutes_outside_quiet_hours() {
    use chrono::{TimeZone, Utc};
    let ask = [("do".to_string(), "ask-merge b EX-2: #7".to_string())];
    let held = [("wait".to_string(), "human b EX-2: merge PR #7".to_string())];
    let moves = notices::reminders(&notices::human_entries(&ask, &[]), &[]);
    assert_eq!(moves.len(), 1);
    // The same merge keeps its identity when its line changes.
    assert_eq!(
        moves.keys().collect::<Vec<_>>(),
        notices::reminders(&notices::human_entries(&held, &[]), &[])
            .keys()
            .collect::<Vec<_>>()
    );
    // Marking the PR ready is another move than merging it.
    let ready = [("do".to_string(), "ask-ready b EX-2: #7".to_string())];
    assert_ne!(
        moves.keys().collect::<Vec<_>>(),
        notices::reminders(&notices::human_entries(&ready, &[]), &[])
            .keys()
            .collect::<Vec<_>>()
    );
    let settings = json!({"quiet_hours":{"from":"21:00","to":"07:00","zone":"Europe/Berlin"}});
    let mut row = json!({});
    // 2026-12-10 12:00 in Berlin (11:00Z).
    let noon = Utc.with_ymd_and_hms(2026, 12, 10, 11, 0, 0).unwrap();
    assert!(notices::due_reminders(&mut row, &moves, 2, &settings, noon).is_empty());
    let later = noon + chrono::Duration::minutes(16);
    let due = notices::due_reminders(&mut row, &moves, 2, &settings, later);
    assert_eq!(
        due.iter()
            .map(|(n, ids)| (*n, ids.len()))
            .collect::<Vec<_>>(),
        [(0, 1), (1, 1)]
    );
    assert!(notices::due_reminders(&mut row, &moves, 2, &settings, later).is_empty());
    // A failed channel gets its move back and only that channel sends it again.
    row["reminded_1"] = json!("");
    assert_eq!(
        notices::due_reminders(&mut row, &moves, 2, &settings, later)
            .iter()
            .map(|(n, _)| *n)
            .collect::<Vec<_>>(),
        [1]
    );
    // A new move at 22:00 in Berlin waits for the morning.
    let night = Utc.with_ymd_and_hms(2026, 12, 10, 21, 0, 0).unwrap();
    let mut row = json!({});
    notices::due_reminders(&mut row, &moves, 1, &settings, night);
    let late = night + chrono::Duration::minutes(30);
    assert!(notices::due_reminders(&mut row, &moves, 1, &settings, late).is_empty());
    assert!(notices::quiet(&settings, late));
    assert!(notices::urgent("ask p9 EX-9: production outage"));
    assert!(!notices::urgent("ask p9 EX-9: regression test cleanup"));
    let morning = Utc.with_ymd_and_hms(2026, 12, 11, 6, 5, 0).unwrap();
    assert_eq!(
        notices::due_reminders(&mut row, &moves, 1, &settings, morning).len(),
        1
    );
    // A worker question counts from its own time.
    let asks = [
        json!({"id":"q","issue":"EX-3","kind":"question","body":"which?","at":"2026-12-10T10:00:00Z"}),
    ];
    let question = notices::reminders(&notices::human_entries(&[], &asks), &asks);
    let mut row = json!({});
    assert_eq!(
        notices::due_reminders(&mut row, &question, 1, &settings, noon).len(),
        1
    );
}

#[test]
fn an_effort_with_do_lines_and_no_change_for_30_minutes_is_stalled() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    std::fs::create_dir(dir.join(".wg")).unwrap();
    std::fs::write(dir.join(".wg/plan.json"), "{}").unwrap();
    std::fs::write(
        crate::state::files(dir).join("journal.jsonl"),
        json!({"key":"a","kind":"run","time":"2026-12-10T08:00:00Z","changes":{"state":[null,"running"]}})
            .to_string()
            + "\n",
    )
    .unwrap();
    let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp();
    let todo = [(
        "do".to_string(),
        "collect a EX-1: the reviewer wait ended".to_string(),
    )];
    let waits = [("wait".to_string(), "human a EX-1: merge PR #1".to_string())];
    assert!(
        notices::stalled(dir, &todo, at("2026-12-10T08:20:00Z"))
            .unwrap()
            .is_none()
    );
    assert!(
        notices::stalled(dir, &waits, at("2026-12-10T09:00:00Z"))
            .unwrap()
            .is_none()
    );
    let (changed, text) = notices::stalled(dir, &todo, at("2026-12-10T09:00:00Z"))
        .unwrap()
        .unwrap();
    assert_eq!(changed, "2026-12-10T08:00:00Z");
    assert!(
        text.starts_with("no state change for 1h00m while 1 line(s) wait"),
        "{text}"
    );
}

#[test]
fn unconfirmed_agents_stay_due_until_a_send_is_confirmed() {
    let now = std::time::Instant::now();
    let a = [json!({"id":"a"})];
    let mut beat = activity::Heartbeat::default();
    // The page can have a snapshot that it did not confirm, so an empty list is due too.
    beat.failed();
    assert!(beat.due(&[], now, false));
    beat.sent(a.to_vec(), now);
    assert!(!beat.due(&a, now, false));
    // The rows changed, the send failed, and the rows are back.
    beat.failed();
    assert!(beat.due(&a, now, false));
    beat.sent(vec![], now);
    assert!(!beat.due(&[], now + Duration::from_secs(600), false));
}

#[test]
fn a_page_without_receipts_is_asked_again_after_ten_minutes() {
    let now = std::time::Instant::now();
    let mut receipts = activity::Receipts::default();
    assert!(receipts.ask("page", now));
    receipts.answered("page", false, now).unwrap();
    assert!(!receipts.ask("page", now + Duration::from_secs(599)));
    let later = now + Duration::from_secs(600);
    assert!(receipts.ask("page", later));
    receipts.answered("page", true, later).unwrap();
    assert!(receipts.ask("page", later));
    // Silence after a confirmed send fails once. Then the page counts as an older release.
    receipts.answered("page", false, later).unwrap_err();
    receipts.answered("page", false, later).unwrap();
    assert!(!receipts.ask("page", later));
}
