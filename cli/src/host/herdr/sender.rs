//! Local herdr sender. The Orca sender uses its existing plugin and exchange.
use super::*;
use crate::{
    automation::{activity, arguments::Agents, machine::*, production::Effort, scheduled, sender},
    host::{
        ScheduleKind, SenderHealth,
        fill::{
            duties,
            mailbox::{Kind, Mailbox, Message, Worker, stable_id},
        },
        open_hosts,
    },
    linear::Installation,
};
use chrono::{DateTime, Utc};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::Instant,
};

type SenderResult<T> = machine::Result<T>;

fn state_path() -> SenderResult<PathBuf> {
    Ok(home()?.join(".local/state/work-graph/agents-herdr.json"))
}

fn registered_marker() -> SenderResult<Value> {
    use crate::host::{Marker, read_marker};
    let path = home()?.join(crate::host::MARKER_PATH);
    match read_marker(
        &path,
        |path| fs::symlink_metadata(path).map(|_| ()),
        |path| fs::read(path),
    ) {
        Marker::Present(marker) => Ok(marker["hosts"][NAME].clone()),
        Marker::Missing => Ok(Value::Null),
        Marker::Unreadable => Err("hosts.json cannot be read".into()),
    }
}

struct SessionAgents {
    rows: Vec<Value>,
}

fn read_session(name: &str, is_running: bool) -> SenderResult<SessionAgents> {
    if !is_running {
        super::ENTRY
            .host
            .ensure_running(&json!({"herdr_session":name}))
            .into_result()
            .map_err(|_| format!("herdr session {name} is not running and could not be started"))?;
        eprintln!("ok agents: started herdr session {name}");
    }
    let rows = Error::outcome(Target::Session(name.into()).agent_list()).into_result()?;
    Ok(SessionAgents { rows })
}

fn configured_sessions(marker: &Value, requested: Option<&str>) -> BTreeSet<String> {
    let mut sessions = marker["sessions"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, _)| name.clone())
        .collect::<BTreeSet<_>>();
    if let Some(name) = requested {
        sessions.insert(name.into());
    } else if (super::ENTRY.detect)() || sessions.is_empty() {
        sessions.insert(session());
    }
    sessions
}

pub(crate) fn run_sender(args: &Agents) -> SenderResult<u8> {
    crate::host::gate();
    let program = scheduled_program()?;
    let install = Installation::load()?;
    if args.install || args.uninstall {
        if args.install {
            let session = args.hosted.session.clone().unwrap_or_else(super::session);
            crate::host::presence::record_session(&session, None)?;
        }
        println!(
            "{}",
            scheduled::sender_schedule(install.config.settings(), NAME, &program, args.uninstall)?
        );
        return Ok(0);
    }
    let path = state_path()?;
    let lock = state_lock(&path)?;
    if args.wait {
        lock.lock()?;
    } else if let Err(error) = lock.try_lock() {
        match error {
            fs::TryLockError::WouldBlock => {
                println!("skipped: a herdr sender is already running");
                return Ok(0);
            }
            fs::TryLockError::Error(error) => return Err(error.into()),
        }
    }
    let exe = env::current_exe()?;
    let stamp = |path: &Path| fs::metadata(path).and_then(|m| m.modified()).ok();
    let initial = stamp(&program).or_else(|| stamp(&exe));
    let machine = output(
        Command::new("/usr/bin/uname").arg("-n"),
        Duration::from_secs(2),
    )?;
    let mut state = read_state(&path)?;
    let mut remote = RemoteChecks::default();
    loop {
        let cycle = std::time::Instant::now();
        if stamp(&program).or_else(|| stamp(&exe)) != initial {
            return Ok(1);
        }
        state["heartbeat"] = json!(Utc::now().to_rfc3339());
        save_state(&path, &state)?;
        let result = pass(args, machine.trim(), &mut state, &mut remote);
        save_state(&path, &state)?;
        if args.once {
            return result.map(|()| 0);
        }
        if let Err(error) = result {
            eprintln!("warn agents: {error}");
        }
        thread::sleep(Duration::from_secs(10).saturating_sub(cycle.elapsed()));
    }
}

fn pass(
    args: &Agents,
    machine: &str,
    state: &mut Value,
    remote: &mut RemoteChecks,
) -> SenderResult<()> {
    let install = Installation::load()?;
    let settings = install.config.settings();
    let marker = registered_marker()?;
    let names = configured_sessions(&marker, args.hosted.session.as_deref());
    let session_count = names.len();
    let mut dirs = plans(&sender::roots(settings, &args.root)?)?;
    dirs.extend(
        marker["plans"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|path| Path::new(path).canonicalize().ok())
            .filter(|dir| crate::state::files(dir).join("keymap.json").is_file()),
    );
    let running: BTreeMap<_, _> = match Error::outcome(session_inventory()).into_result() {
        Ok(sessions) => {
            state["session_list_error"] = Value::Null;
            sessions.into_iter().collect()
        }
        Err(error) => {
            let error = format!("herdr session list failed: {error}");
            state["session_list_error"] = json!(error);
            return Err(error.into());
        }
    };
    let mut sessions = BTreeMap::new();
    let mut unavailable = serde_json::Map::new();
    for name in names {
        match read_session(&name, running.get(&name) == Some(&true)) {
            Ok(agents) => {
                sessions.insert(name, agents);
            }
            Err(error) => {
                eprintln!("warn agents: {error}");
                unavailable.insert(name, json!(error.to_string()));
            }
        }
    }
    state["unavailable"] = json!(unavailable);
    let mut machines = BTreeSet::new();
    let now = Utc::now();
    for dir in &dirs {
        let effort = match Effort::read_local(&install, dir) {
            Ok(effort) => effort,
            Err(error) => {
                eprintln!("warn agents: {}: {error}", dir.display());
                continue;
            }
        };
        let key = dir.to_str().ok_or("invalid plan directory")?;
        let entry = &mut state["plans"][key];
        let km = &effort.km;
        if publishing(effort.dir, km, &sessions, session_count) != Some(true) {
            continue;
        }
        machines.extend(crate::host::rows(km).filter_map(|(host, _, row)| {
            (host == NAME)
                .then(|| row["binding"]["herdr_machine"].as_str())
                .flatten()
                .map(str::to_owned)
        }));
        // Run local mail and each due duty before any WebSocket exchanges.
        if let Err(error) = watch_local_mail(dir, km, now) {
            eprintln!("warn mail: {key}: {error}");
        }
        let store = &km["run"]["hosted"][NAME]["effort"];
        for (field, kind) in [
            ("autostart", ScheduleKind::Autostart),
            ("health_automation", ScheduleKind::Health),
        ] {
            let record = &store[field];
            if !record.is_object()
                || entry[field]
                    .as_i64()
                    .is_some_and(|at| now.timestamp() - at < 300)
            {
                continue;
            }
            entry[field] = json!(now.timestamp());
            let outcome = if sessions.contains_key(text(&record["herdr_session"])) {
                duties::run(
                    super::ENTRY.host,
                    dir,
                    record,
                    &km["run"]["effort"]["health_worktree"],
                    kind,
                    settings,
                )
                .unwrap_or_else(|error| format!("fail: {error}"))
            } else {
                format!(
                    "skip: herdr session {} is not running and could not be started",
                    text(&record["herdr_session"])
                )
            };
            eprintln!("{key}: {outcome}");
        }
    }
    for dir in &dirs {
        let key = dir.to_str().ok_or("invalid plan directory")?;
        let Ok(effort) = Effort::read_local(&install, dir) else {
            continue;
        };
        let entry = &mut state["plans"][key];
        let Some(publisher) = publication(
            publishing(effort.dir, &effort.km, &sessions, session_count),
            entry,
        ) else {
            continue;
        };
        if let Err(error) = publish_effort(
            &effort,
            machine,
            &sessions,
            entry,
            publisher,
            settings["agent_replies"] == true,
            args.once,
        ) {
            eprintln!("warn link: {key}: {error}");
        }
    }
    for (machine, result) in remote.run(machines, Duration::from_secs(20), |machine| {
        Error::outcome(Target::Machine(machine).agent_list())
            .into_result()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }) {
        if let Err(error) = result {
            eprintln!("warn agents: herdr machine {machine}: {error}");
        }
    }
    Ok(())
}

/// An unreadable session cannot prove that the last coordinator left.
fn publishing(
    dir: &Path,
    km: &Value,
    sessions: &BTreeMap<String, SessionAgents>,
    expected_sessions: usize,
) -> Option<bool> {
    let open = open_hosts(km);
    if !open.is_empty() {
        return Some(open.len() == 1 && open.contains_key(NAME));
    }
    if sessions.values().any(|session| {
        session
            .rows
            .iter()
            .any(|agent| is_coordinator(agent, dir) && agent["agent_status"] != "done")
    }) {
        return Some(true);
    }
    (sessions.len() == expected_sessions).then_some(false)
}

fn is_coordinator(agent: &Value, plan: &Path) -> bool {
    agent["name"]
        .as_str()
        .is_some_and(|name| name.starts_with("wgc-") && valid_name(name))
        && agent["pane_id"]
            .as_str()
            .is_some_and(|pane| !pane.is_empty())
        && agent["cwd"].as_str().is_some_and(|cwd| {
            let cwd = Path::new(cwd);
            cwd == plan || cwd.canonicalize().is_ok_and(|path| path == plan)
        })
}

fn publication(publisher: Option<bool>, entry: &Value) -> Option<bool> {
    publisher.filter(|&publisher| publisher || entry["published"] == true)
}

type RemoteResult = (String, std::result::Result<(), String>);

#[derive(Default)]
struct RemoteChecks {
    pending: BTreeSet<String>,
    channel: Option<(mpsc::Sender<RemoteResult>, Receiver<RemoteResult>)>,
}

impl RemoteChecks {
    fn run(
        &mut self,
        machines: BTreeSet<String>,
        budget: Duration,
        probe: impl Fn(String) -> std::result::Result<(), String> + Clone + Send + 'static,
    ) -> Vec<RemoteResult> {
        let (tx, rx) = self.channel.get_or_insert_with(mpsc::channel);
        let mut results = Vec::new();
        while let Ok((machine, result)) = rx.try_recv() {
            self.pending.remove(&machine);
            results.push((machine, result));
        }
        for machine in machines {
            if results.iter().any(|(finished, _)| finished == &machine)
                || !self.pending.insert(machine.clone())
            {
                continue;
            }
            let send = tx.clone();
            let probe = probe.clone();
            thread::spawn(move || {
                let result = probe(machine.clone());
                let _ = send.send((machine, result));
            });
        }
        let end = Instant::now() + budget;
        while !self.pending.is_empty() {
            match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok((machine, result)) => {
                    self.pending.remove(&machine);
                    results.push((machine, result));
                }
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
        results
    }
}

fn watch_local_mail(dir: &Path, km: &Value, now: DateTime<Utc>) -> SenderResult<()> {
    let mut local = km.clone();
    if let Some(nodes) = local["run"]["hosted"][NAME]["nodes"].as_object_mut() {
        nodes.retain(|_, row| row["binding"]["herdr_machine"].is_null());
    }
    crate::host::watch_mail(super::ENTRY.host, dir, &local)?;
    Mailbox::at(dir).prune_page_replies(now)?;
    for (host, _, row) in crate::host::rows(&local) {
        if host == NAME
            && let Some(path) = row["path"]
                .as_str()
                .map(Path::new)
                .filter(|path| path.is_dir())
        {
            Mailbox::at(path).prune_page_replies(now)?;
        }
    }
    Ok(())
}

struct ReplyTarget {
    row: Value,
    binding: Value,
    path: PathBuf,
    dispatch: Option<String>,
}

fn agent_rows(
    effort: &Effort<'_>,
    machine: &str,
    sessions: &BTreeMap<String, SessionAgents>,
) -> SenderResult<Vec<ReplyTarget>> {
    let mut rows = Vec::new();
    let plan = effort.dir.canonicalize()?;
    let single_coordinator = sessions
        .values()
        .flat_map(|session| &session.rows)
        .filter(|agent| is_coordinator(agent, &plan))
        .take(2)
        .count()
        == 1;
    for (session, inventory) in sessions {
        for agent in &inventory.rows {
            let (Some(name), Some(path)) = (
                agent["name"].as_str().filter(|name| valid_name(name)),
                agent["cwd"].as_str(),
            ) else {
                continue;
            };
            let Ok(path) = Path::new(path).canonicalize() else {
                continue;
            };
            let binding = json!({"host":NAME,"herdr_session":session,"agent_name":name,
                "tab":agent["tab_id"], "pane":agent["pane_id"], "workspace":agent["workspace_id"]});
            let (key, dispatch) = if path == plan {
                if !single_coordinator || !is_coordinator(agent, &plan) {
                    continue;
                }
                (None, None)
            } else {
                let expected = crate::host::rows(&effort.km).find(|(host, _, row)| {
                    *host == NAME
                        && row["binding"]["herdr_machine"].is_null()
                        && row["binding"]["herdr_session"] == *session
                        && row["binding"]["agent_name"] == name
                        && row["binding"]["pane"] == binding["pane"]
                        && row["path"].as_str().is_some_and(|candidate| {
                            Path::new(candidate)
                                .canonicalize()
                                .is_ok_and(|candidate| candidate == path)
                        })
                });
                if let Some((_, key, row)) = expected {
                    let Some(dispatch) = row["dispatch"].as_str() else {
                        continue;
                    };
                    (Some(key), Some(dispatch.to_owned()))
                } else if path.parent()
                    == Some(crate::state::files(&plan).join("reviewers").as_path())
                {
                    let binding_path = path.join(".wg/agent-binding.json");
                    let saved = match read_state(&binding_path) {
                        Ok(saved) => saved,
                        Err(error) => {
                            eprintln!("warn agents: {}: {error}", binding_path.display());
                            continue;
                        }
                    };
                    if saved["herdr_session"] != *session
                        || saved["agent_name"] != name
                        || saved["pane"] != binding["pane"]
                    {
                        continue;
                    }
                    (Some("@reviewer"), Some(name.to_owned()))
                } else {
                    continue;
                }
            };
            if !binding["pane"].is_string() {
                continue;
            }
            let said =
                Error::outcome(Target::Session(session.into()).tail(name, "recent-unwrapped"))
                    .into_result()
                    .unwrap_or_default();
            let row = json!({
                "id":format!("herdr:{machine}:{session}:{name}"), "agent_host":NAME, "ready":ready(agent),
                "role":if key.is_some() {"worker"} else {"coordinator"}, "key":key,
                "issue":key.and_then(|key| effort.km["nodes"][key]["identifier"].as_str()),
                "agent":agent["agent"], "state":agent["agent_status"], "title":activity::shortened(text(&agent["terminal_title_stripped"]),120),
                "said":activity::shortened(&said,500), "at":Utc::now().to_rfc3339(),
            });
            rows.push(ReplyTarget {
                row,
                binding,
                path,
                dispatch,
            });
        }
    }
    Ok(rows)
}

fn publish_effort(
    effort: &Effort<'_>,
    machine: &str,
    sessions: &BTreeMap<String, SessionAgents>,
    entry: &mut Value,
    publisher: bool,
    replies: bool,
    once: bool,
) -> SenderResult<()> {
    let targets = if publisher {
        agent_rows(effort, machine, sessions)?
    } else {
        Vec::new()
    };
    let rows: Vec<_> = targets.iter().map(|target| &target.row).collect();
    if once {
        println!("{}", json!(rows));
    }
    let (link, _, sender_id) = sender::link(effort)?;
    let sender_id = format!("{:x}", Sha256::digest(format!("{sender_id}:{NAME}")));
    let mut frame = json!({"agents":rows,"agent_host":NAME,"ownerEpoch":entry["ownerEpoch"].as_u64().unwrap_or(0)});
    if publisher {
        frame["takeover"] = json!(true);
        frame["replies"] = json!(replies);
        if replies {
            frame["sender"] = json!(&sender_id[..12]);
        }
    } else {
        frame["release"] = json!(true);
    }
    let epoch = link.send_hosted_agents(frame, |reply| {
        deliver_reply(super::ENTRY.host, effort.dir, &targets, reply)
    })?;
    record_epoch(entry, publisher, epoch);
    Ok(())
}

fn record_epoch(entry: &mut Value, publisher: bool, epoch: u64) {
    let previous = entry["ownerEpoch"].as_u64().unwrap_or(0);
    entry["ownerEpoch"] = json!(epoch);
    // A release at an old epoch may need one more exchange with the current epoch.
    entry["published"] = json!(publisher || epoch != previous);
}

fn deliver_reply(host: &dyn Host, effort: &Path, targets: &[ReplyTarget], reply: &Value) -> Value {
    let id = &reply["id"];
    let refused = || json!({"id":id,"status":"refused","reason":"answer this agent in herdr"});
    let Some(target) = targets
        .iter()
        .find(|target| target.row["id"] == reply["agent"])
    else {
        return refused();
    };
    let body: String = text(&reply["body"])
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect();
    if body.trim().is_empty() || body.chars().count() > 4000 {
        return json!({"id":id,"status":"refused","reason":"Invalid reply text"});
    }
    let mailbox = Mailbox::at(&target.path);
    let message_id = stable_id(&["page-reply", text(id)]);
    let result = (|| -> SenderResult<Option<bool>> {
        let _effort_lock = Mailbox::at(effort).lock()?;
        let _worker_lock = target
            .dispatch
            .as_ref()
            .map(|_| mailbox.lock())
            .transpose()?;
        let dispatch = target.dispatch.as_deref().unwrap_or("coordinator");
        if target.dispatch.is_some()
            && !Worker::at(&target.path)?.is_some_and(|worker| {
                worker.dispatch == dispatch
                    && worker.host == NAME
                    && worker.effort == effort
                    && target.row["key"] == worker.node
            })
        {
            return Ok(None);
        }
        if !host.ready_for_input(&target.binding) {
            return Ok(None);
        }
        mailbox.receive(&Message::new(
            message_id.clone(),
            Kind::PageReply,
            dispatch,
            target.dispatch.is_some(),
            json!({"text":body}),
        ))?;
        let nudge = if target.dispatch.is_some() {
            "wg: new mail. Run wg mail read.".into()
        } else {
            format!(
                "wg: new mail. Run wg next {}.",
                quote(&effort.to_string_lossy())
            )
        };
        let prompted = host.prompt(&target.binding, &nudge);
        if matches!(prompted, Outcome::Done(()) | Outcome::Unconfirmed(_, _)) {
            mailbox.record_nudge(Utc::now().timestamp())?;
        }
        Ok(Some(matches!(prompted, Outcome::Done(()))))
    })();
    match result {
        Ok(None) => refused(),
        Ok(Some(true)) => json!({"id":id,"status":"delivered","messageId":message_id}),
        _ => json!({"id":id,"status":"unconfirmed","reason":"Check herdr before you reply again"}),
    }
}

pub(crate) fn sender_health() -> SenderResult<SenderHealth> {
    let state = read_state(&state_path()?)?;
    if let Some(error) = state["session_list_error"].as_str() {
        return Ok(SenderHealth::SessionListFailed(error.into()));
    }
    if (super::ENTRY.detect)()
        && let Some(error) = state["unavailable"][session()].as_str()
    {
        return Err(error.to_owned().into());
    }
    Ok(DateTime::parse_from_rfc3339(text(&state["heartbeat"]))
        .ok()
        .map_or(SenderHealth::MissingHeartbeat, |last| {
            SenderHealth::LastRan((Utc::now().timestamp() - last.timestamp()).max(0))
        }))
}

pub(crate) fn diagnostics(config: &crate::state::Config) -> crate::diagnostics::Lines {
    let marker = match crate::host::command_marker() {
        crate::host::Marker::Missing => return Vec::new(),
        crate::host::Marker::Present(value) if value["hosts"][NAME].is_null() => return Vec::new(),
        crate::host::Marker::Present(value) => &value["hosts"][NAME],
        crate::host::Marker::Unreadable => {
            return vec![("FAIL".into(), "herdr: hosts.json cannot be read".into())];
        }
    };
    let version = output(binary().arg("--version"), Duration::from_secs(5));
    let mut lines = vec![match version {
        Ok(version) => {
            let tested = matches!(version_parts(&version), Some([0, 9, patch]) if patch >= 5);
            (
                (if tested { "ok" } else { "warn" }).into(),
                format!("herdr: {}", version.trim()),
            )
        }
        Err(error) => ("FAIL".into(), format!("herdr: {error}")),
    }];
    match Error::outcome(session_inventory()).into_result() {
        Ok(sessions) => {
            for name in configured_sessions(marker, None) {
                let running = sessions
                    .iter()
                    .any(|(session, running)| session == &name && *running);
                lines.push((
                    (if running { "ok" } else { "FAIL" }).into(),
                    format!(
                        "herdr session {name}: {}",
                        if running { "running" } else { "not running" }
                    ),
                ));
            }
        }
        Err(error) => lines.push(("FAIL".into(), format!("herdr sessions: {error}"))),
    }
    lines.push(match sender_health() {
        Ok(SenderHealth::LastRan(age)) => (
            (if age <= 120 { "ok" } else { "warn" }).into(),
            format!(
                "sender: herdr sender last ran {} ago",
                crate::automation::precheck::duration(age)
            ),
        ),
        Ok(SenderHealth::MissingHeartbeat) => (
            "warn".into(),
            "sender: herdr sender has no heartbeat".into(),
        ),
        Ok(SenderHealth::SessionListFailed(error)) => ("FAIL".into(), format!("sender: {error}")),
        Err(error) => ("FAIL".into(), format!("sender: {error}")),
    });
    lines.extend(startup::coordinator::diagnostics().unwrap_or_else(|error| {
        vec![("FAIL".into(), format!("herdr coordinator state: {error}"))]
    }));
    let mut open_work = false;
    let mut worker_kinds = BTreeSet::new();
    for path in marker["plans"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(Path::new)
    {
        match crate::state::load_keymap(path) {
            Ok(km) => {
                let open = open_hosts(&km);
                open_work |= open.contains_key(NAME);
                if open.contains_key(NAME) {
                    for (host, _, row) in crate::host::rows(&km) {
                        if host == NAME
                            && let Some(agent) = row["agent"].as_str()
                        {
                            worker_kinds.insert(agent.to_owned());
                        }
                    }
                    if let Ok(report) = config.report(Some(path)) {
                        worker_kinds.insert(
                            report["agents"]["worker"]["agent"]
                                .as_str()
                                .unwrap_or("codex")
                                .to_owned(),
                        );
                    }
                }
            }
            Err(error) => lines.push((
                "FAIL".into(),
                format!("herdr plan {}: {error}", path.display()),
            )),
        }
    }
    for agent in worker_kinds {
        let supported = super::super::shared_agent_kind(&agent).is_some();
        lines.push((
            (if supported { "ok" } else { "FAIL" }).into(),
            format!(
                "herdr trust {agent}: {}",
                if supported {
                    "worktree trust rule available"
                } else {
                    "no worktree trust rule"
                }
            ),
        ));
    }
    if open_work {
        lines.extend(check_wg_versions(config.settings()));
    }
    lines
}

fn check_wg_versions(settings: &Value) -> crate::diagnostics::Lines {
    let mut programs = executable("wg").into_iter().collect::<BTreeSet<_>>();
    let mut errors = Vec::new();
    if cfg!(target_os = "macos") {
        let plists = (|| -> SenderResult<_> {
            let tick = format!("{}.plist", text(&settings["tick_label"]));
            let tick = home()?.join("Library/LaunchAgents").join(tick);
            let (_, sender) = scheduled::sender_job(settings, NAME)?;
            Ok([tick, sender])
        })();
        match plists {
            Ok(plists) => {
                for plist in plists.into_iter().filter(|path| path.is_file()) {
                    let read = (|| -> SenderResult<PathBuf> {
                        let output = output(
                            Command::new("/usr/bin/plutil")
                                .args(["-convert", "json", "-o", "-", "--"])
                                .arg(&plist),
                            Duration::from_secs(5),
                        )?;
                        let value: Value = serde_json::from_str(&output)?;
                        value["ProgramArguments"][0]
                            .as_str()
                            .map(PathBuf::from)
                            .ok_or("missing launch program".into())
                    })();
                    match read {
                        Ok(path) => {
                            programs.insert(path);
                        }
                        Err(error) => errors.push((
                            "FAIL".into(),
                            format!("herdr rollback guard {}: {error}", plist.display()),
                        )),
                    }
                }
            }
            Err(error) => errors.push(("FAIL".into(), format!("herdr rollback guard: {error}"))),
        }
    }
    let floor = version_parts(crate::host::HOST_SUPPORT_SINCE).expect("valid host support version");
    for path in programs {
        if env::current_exe()
            .ok()
            .is_some_and(|exe| path.canonicalize().ok().as_ref() == Some(&exe))
        {
            continue;
        }
        let version = output(Command::new(&path).arg("--version"), Duration::from_secs(5));
        if !version
            .as_ref()
            .ok()
            .and_then(|value| version_parts(value))
            .is_some_and(|version| version >= floor)
        {
            errors.push((
                "FAIL".into(),
                format!(
                    "herdr rollback guard {}: requires wg {} or later",
                    path.display(),
                    crate::host::HOST_SUPPORT_SINCE
                ),
            ));
        }
    }
    errors
}

fn version_parts(text: &str) -> Option<[u64; 3]> {
    text.split_whitespace().find_map(|token| {
        let mut parts = token.trim_start_matches('v').split('.');
        let triple = [
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
        ];
        parts.next().is_none().then_some(triple)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn rollback_guard_reads_wg_version_before_target() {
        assert_eq!(
            version_parts("wg 0.9.1 aarch64-apple-darwin\n"),
            Some([0, 9, 1])
        );
    }

    #[test]
    fn herdr_waits_for_the_last_orca_row_to_close_before_taking_over() {
        let plan = Path::new("/fixture/core");
        let mut km = json!({"run": {
            "nodes":{"orca":{"state":"running"}},
            "hosted":{"herdr":{"nodes":{"hosted":{"state":"running"}}}},
        }});
        let inventory = BTreeMap::new();
        assert_eq!(publishing(plan, &km, &inventory, 1), Some(false));
        km["run"]["nodes"]["orca"]["state"] = json!("done");
        assert_eq!(publishing(plan, &km, &inventory, 1), Some(true));
    }

    #[test]
    fn an_unreadable_session_cannot_release_the_page_and_an_orca_only_effort_gets_no_frame() {
        let plan = Path::new("/fixture/core");
        let km = json!({"run":{"nodes":{"orca":{"state":"running"}}}});
        assert_eq!(
            publication(publishing(plan, &km, &BTreeMap::new(), 1), &Value::Null),
            None
        );
        let entry = json!({"published":true,"ownerEpoch":1});
        let empty = json!({"run":{}});
        assert_eq!(publishing(plan, &empty, &BTreeMap::new(), 1), None);
        assert_eq!(
            publication(publishing(plan, &empty, &BTreeMap::new(), 1), &entry),
            None
        );
        let inventory = BTreeMap::from([("duty".into(), SessionAgents { rows: Vec::new() })]);
        assert_eq!(
            publication(publishing(plan, &empty, &inventory, 1), &entry),
            Some(false)
        );
    }

    #[test]
    fn a_release_repeats_with_the_new_epoch_then_stops() {
        let mut entry = json!({"published":true,"ownerEpoch":4});
        assert_eq!(publication(Some(false), &entry), Some(false));
        record_epoch(&mut entry, false, 6);
        assert_eq!(entry["ownerEpoch"], 6);
        assert_eq!(publication(Some(false), &entry), Some(false));
        record_epoch(&mut entry, false, 6);
        assert_eq!(publication(Some(false), &entry), None);
    }

    struct TestAgent {
        ready: bool,
        nudges: Cell<usize>,
    }

    impl Host for TestAgent {
        fn name(&self) -> &'static str {
            NAME
        }
        fn ready_for_input(&self, binding: &Value) -> bool {
            self.ready && binding["pane"] == "expected-pane"
        }
        fn prompt(&self, _: &Value, line: &str) -> Outcome<()> {
            assert_eq!(line, "wg: new mail. Run wg mail read.");
            self.nudges.set(self.nudges.get() + 1);
            Outcome::Done(())
        }
    }

    #[test]
    fn a_reviewers_reply_uses_its_worker_file_without_a_node_row() {
        let root = tempfile::tempdir().unwrap();
        let effort = root.path().canonicalize().unwrap();
        let path = effort.join("reviewer");
        fs::create_dir(&path).unwrap();
        let worker = Worker {
            version: 1,
            host: NAME.into(),
            effort: effort.clone(),
            node: "@reviewer".into(),
            dispatch: "wg-0123456789ab".into(),
            job: None,
        };
        worker.save(&path).unwrap();
        let id = "herdr:machine:session:wg-0123456789ab";
        let row = json!({"id":id,"key":"@reviewer","ready":true});
        let targets = [ReplyTarget {
            row,
            binding: json!({"pane":"expected-pane"}),
            path: path.clone(),
            dispatch: Some(worker.dispatch),
        }];
        let reply = json!({"id":"page-id","agent":id,"body":"Review the tests"});
        let mut host = TestAgent {
            ready: false,
            nudges: Cell::new(0),
        };
        assert_eq!(
            deliver_reply(&host, &effort, &targets, &reply)["status"],
            "refused"
        );
        assert!(Mailbox::at(&path).inbox().unwrap().is_empty());
        assert_eq!(host.nudges.get(), 0);
        host.ready = true;
        let outcome = deliver_reply(&host, &effort, &targets, &reply);
        assert_eq!(outcome["status"], "delivered");
        assert_eq!(host.nudges.get(), 1);
        let messages = Mailbox::at(&path).inbox().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(outcome["messageId"], messages[0].id);
        assert_eq!(messages[0].body, json!({"text":"Review the tests"}));
    }

    #[test]
    fn slow_remote_work_carries_over_without_holding_the_other_machine() {
        let release = std::sync::Arc::new(std::sync::Barrier::new(2));
        let gate = release.clone();
        let mut checks = RemoteChecks::default();
        let results = checks.run(
            ["fast".into(), "slow".into()].into(),
            Duration::from_millis(250),
            move |machine| {
                if machine == "slow" {
                    gate.wait();
                }
                Ok(())
            },
        );
        assert_eq!(results, [("fast".into(), Ok(()))]);
        assert_eq!(checks.pending, ["slow".into()].into());
        release.wait();
        let completed = checks.run(["slow".into()].into(), Duration::from_secs(2), |_| {
            panic!("a pending check must finish before a second one starts")
        });
        assert_eq!(completed, [("slow".into(), Ok(()))]);
    }
}
