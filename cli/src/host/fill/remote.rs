//! The coordinator side of a worker on another machine: SSH calls and mail exchange.
//!
//! The mail lock and the job lock of the coordinator are never held during an SSH call. Every
//! message has an ID, so a call whose reply was lost can run again without a second effect.
use super::{
    mailbox::{self, COORDINATOR, JobFiles, Kind, MACHINE_VERSION, Mailbox, Message, PlanCopy},
    nudge::RETRY_SECONDS,
    prepare::{self, Envelope, Receipt, Reply, WorkerJob},
};
use crate::{
    automation::machine,
    host::{Context, Host, Outcome},
    jobs::lifecycle::field,
    state::HerdrMachine,
};
use chrono::Utc;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    io::{Seek, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, String>;

const LIMIT: Duration = Duration::from_secs(30);
/// Setup can run for 15 minutes on the other machine, and a fetch comes before it. That machine
/// goes on alone, and each call only asks for the result.
const PREPARE_LIMIT: Duration = Duration::from_secs(20 * 60);
/// How long one call waits there. It must end before `LIMIT`.
const PREPARE_WAIT: u64 = 15;
const DOCTOR_LIMIT: Duration = Duration::from_secs(10);

/// A failed step of the work with one machine. `wg next` shows the stage.
#[derive(Clone, Debug)]
pub(in crate::host) struct Failure {
    pub stage: &'static str,
    pub error: String,
    /// The machine gave no answer.
    pub unreachable: bool,
}

impl Failure {
    pub(in crate::host) fn new(stage: &'static str, error: impl Into<String>) -> Self {
        Self {
            stage,
            error: error.into(),
            unreachable: false,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.stage, self.error)
    }
}

/// The machine of a worker row from one store. Only herdr places workers on other machines, so a
/// `machine` field in a row of another host has no meaning.
pub(crate) fn placed<'a>(host: &str, row: &'a Value) -> Option<&'a str> {
    (host == "herdr").then(|| row["machine"].as_str()).flatten()
}

/// The same for a row of `host::view`, which names its host.
pub(crate) fn label(row: &Value) -> Option<&str> {
    placed(row["host"].as_str()?, row)
}

/// The machine of the worker of one node, from the stored rows. Use this where an Orca row can
/// arrive: `label` trusts the `host` field, which an Orca row can have with its own meaning.
pub(crate) fn of_node<'a>(stored: &'a Value, key: &str) -> Option<&'a str> {
    let (host, row) = crate::host::selected_row(stored, key);
    placed(host, row)
}

/// The machine of the row that a job command changes. An Orca command changes only Orca rows, and
/// such a row can have `host` and `machine` fields of its own meaning.
pub(crate) fn of_job(row: &Value) -> Option<&str> {
    (crate::host::for_caller().name() == "herdr")
        .then(|| label(row))
        .flatten()
}

pub(super) fn of(ctx: &Context<'_>, row: &Value) -> Result<Option<HerdrMachine>> {
    label(row)
        .map(|label| ctx.install.config.herdr_machine(label))
        .transpose()
        .map_err(|e| e.to_string())
}

/// An SSH command with the limits of every call. The calls to one machine share a connection.
pub(super) fn ssh(alias: &str, remote: &str) -> Command {
    let mut command = Command::new("ssh");
    command.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=2",
    ]);
    if let Some(socket) = control_socket(alias) {
        command.args(["-o", "ControlMaster=auto", "-o", "ControlPersist=60", "-o"]);
        command.arg(format!("ControlPath={socket}"));
    }
    command.args(["--", alias, remote]);
    command
}

fn control_socket(alias: &str) -> Option<String> {
    let dir = machine::home().ok()?.join(".local/state/work-graph/ssh");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .ok()?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).ok()?;
    let socket = dir.join(mailbox::stable_id(&["ssh", alias]));
    // A socket path has room for 104 bytes, and SSH adds a suffix of 17 while it connects.
    // SSH expands % and stops at a space, so such a home gets no shared connection.
    let socket = socket.to_str()?;
    (socket.len() <= 86 && !socket.contains(['%', ' ', '"'])).then(|| socket.into())
}

/// Run one `wg` command on the machine. `changes` marks a command that changes state there:
/// after a lost reply, its result is unknown, and the caller must run it again.
fn call(
    machine: &HerdrMachine,
    stage: &'static str,
    remote: &str,
    input: Option<&str>,
    limit: Duration,
    changes: bool,
) -> std::result::Result<std::process::Output, Failure> {
    let failed = |error: String| Failure::new(stage, error);
    let stdin = match input {
        None => Stdio::null(),
        Some(text) => (|| {
            let mut file = tempfile::tempfile()?;
            file.write_all(text.as_bytes())?;
            file.rewind()?;
            std::io::Result::Ok(file.into())
        })()
        .map_err(|e| failed(e.to_string()))?,
    };
    let unknown = |error: String| Failure {
        stage,
        error: if changes {
            format!("{error}; the result on the machine is not confirmed")
        } else {
            error
        },
        unreachable: true,
    };
    let output = machine::capture_with_input(&mut ssh(&machine.ssh, remote), limit, stdin)
        .map_err(|e| {
            if e.downcast_ref::<std::io::Error>().is_some() {
                failed(e.to_string())
            } else {
                unknown(e.to_string())
            }
        })?;
    match output.status.code() {
        Some(0) => Ok(output),
        // SSH itself uses 255. A signal also leaves the result open.
        Some(255) | None => Err(unknown(machine::process_error(&output))),
        Some(_) => Err(failed(machine::process_error(&output))),
    }
}

/// Check that the machine answers, and that its wg prepares a worker as this one expects.
pub(in crate::host) fn check_version(
    machine: &HerdrMachine,
    doctor: bool,
) -> std::result::Result<(), Failure> {
    let limit = if doctor { DOCTOR_LIMIT } else { LIMIT };
    let output = call(
        machine,
        "wg mail version",
        "wg mail version",
        None,
        limit,
        false,
    )?;
    let version = String::from_utf8_lossy(&output.stdout);
    let error = match version.trim().parse::<u32>() {
        Ok(version) if version == u32::from(MACHINE_VERSION) => return Ok(()),
        Ok(version) if version < u32::from(MACHINE_VERSION) => {
            "its wg is older than the wg here: update wg on that machine"
        }
        Ok(_) => "its wg is newer than the wg here: update wg on this computer",
        Err(_) => "it gave no version number: install the same wg there",
    };
    Err(Failure::new("wg mail version", error))
}

/// Check that git there can read `origin` of the clone in an SSH session, as `wg dispatch` does.
/// Nothing can ask for a password: the session has no terminal, and git gets no prompt program.
pub(in crate::host) fn check_origin(machine: &HerdrMachine) -> std::result::Result<(), Failure> {
    let stage = "git ls-remote origin";
    let command = format!(
        "LC_ALL=C GIT_TERMINAL_PROMPT=0 GIT_ASKPASS= SSH_ASKPASS_REQUIRE=never git -C {} ls-remote origin HEAD",
        machine::quote(&machine.repo.to_string_lossy())
    );
    match call(machine, stage, &command, None, DOCTOR_LIMIT, false) {
        Ok(_) => Ok(()),
        Err(failure) if failure.unreachable => Err(failure),
        Err(failure) => {
            let no_clone = ["cannot change to", "not a git repository"]
                .iter()
                .any(|text| failure.error.contains(text));
            let error = if no_clone {
                format!(
                    "{} is not a clone on that machine. Clone the repository there, or correct `repo` of the machine in `herdr_machines`",
                    machine.repo.display()
                )
            } else {
                prepare::no_origin_access(&failure.error)
            };
            Err(Failure::new(stage, error))
        }
    }
}

pub(in crate::host) fn hostname(alias: &str) -> std::result::Result<String, String> {
    machine::output(&mut ssh(alias, "hostname"), DOCTOR_LIMIT)
        .map(|name| name.trim().to_owned())
        .map_err(|e| e.to_string())
}

/// The check before a node gets a place on a machine. It changes nothing.
pub(crate) fn admit(ctx: &Context<'_>, host: &dyn Host, label: &str) -> Result<()> {
    if host.name() != "herdr" {
        return Err(format!(
            "machine {label}: only a herdr effort can run a worker on another machine"
        ));
    }
    let machine = ctx
        .install
        .config
        .herdr_machine(label)
        .map_err(|e| e.to_string())?;
    host.resolve_machine(label)
        .into_result()
        .map_err(|e| e.to_string())?;
    check_version(&machine, false).map_err(|failure| format!("machine {label}: {failure}"))
}

/// The worktree of a node on its machine: a sibling of the clone, as on this computer.
pub(crate) fn worktree(ctx: &Context<'_>, label: &str, name: &str) -> Result<PathBuf> {
    let machine = ctx
        .install
        .config
        .herdr_machine(label)
        .map_err(|e| e.to_string())?;
    Ok(machine.repo.with_file_name(name))
}

fn plan_copy(ctx: &Context<'_>, key: &str, row: &Value) -> Result<PlanCopy> {
    let km = ctx.km()?;
    let spec = crate::state::files(ctx.dir)
        .join("specs")
        .join(format!("{key}.md"));
    let run: Value = ["branch", "parent", "lower", "pr"]
        .into_iter()
        .filter(|name| !row[*name].is_null())
        .map(|name| (name.to_owned(), row[name].clone()))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let mut effort = json!({});
    if let Some(baseline) = km["run"]["effort"].get("baseline") {
        effort["baseline"] = baseline.clone();
    }
    Ok(PlanCopy {
        key: key.into(),
        plan: ctx.plan.clone(),
        keymap: json!({"nodes":{key: km["nodes"][key]},"run":{"nodes":{key: run},"effort":effort}}),
        dispatch_spec: spec
            .is_file()
            .then(|| fs::read_to_string(&spec).map_err(|e| e.to_string()))
            .transpose()?,
    })
}

/// A job message that carries its files, because the coordinator cannot write them there.
pub(super) fn job(
    ctx: &Context<'_>,
    key: &str,
    row: &Value,
    spec: &Path,
    id: &str,
    kind: Kind,
) -> Result<Message> {
    let mut message = mailbox::job_message(
        Path::new(field(row, "path")?),
        id,
        field(row, "dispatch")?,
        kind,
    );
    message.body["files"] = json!(JobFiles {
        spec: fs::read_to_string(spec).map_err(|e| e.to_string())?,
        plan: plan_copy(ctx, key, row)?,
    });
    Ok(message)
}

/// Prepare the worktree and the first job of a worker on its machine. No single call waits for
/// the setup, and the job lock is free during each one.
pub(super) fn prepare(
    ctx: &Context<'_>,
    key: &str,
    machine: &HerdrMachine,
    row: &Value,
    spec: &Path,
    host: &str,
    setup: bool,
) -> Result<Receipt> {
    let lower = field(row, "lower")?;
    let parent = field(row, "parent")?;
    let node = ctx.node(key)?;
    let mut envelope = Envelope {
        poll: false,
        wait: PREPARE_WAIT,
        local_base: !lower.starts_with("origin/"),
        protocol: MACHINE_VERSION,
        repo: machine.repo.clone(),
        path: field(row, "path")?.into(),
        branch: field(row, "branch")?.into(),
        base: if lower.starts_with("origin/") {
            lower.into()
        } else {
            format!("origin/{lower}")
        },
        parent: crate::jobs::worktree::stacked(ctx, node).then(|| parent.to_owned()),
        agent: field(row, "agent")?.into(),
        origin: prepare::origin(ctx.dir)?,
        setup,
        spec: fs::read_to_string(spec).map_err(|e| e.to_string())?,
        job: WorkerJob {
            host: host.into(),
            effort: mailbox::canonical(ctx.dir)?,
            dispatch: field(row, "dispatch")?.into(),
            plan: plan_copy(ctx, key, row)?,
        },
    };
    let deadline = Instant::now() + PREPARE_LIMIT;
    let receipt = loop {
        let text = serde_json::to_string(&envelope).map_err(|e| e.to_string())?;
        let command = "wg host prepare-worker";
        let output = ctx.unlocked(key, row, || {
            call(machine, command, command, Some(&text), LIMIT, true).map_err(|failure| {
                // Another version of wg can put text of git in its error.
                let failure = if failure.unreachable {
                    failure
                } else {
                    check_version(machine, false).err().unwrap_or_else(|| {
                        Failure::new(command, "it stopped with no reply: run wg doctor")
                    })
                };
                format!("machine {}: {failure}", machine.label)
            })
        })??;
        match serde_json::from_slice(&output.stdout)
            .map_err(|e| format!("machine {}: invalid receipt: {e}", machine.label))?
        {
            Reply::Ready(receipt) => break receipt,
            Reply::Failed(error) => {
                return Err(format!("machine {}: {command}: {error}", machine.label));
            }
            Reply::Running if Instant::now() < deadline => envelope.poll = true,
            Reply::Running => {
                return Err(format!(
                    "machine {}: the preparation still runs: run the same command again later",
                    machine.label
                ));
            }
        }
    };
    if !receipt.path.is_absolute() {
        return Err(format!("machine {}: invalid receipt path", machine.label));
    }
    Ok(receipt)
}

/// One worker on a machine, as the mail exchange needs it.
#[derive(Clone)]
pub(in crate::host) struct Route {
    pub effort: PathBuf,
    pub path: String,
    pub dispatch: String,
}

impl Route {
    pub(in crate::host) fn new(effort: &Path, row: &Value) -> Option<Self> {
        row["binding"].as_object()?;
        Some(Self {
            effort: effort.into(),
            path: row["path"].as_str()?.into(),
            dispatch: row["dispatch"].as_str()?.into(),
        })
    }

    /// The run row as it is now. Take the outbox listing first: the row reserves each job before
    /// its message is queued.
    fn row(&self) -> Result<Value> {
        let km = crate::state::load_keymap(&self.effort).map_err(|e| e.to_string())?;
        Ok(mailbox::worker_row(&km, "herdr", &self.dispatch).clone())
    }
}

/// Whether a row still has work or mail for its machine.
pub(in crate::host) fn open(effort: &Path, row: &Value) -> Result<bool> {
    if matches!(row["state"].as_str(), Some("starting" | "running")) {
        // Until the machine confirms the preparation, no worktree there has mail.
        return Ok(row["step"] != "prepare");
    }
    match row["dispatch"].as_str() {
        Some(dispatch) => {
            let coordinator = Mailbox::at(effort);
            let (messages, problems) = coordinator.queued(COORDINATOR, dispatch)?;
            Ok(!messages.is_empty()
                || !problems.is_empty()
                || row["worktree_removed"].is_null() && !coordinator.closing(row)?.is_empty())
        }
        None => Ok(false),
    }
}

fn json_lines(output: &[u8]) -> impl Iterator<Item = Value> {
    String::from_utf8_lossy(output)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect::<Vec<_>>()
        .into_iter()
}

/// The first problem of each worktree of an exchange.
pub(in crate::host) type Failures = BTreeMap<String, Failure>;

fn keep(failures: &mut Failures, path: &str, stage: &'static str, error: impl Into<String>) {
    failures
        .entry(path.into())
        .or_insert_with(|| Failure::new(stage, format!("{path}: {}", error.into())));
}

/// Exchange the mail of every listed worker with at most three commands: export, ack, import.
/// A worktree that cannot be read is an error, never "no mail", and does not hold the others.
pub(in crate::host) fn exchange(
    machine: &HerdrMachine,
    routes: &[Route],
) -> std::result::Result<Failures, Failure> {
    let mut failures = Failures::new();
    if routes.is_empty() {
        return Ok(failures);
    }
    let mut command = String::from("wg mail export");
    for route in routes {
        command.push_str(&format!(" --worktree {}", machine::quote(&route.path)));
    }
    let output = call(machine, "wg mail export", &command, None, LIMIT, false)?;
    let mut mail = BTreeMap::<String, Vec<Message>>::new();
    let mut counts = BTreeMap::new();
    for line in json_lines(&output.stdout) {
        let Some(path) = line["worktree"].as_str() else {
            continue;
        };
        if let Some(error) = line["error"].as_str() {
            keep(&mut failures, path, "wg mail export", error);
        } else if let Some(count) = line["count"].as_u64() {
            counts.insert(path.to_owned(), count);
        } else {
            match serde_json::from_value(line["message"].clone()) {
                Ok(message) => mail.entry(path.to_owned()).or_default().push(message),
                Err(error) => keep(&mut failures, path, "wg mail export", error.to_string()),
            }
        }
    }
    let mut acks = Vec::new();
    for route in routes {
        let path = &route.path;
        let messages = mail.remove(path).unwrap_or_default();
        if counts.get(path) != Some(&(messages.len() as u64)) {
            keep(
                &mut failures,
                path,
                "wg mail export",
                "the reply is incomplete",
            );
        }
        // Save what arrived. Each message is complete, and the next export repeats the rest.
        let coordinator = Mailbox::at(&route.effort);
        let saved = (|| -> Result<()> {
            if messages.is_empty() {
                return Ok(());
            }
            let _lock = coordinator.lock()?;
            for message in messages {
                if message.from != route.dispatch
                    || message.dispatch != route.dispatch
                    || message.to != COORDINATOR
                {
                    return Err(format!("mail {} is from another worker", message.id));
                }
                coordinator.receive(&message)?;
                acks.push((path, message.id));
            }
            Ok(())
        })();
        if let Err(error) = saved {
            keep(&mut failures, path, "save mail", error);
        }
    }
    if !acks.is_empty() {
        let mut command = String::from("wg mail ack");
        for (path, id) in &acks {
            command.push(' ');
            command.push_str(&machine::quote(&format!("{path}:{id}")));
        }
        // Mail with no ack stays in the remote outbox. The next export repeats it.
        if let Err(failure) = call(machine, "wg mail ack", &command, None, LIMIT, true) {
            for (path, _) in &acks {
                keep(&mut failures, path, failure.stage, &*failure.error);
            }
        }
    }
    let mut lines = String::new();
    let mut sent = Vec::new();
    for route in routes {
        match outgoing(route) {
            Ok(items) => {
                for (line, item) in items {
                    lines.push_str(&line.to_string());
                    lines.push('\n');
                    sent.push((route, item));
                }
            }
            Err(error) => keep(&mut failures, &route.path, "read mail", error),
        }
    }
    if sent.is_empty() {
        return Ok(failures);
    }
    let replies = import(machine, &lines);
    for (route, item) in sent {
        let result = match &replies {
            Err(failure) => Err((failure.stage, failure.error.clone())),
            Ok(replies) => item
                .record(route, replies)
                .map_err(|error| ("wg mail import", error)),
        };
        if let Err((stage, error)) = result {
            keep(&mut failures, &route.path, stage, error);
        }
    }
    Ok(failures)
}

enum Item {
    Closed(BTreeSet<String>),
    Mail(String),
}

impl Item {
    /// Save what the machine answered for this item.
    fn record(&self, route: &Route, replies: &Imported) -> Result<()> {
        let coordinator = Mailbox::at(&route.effort);
        let _lock = coordinator.lock()?;
        match self {
            Self::Closed(jobs) => {
                let reply = confirmation(replies, &route.path, prepare::CLOSED)?;
                for job in reply["read"].as_array().into_iter().flatten() {
                    eprintln!(
                        "warn mail: {}: the worker had read job {} before it was closed, and can still do it",
                        route.path,
                        job.as_str().unwrap_or("-")
                    );
                }
                coordinator.record_closed(&route.dispatch, jobs)
            }
            Self::Mail(id) => {
                confirmation(replies, &route.path, id)?;
                coordinator.mark_sent(id)
            }
        }
    }
}

/// The import lines for one worker: first which of its jobs are closed, then its mail. Read the
/// row and the outbox again for each call. An answered job needs no delivery.
///
/// A job can close while its import runs. Then the next call closes it on the machine, and
/// `check_new_work` keeps other work from the worker until the machine confirms that.
fn outgoing(route: &Route) -> Result<Vec<(Value, Item)>> {
    let coordinator = Mailbox::at(&route.effort);
    let _lock = coordinator.lock()?;
    let (queued, problems) = coordinator.queued(COORDINATOR, &route.dispatch)?;
    for problem in problems {
        eprintln!("warn mail: {problem}");
    }
    let row = route.row()?;
    let (messages, unwanted) = coordinator.for_worker(&row, queued)?;
    let closing = coordinator.closing(&row)?;
    for message in unwanted {
        if !closing.contains(&message.id) {
            coordinator.mark_sent(&message.id)?;
        }
    }
    let mut items = Vec::new();
    if !closing.is_empty() {
        let line = json!({"worktree":route.path,"dispatch":route.dispatch,prepare::CLOSED:closing});
        items.push((line, Item::Closed(closing)));
    }
    for message in messages {
        let line = json!({"worktree":route.path,"message":message});
        items.push((line, Item::Mail(message.id)));
    }
    Ok(items)
}

/// Whether a worker on another machine can get other work. Refuse while an earlier job is not
/// confirmed as read or closed there: without contact to its machine, the worker could do that
/// job and its replacement. The row comes from `host::selected_row`, so a field of an Orca row
/// cannot start this check.
pub(crate) fn check_new_work(
    ctx: &Context<'_>,
    key: &str,
    (host, row): (&str, &Value),
    unconfirmed: bool,
) -> Result<()> {
    let Some(machine) = placed(host, row).filter(|_| crate::host::for_caller().name() == host)
    else {
        return Ok(());
    };
    let unread = Mailbox::at(ctx.dir).unread_jobs(row)?;
    let Some(job) = unread.first() else {
        return Ok(());
    };
    if unconfirmed {
        eprintln!(
            "warn {key}: {machine} has not confirmed that job {job} is closed: its worker can still do it"
        );
        return Ok(());
    }
    Err(format!(
        "{key}: {machine} has not confirmed that job {job} is closed; try again after the next contact. If the machine does not come back, add --unconfirmed to wg claim or wg mail send: the worker can then still do the closed job"
    ))
}

/// The reply for each import line, by its path and ID.
type Imported = BTreeMap<(String, String), Value>;

fn import(machine: &HerdrMachine, lines: &str) -> std::result::Result<Imported, Failure> {
    let output = call(
        machine,
        "wg mail import",
        "wg mail import",
        Some(lines),
        LIMIT,
        true,
    )?;
    Ok(json_lines(&output.stdout)
        .filter_map(|line| {
            Some((
                (
                    line["worktree"].as_str()?.to_owned(),
                    line["id"].as_str()?.to_owned(),
                ),
                line,
            ))
        })
        .collect())
}

/// A message is delivered only when the machine names its path and its ID.
fn confirmation<'a>(replies: &'a Imported, path: &str, id: &str) -> Result<&'a Value> {
    match replies.get(&(path.to_owned(), id.to_owned())) {
        Some(reply) => match reply["error"].as_str() {
            Some(error) => Err(error.into()),
            None => Ok(reply),
        },
        None => Err(format!("the import of mail {id} is not confirmed")),
    }
}

/// Save one job on the machine now. A restarted agent reads it with its first prompt.
pub(super) fn deliver(machine: &HerdrMachine, path: &str, message: &Message) -> Result<()> {
    let line = json!({"worktree":path,"message":message}).to_string();
    let replies = import(machine, &line).map_err(|error| error.to_string())?;
    confirmation(&replies, path, &message.id)
        .map(|_| ())
        .map_err(|error| format!("machine {}: {error}", machine.label))
}

/// Wake a worker with unread mail. The mail lock is free while the machine answers.
pub(in crate::host) fn nudge(host: &dyn Host, route: &Route, now: i64) -> Result<()> {
    let coordinator = Mailbox::at(&route.effort);
    let row = {
        let _lock = coordinator.lock()?;
        if coordinator
            .remote_nudged_at(&route.dispatch)?
            .is_some_and(|at| now.saturating_sub(at) < RETRY_SECONDS)
        {
            return Ok(());
        }
        let row = route.row()?;
        // With a closed job in its inbox, a prompt could start that job.
        if !coordinator.unread_by(&row)? || !coordinator.closing(&row)?.is_empty() {
            return Ok(());
        }
        row
    };
    let Some(binding) = host
        .worker_binding(&row)
        .ok()
        .flatten()
        .filter(|binding| host.ready_for_input(binding))
    else {
        return Ok(());
    };
    match host.prompt(&binding, super::nudge::WORKER_LINE) {
        Outcome::Done(()) | Outcome::Unconfirmed(_, _) => {
            let _lock = coordinator.lock()?;
            coordinator.record_remote_nudge(&route.dispatch, now)
        }
        Outcome::Refused(_) => Ok(()),
        Outcome::Unavailable(error) => Err(error.to_string()),
    }
}

pub(super) fn record_nudge(effort: &Path, dispatch: &str) -> Result<()> {
    let coordinator = Mailbox::at(effort);
    let _lock = coordinator.lock()?;
    coordinator.record_remote_nudge(dispatch, Utc::now().timestamp())
}

/// Save the receipt of a finished job: the head that the worker tested and its test record.
/// `wg verify` uses it in place of the checkout, which is on the other machine.
pub(crate) fn save_receipt(ctx: &Context<'_>, key: &str, message: &Message) -> Result<()> {
    if of_node(&ctx.stored()?, key).is_none() {
        return Ok(());
    }
    let receipt = &message.body["receipt"];
    let evidence = &receipt["evidence"];
    if evidence["key"] == key {
        let path = crate::state::files_for_write(ctx.dir)
            .map_err(|e| e.to_string())?
            .join("evidence")
            .join(format!("{key}.json"));
        machine::save_state(&path, evidence).map_err(|e| e.to_string())?;
    }
    ctx.change(key, "done", |row| {
        row["receipt"] = json!({"head":receipt["head"],"clean":receipt["clean"]});
        Ok(())
    })
}
