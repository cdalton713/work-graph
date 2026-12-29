//! Transport for the herdr 0.9.5 CLI.

mod startup;

use super::{
    Host, HostEntry, Inventory, Outcome, Scope, Workspace, WorkspaceParent, WorkspaceRequest,
};
use crate::automation::machine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

const NAME: &str = "herdr";
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// herdr reaches another machine through SSH, and a new connection can take more than 5 seconds.
const REMOTE_READ_TIMEOUT: Duration = Duration::from_secs(20);
mod sender;
pub(crate) use sender::{diagnostics, remote_worker, run_sender, sender_health};
pub(super) const ENTRY: HostEntry = HostEntry {
    name: NAME,
    detect: || env::var_os("HERDR_ENV").is_some_and(|flag| flag == "1"),
    host: &Herdr,
    row_binding: |row| Binding::read(row).ok().map(|binding| binding.value()),
    agent_kind: super::shared_agent_kind,
    skill_reference: "worker-protocol.md",
};

pub(super) fn session() -> String {
    env::var("HERDR_SESSION")
        .ok()
        .filter(|name| !name.is_empty())
        .or_else(|| {
            let socket = PathBuf::from(env::var_os("HERDR_SOCKET_PATH")?);
            let dir = socket.parent()?;
            (dir.parent()?.file_name()? == "sessions")
                .then(|| dir.file_name()?.to_str().map(str::to_owned))
                .flatten()
        })
        .unwrap_or_else(|| "default".into())
}

fn binary() -> Command {
    Command::new(env::var_os("HERDR_CLI_COMMAND").unwrap_or_else(|| NAME.into()))
}

#[derive(Debug)]
pub(super) enum Error {
    Refused(String),
    Rejected { code: String, reason: String },
    Unconfirmed(String, Option<String>),
    Unavailable(String),
}

type Result<T> = std::result::Result<T, Error>;

impl Error {
    fn unavailable(error: impl std::fmt::Display) -> Self {
        Self::Unavailable(error.to_string())
    }

    pub(super) fn outcome<T>(result: Result<T>) -> Outcome<T> {
        match result {
            Ok(value) => Outcome::Done(value),
            Err(Self::Refused(reason) | Self::Rejected { reason, .. }) => Outcome::Refused(reason),
            Err(Self::Unconfirmed(reason, id)) => Outcome::Unconfirmed(reason, id),
            Err(Self::Unavailable(reason)) => Outcome::Unavailable(reason.into()),
        }
    }

    fn code(&self, expected: &str) -> bool {
        matches!(self, Self::Rejected { code, .. } if code == expected)
    }
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::unavailable(format!("herdr reply is missing {key}")))
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value]> {
    value[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| Error::unavailable(format!("herdr reply is missing {key}")))
}

#[derive(Clone)]
enum Target {
    Session(String),
    Machine(String),
}

impl Target {
    fn caller() -> Self {
        Self::Session(session())
    }

    fn command(&self) -> Command {
        let mut command = binary();
        command.env_remove("HERDR_SOCKET_PATH");
        match self {
            Self::Session(session) => command.args(["--session", session]),
            Self::Machine(machine) => command.args(["--machine", machine]),
        };
        command
    }

    fn read_timeout(&self) -> Duration {
        match self {
            Self::Session(_) => READ_TIMEOUT,
            Self::Machine(_) => REMOTE_READ_TIMEOUT,
        }
    }

    fn wire(&self, args: &[&str], timeout: Duration, mutation: bool) -> Result<String> {
        let output = machine::capture(self.command().args(args), timeout).map_err(|error| {
            let detail = format!("herdr {} {}: {error}", args[0], args[1]);
            if mutation && error.downcast_ref::<io::Error>().is_none() {
                Error::Unconfirmed(detail, None)
            } else {
                Error::unavailable(detail)
            }
        })?;
        if output.status.success() {
            return String::from_utf8(output.stdout).map_err(Error::unavailable);
        }
        let reply: Value = serde_json::from_slice(&output.stderr).map_err(|_| {
            let detail = format!(
                "herdr {} {}: {}",
                args[0],
                args[1],
                machine::process_error(&output)
            );
            // A connection can end after the other machine did the work.
            if mutation && matches!(self, Self::Machine(_)) {
                Error::Unconfirmed(detail, None)
            } else {
                Error::unavailable(detail)
            }
        })?;
        let error = &reply["error"];
        let code = field(error, "code")?;
        let reason = field(error, "message")?.to_owned();
        if mutation && code == "timeout" {
            return Err(Error::Unconfirmed(reason, None));
        }
        Err(Error::Rejected {
            code: code.into(),
            reason,
        })
    }

    fn read(&self, args: &[&str]) -> Result<Value> {
        let result = self.json(args, self.read_timeout(), false);
        match result {
            Err(Error::Rejected { code, reason }) if code != "agent_not_found" => {
                Err(Error::Unavailable(reason))
            }
            other => other,
        }
    }

    fn json(&self, args: &[&str], timeout: Duration, mutation: bool) -> Result<Value> {
        let response = self.wire(args, timeout, mutation)?;
        if mutation && response.trim().is_empty() {
            return Err(Error::Unconfirmed(
                format!("herdr {} {} returned no reply", args[0], args[1]),
                None,
            ));
        }
        serde_json::from_str(&response).map_err(Error::unavailable)
    }

    fn invoke(&self, args: &[&str]) -> Result<Value> {
        self.json(args, self.read_timeout(), true)
    }

    fn agent(&self, name: &str) -> Result<Option<Value>> {
        match self.read(&["agent", "get", name]) {
            Ok(mut reply) => {
                let agent = reply["result"]["agent"].take();
                state(&agent)?;
                field(&agent, "name")?;
                field(&agent, "pane_id")?;
                Ok(Some(agent))
            }
            Err(error) if error.code("agent_not_found") => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn agent_list(&self) -> Result<Vec<Value>> {
        let reply = self.read(&["agent", "list"])?;
        let agents = array(&reply["result"], "agents")?;
        for agent in agents {
            state(agent)?;
            field(agent, "pane_id")?;
            field(agent, "cwd")?;
        }
        Ok(agents.to_vec())
    }

    fn tail(&self, agent: &str, source: &str) -> Result<String> {
        self.wire(
            &["agent", "read", agent, "--source", source, "--lines", "40"],
            self.read_timeout(),
            false,
        )
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Binding {
    #[serde(rename = "herdr_session")]
    session: String,
    #[serde(rename = "herdr_machine")]
    machine: Option<String>,
    #[serde(rename = "agent_name")]
    name: String,
    workspace: Option<String>,
    tab: Option<String>,
    pane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<Identity>,
}

/// What herdr recorded of the agent when `wg` confirmed it. A terminal belongs to a pane, and the
/// name goes away with an agent, so another agent in the pane has no name and can differ here.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Identity {
    terminal_id: String,
    agent: String,
    cwd: String,
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.bytes();
    name.len() <= 32
        && chars.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && chars.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

impl Binding {
    fn read(row: &Value) -> Result<Self> {
        let binding: Self = serde_json::from_value(row.clone())
            .map_err(|error| Error::Refused(format!("invalid herdr binding: {error}")))?;
        if binding.session.is_empty() || !valid_name(&binding.name) {
            return Err(Error::Refused("invalid herdr session or agent name".into()));
        }
        Ok(binding)
    }

    fn value(&self) -> Value {
        let mut row = json!(self);
        row["host"] = json!(NAME);
        row
    }

    fn target(&self) -> Target {
        match &self.machine {
            Some(label) => Target::Machine(label.clone()),
            None => Target::Session(self.session.clone()),
        }
    }

    /// The binding with the identity of the agent that the caller confirmed.
    fn confirmed(&self, agent: &Value) -> Value {
        let mut binding = self.clone();
        binding.identity = Identity::deserialize(agent).ok();
        binding.value()
    }

    fn matches(&self, agent: &Value) -> bool {
        agent["name"] == self.name && agent["pane_id"].as_str() == self.pane.as_deref()
    }

    /// Whether this agent is the confirmed one. herdr can drop the name of an agent that goes on:
    /// then its whole identity must agree. An agent that herdr resumed has a new terminal.
    fn is(&self, agent: &Value) -> bool {
        let found = Identity::deserialize(agent).ok();
        if self.matches(agent) {
            return match (&self.identity, found) {
                (None, _) => true,
                (Some(own), Some(found)) => {
                    own.terminal_id == found.terminal_id
                        || (&own.agent, &own.cwd) == (&found.agent, &found.cwd)
                }
                (Some(_), None) => false,
            };
        }
        agent["name"].is_null()
            && agent["pane_id"].as_str() == self.pane.as_deref()
            && self.identity.is_some()
            && self.identity == found
    }

    /// The agent with this name, which the caller compares with `is`, or the confirmed agent
    /// without its name.
    fn find(&self, target: &Target) -> Result<Option<Value>> {
        let named = target.agent(&self.name)?;
        if named.is_some() || self.identity.is_none() {
            return Ok(named);
        }
        Ok(target
            .agent_list()?
            .into_iter()
            .find(|agent| agent["name"].is_null() && self.is(agent)))
    }

    /// herdr takes a name or a pane as the target of a command.
    fn address<'a>(&'a self, agent: &'a Value) -> &'a str {
        match agent["pane_id"].as_str() {
            Some(pane) if agent["name"].is_null() => pane,
            _ => &self.name,
        }
    }
}

pub(crate) enum WorkerState {
    /// The worker goes on. A row of an older release gets this identity.
    Running(Option<Value>),
    Exited,
    /// The text gives the reason. No other worker may start.
    Unknown(String),
}

/// Decide from a list of agents whether the worker of a run row goes on. The direct check, the
/// saved list of another machine, and the wakes all use this.
fn worker_in(row: &Value, agents: &[Value]) -> Result<WorkerState> {
    let binding = Binding::read(&row["binding"])?;
    if binding.identity.is_some() {
        return Ok(if agents.iter().any(|agent| binding.is(agent)) {
            WorkerState::Running(None)
        } else {
            WorkerState::Exited
        });
    }
    // An older release saved no identity, but the row gives the agent kind and the worktree. The
    // row of an interrupted start has no pane: then only the name shows the worker.
    let target = binding.target();
    let mut path = PathBuf::from(row["path"].as_str().unwrap_or_default());
    if matches!(target, Target::Session(_)) {
        path = path.canonicalize().unwrap_or(path);
    }
    let here = |agent: &Value| cwd_matches(&target, &agent["cwd"], &path);
    let in_pane = |agent: &Value| match &binding.pane {
        Some(pane) => agent["pane_id"] == pane.as_str(),
        None => here(agent),
    };
    let found: Vec<_> = agents
        .iter()
        .filter(|agent| in_pane(agent) || agent["name"] == binding.name)
        .collect();
    if found.is_empty() {
        return Ok(WorkerState::Exited);
    }
    if let [agent] = found[..]
        && in_pane(agent)
        && (agent["name"] == binding.name || agent["name"].is_null() && binding.pane.is_some())
        && agent["agent"] == row["agent"]
        && here(agent)
        && let Ok(identity) = Identity::deserialize(agent)
    {
        return Ok(WorkerState::Running(
            binding.pane.is_some().then(|| json!(identity)),
        ));
    }
    Ok(WorkerState::Unknown(format!(
        "herdr pane {} has an agent that is possibly not the worker: look at it, and close it if it is not",
        found[0]["pane_id"].as_str().unwrap_or_default()
    )))
}

pub(crate) fn worker_state(row: &Value) -> std::result::Result<WorkerState, String> {
    let result = Binding::read(&row["binding"])
        .and_then(|binding| binding.target().agent_list())
        .and_then(|agents| worker_in(row, &agents));
    Error::outcome(result)
        .into_result()
        .map_err(|error| error.to_string())
}

/// The binding of the agent that an interrupted restart left running. The lookup changes
/// nothing in herdr. An agent whose job is `finished` does not have to be ready for work.
pub(crate) fn worker_restarted(
    row: &Value,
    job: &str,
    finished: bool,
) -> std::result::Result<Option<Value>, String> {
    Error::outcome(startup::restarted(row, job, finished))
        .into_result()
        .map_err(|error| error.to_string())
}

/// Send the first prompt to the agent of a start that lost its reply, unless it had a turn.
pub(crate) fn worker_first_prompt(
    binding: &Value,
    prompt: &str,
) -> std::result::Result<(), String> {
    Error::outcome(
        Binding::read(binding).and_then(|binding| {
            startup::send_first_prompt(&binding.target(), &binding, prompt, None)
        }),
    )
    .into_result()
    .map_err(|error| error.to_string())
}

fn state(agent: &Value) -> Result<&str> {
    let state = field(agent, "agent_status")?;
    match state {
        "working" | "blocked" | "idle" | "done" | "unknown" => Ok(state),
        _ => Err(Error::unavailable(format!(
            "unknown herdr agent state {state}"
        ))),
    }
}

fn ready(agent: &Value) -> bool {
    inactive(agent) && agent["interactive_ready"] == true
}

/// herdr says nothing about readiness after it dropped a name. A completed turn shows it.
fn worker_ready(agent: &Value) -> bool {
    ready(agent)
        || (agent["name"].is_null() && inactive(agent) && !agent["completion_seq"].is_null())
}

fn inactive(agent: &Value) -> bool {
    matches!(agent["agent_status"].as_str(), Some("idle" | "done"))
}

fn finished_health(agent: &Value) -> bool {
    inactive(agent) && agent["name"].as_str().is_some_and(health_name)
}

fn health_name(name: &str) -> bool {
    name.strip_prefix("wgs-").is_some_and(|suffix| {
        suffix.len() == 10
            && suffix
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn workspace(
    tree: &Value,
    id: Option<&str>,
    repo: &str,
    parent: Option<&str>,
) -> Result<Workspace> {
    let path = field(tree, "path")?;
    let linked = tree["is_linked_worktree"]
        .as_bool()
        .ok_or_else(|| Error::unavailable("herdr worktree has no linked-worktree flag"))?;
    let id = id
        .map(str::to_owned)
        .unwrap_or_else(|| format!("path:{path}"));
    Ok(Workspace {
        details: json!({
            "id": id, "path": path, "branch": tree["branch"], "repoId": repo,
            "isMainWorktree": !linked, "parentWorktreeId": parent,
        }),
        local_path: Some(PathBuf::from(path)),
    })
}

fn workspaces(target: &Target, repo: &Path) -> Result<Vec<Workspace>> {
    let reply = target.read(&["worktree", "list", "--cwd", &repo.to_string_lossy()])?;
    let repo = field(&reply["result"]["source"], "repo_key")?;
    array(&reply["result"], "worktrees")?
        .iter()
        .map(|tree| workspace(tree, tree["open_workspace_id"].as_str(), repo, None))
        .collect()
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = machine::output(
        Command::new("git").current_dir(dir).args(args),
        READ_TIMEOUT,
    )
    .map_err(Error::unavailable)?;
    Ok(output.trim_end_matches('\n').into())
}

pub(super) fn session_inventory() -> Result<Vec<(String, bool)>> {
    let reply = Target::caller().read(&["session", "list", "--json"])?;
    array(&reply, "sessions")?
        .iter()
        .map(|session| {
            let running = session["running"]
                .as_bool()
                .ok_or_else(|| Error::unavailable("herdr session list is missing running"))?;
            Ok((field(session, "name")?.into(), running))
        })
        .collect()
}

pub(super) fn coordinator_paths_for_session(session: String) -> Result<Vec<PathBuf>> {
    Target::Session(session).agent_list().map(|agents| {
        agents
            .into_iter()
            .map(|agent| PathBuf::from(machine::text(&agent["cwd"])))
            .collect()
    })
}

fn cwd_matches(target: &Target, cwd: &Value, expected: &Path) -> bool {
    cwd.as_str().map(Path::new).is_some_and(|path| {
        path == expected
            || (matches!(target, Target::Session(_))
                && path.canonicalize().is_ok_and(|path| path == expected))
    })
}

pub(crate) fn herdr_recoverable_launch_ms(path: &Path) -> Option<i64> {
    let target = Target::caller();
    let agents = target.agent_list().ok()?;
    let mut here = agents
        .iter()
        .filter(|agent| cwd_matches(&target, &agent["cwd"], path));
    let agent = here.next()?;
    if here.next().is_some() {
        return None;
    }
    startup::coordinator::recoverable_launch_ms(&target, agent, path.to_str()?)
        .ok()
        .flatten()
}

pub(crate) fn herdr_live_health_paths() -> Outcome<Vec<PathBuf>> {
    Error::outcome(Target::caller().agent_list().map(|agents| {
        agents
            .iter()
            .filter(|agent| !finished_health(agent))
            .map(|agent| PathBuf::from(machine::text(&agent["cwd"])))
            .collect()
    }))
}

struct Herdr;

impl Host for Herdr {
    fn name(&self) -> &'static str {
        NAME
    }

    fn list_workspaces(&self, repo: &Path) -> Outcome<Inventory<Workspace>> {
        match workspaces(&Target::caller(), repo) {
            Ok(items) => Outcome::Done(Inventory {
                complete: true,
                items,
            }),
            Err(Error::Unavailable(_)) => Outcome::Done(Inventory {
                complete: false,
                items: Vec::new(),
            }),
            Err(error) => Error::outcome(Err(error)),
        }
    }

    fn workspace_for(&self, path: &Path) -> Outcome<Option<Workspace>> {
        Error::outcome((|| {
            let path = path.canonicalize().map_err(Error::unavailable)?;
            Ok(workspaces(&Target::caller(), &path)?
                .into_iter()
                .find(|workspace| {
                    !workspace.details["id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("path:"))
                        && workspace
                            .local_path
                            .as_ref()
                            .and_then(|path| path.canonicalize().ok())
                            .as_ref()
                            == Some(&path)
                }))
        })())
    }

    fn create_workspace(&self, request: &WorkspaceRequest<'_>) -> Outcome<Workspace> {
        Error::outcome((|| {
            if !matches!(
                Path::new(request.name)
                    .components()
                    .collect::<Vec<_>>()
                    .as_slice(),
                [std::path::Component::Normal(_)]
            ) {
                return Err(Error::Refused("invalid herdr worktree name".into()));
            }
            let (parent_checkout, parent) = match &request.parent {
                WorkspaceParent::Child(parent) => {
                    (PathBuf::from(field(parent, "path")?), parent["id"].as_str())
                }
                WorkspaceParent::Core { repo, .. } => (repo.to_path_buf(), None),
            };
            let parent_checkout = parent_checkout.canonicalize().map_err(Error::unavailable)?;
            let path = parent_checkout
                .parent()
                .ok_or_else(|| Error::Refused("worktree must have a parent directory".into()))?
                .join(request.name);
            // Herdr accepts create from the main checkout only. Keep the
            // placement and any checkout-relative HEAD on the requested parent.
            let common = git(
                &parent_checkout,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )?;
            let source = Path::new(&common)
                .parent()
                .ok_or_else(|| Error::Refused("Git common directory has no parent".into()))?;
            let base = if request.base == "HEAD" && parent_checkout != source {
                &git(&parent_checkout, &["rev-parse", "HEAD"])?
            } else {
                request.base
            };
            let target = Target::caller();
            let reply = target.json(
                &[
                    "worktree",
                    "create",
                    "--cwd",
                    &source.to_string_lossy(),
                    "--branch",
                    request.branch,
                    "--base",
                    base,
                    "--path",
                    &path.to_string_lossy(),
                    "--no-focus",
                ],
                Duration::from_secs(30),
                true,
            )?;
            let result = &reply["result"];
            if result["worktree"]["branch"] != request.branch {
                return Err(Error::unavailable(
                    "herdr did not confirm the requested worktree branch",
                ));
            }
            let created = workspace(
                &result["worktree"],
                Some(field(&result["workspace"], "workspace_id")?),
                field(&result["workspace"]["worktree"], "repo_key")?,
                parent,
            )?;
            if created.local_path.as_deref() != Some(path.as_path()) {
                return Err(Error::unavailable(
                    "herdr did not confirm the requested worktree path",
                ));
            }
            Ok(created)
        })())
    }

    fn name_workspace(&self, id: &str, display: &str) -> Outcome<()> {
        Error::outcome(
            Target::caller()
                .invoke(&["workspace", "rename", id, display])
                .and_then(|reply| {
                    if reply["result"]["workspace"]["workspace_id"] == id {
                        Ok(())
                    } else {
                        Err(Error::unavailable(
                            "herdr did not confirm the workspace rename",
                        ))
                    }
                }),
        )
    }

    fn remove_workspace(&self, id: &str) -> Outcome<()> {
        if id.starts_with("path:") {
            return Outcome::Refused("the checkout exists without an open herdr workspace".into());
        }
        Error::outcome(
            Target::caller()
                .invoke(&["worktree", "remove", "--workspace", id])
                .and_then(|reply| {
                    let result = &reply["result"];
                    if result["type"] == "worktree_removed" && result["workspace_id"] == id {
                        Ok(())
                    } else {
                        Err(Error::unavailable(
                            "herdr did not confirm the worktree removal",
                        ))
                    }
                }),
        )
    }

    fn start_agent(&self, request: &Value) -> Outcome<Value> {
        Error::outcome(startup::start(request))
    }

    fn installed_agents(&self) -> Outcome<Vec<String>> {
        Outcome::Done(
            super::AGENT_KINDS
                .into_iter()
                .filter(|agent| machine::executable(agent).is_some())
                .map(str::to_owned)
                .collect(),
        )
    }

    fn mail_binding(&self, row: &Value, name: &str) -> std::result::Result<Value, String> {
        let path = Path::new(row["path"].as_str().ok_or("no worktree path")?);
        let Some(label) = super::remote::label(row) else {
            return workspace_binding(path, name, &session());
        };
        let machine = self
            .resolve_machine(label)
            .into_result()
            .map_err(|e| e.to_string())?;
        // The path belongs to that machine, so it is compared as text.
        let mut binding = workspace_in(&Target::Machine(label.into()), path, name, |candidate| {
            candidate == path
        })?;
        binding["herdr_session"] = json!(machine["session"].as_str().unwrap_or("default"));
        binding["herdr_machine"] = json!(label);
        Ok(binding)
    }

    fn install_schedule(
        &self,
        kind: super::ScheduleKind,
        effort: &super::EffortRef<'_>,
    ) -> std::result::Result<String, String> {
        super::fill::duties::schedule(kind, effort, Some(true)).map_err(|e| e.to_string())
    }

    fn show_schedule(
        &self,
        kind: super::ScheduleKind,
        effort: &super::EffortRef<'_>,
    ) -> std::result::Result<String, String> {
        super::fill::duties::schedule(kind, effort, None).map_err(|e| e.to_string())
    }

    fn remove_schedule(
        &self,
        kind: super::ScheduleKind,
        effort: &super::EffortRef<'_>,
    ) -> std::result::Result<String, String> {
        super::fill::duties::schedule(kind, effort, Some(false)).map_err(|e| e.to_string())
    }

    fn mail_coordinator(&self, dir: &Path) -> Outcome<Option<Value>> {
        Error::outcome((|| {
            let session = session();
            let agents = Target::Session(session.clone()).agent_list()?;
            let mut matches = agents.iter().filter(|agent| {
                agent["cwd"]
                    .as_str()
                    .is_some_and(|path| Path::new(path) == dir)
            });
            let Some(agent) = matches.next() else {
                return Ok(None);
            };
            if matches.next().is_some() {
                return Ok(None);
            }
            Ok(Some(json!({
                "host": NAME, "herdr_session": session, "agent_name": agent["name"],
                "pane": agent["pane_id"], "workspace": agent["workspace_id"],
            })))
        })())
    }

    fn worker_binding(&self, row: &Value) -> std::result::Result<Option<Value>, String> {
        let mut binding = row["binding"].clone();
        if binding["identity"].is_null() {
            match worker_state(row)? {
                WorkerState::Running(Some(identity)) => binding["identity"] = identity,
                WorkerState::Running(None) => (),
                WorkerState::Exited => return Ok(None),
                WorkerState::Unknown(reason) => return Err(reason),
            }
        }
        Ok(Some(binding))
    }

    fn trust_worker(&self, kind: &str, path: &Path) -> std::result::Result<(), String> {
        super::fill::trust::arguments(kind, path, None).map(|_| ())
    }

    fn setup_worker(&self, path: &Path, name: &str) -> std::result::Result<bool, String> {
        Error::outcome(startup::setup::run(path, name))
            .into_result()
            .map_err(|e| e.to_string())
    }

    fn printed_dispatch(&self, request: &super::DispatchCommands<'_>) -> String {
        use crate::jobs::launch::quote;
        format!(
            "wg dispatch {} {} --run\n",
            quote(&request.dir.to_string_lossy()),
            quote(request.key)
        )
    }

    fn printed_follow_up(
        &self,
        dir: &Path,
        key: &str,
        command: &super::WorkerCommand<'_>,
    ) -> String {
        use crate::jobs::launch::quote;
        match command {
            super::WorkerCommand::Start(super::StartRequest {
                kind: super::StartKind::Review { kind, .. },
                ..
            }) => format!(
                "wg plan-review {} start {kind} --run\n",
                quote(&dir.to_string_lossy())
            ),
            super::WorkerCommand::Start(request)
                if matches!(request.kind, super::StartKind::Dispatch) =>
            {
                format!(
                    "wg dispatch {} {} --run\n",
                    quote(&dir.to_string_lossy()),
                    quote(key)
                )
            }
            _ => format!(
                "wg claim {} {} <job> --send --work-file <file>\n",
                quote(&dir.to_string_lossy()),
                quote(key)
            ),
        }
    }

    fn agent_name(&self, role: &str, seed: &str) -> String {
        let digest = format!("{:x}", Sha256::digest(seed.as_bytes()));
        match role {
            "coordinator" => format!("wgc-{}", &digest[..10]),
            "status" | "health" => format!("wgs-{}", &digest[..10]),
            _ => format!("wg-{:012x}", fastrand::u64(0..1 << 48)),
        }
    }

    fn agent_state(&self, row: &Value) -> Outcome<Value> {
        Error::outcome((|| {
            let binding = Binding::read(row)?;
            let agent = binding
                .find(&binding.target())?
                .filter(|agent| binding.is(agent))
                .ok_or_else(|| {
                    Error::Refused("the expected herdr agent is not in its pane".into())
                })?;
            Ok(agent)
        })())
    }

    fn ready_for_input(&self, row: &Value) -> bool {
        matches!(self.agent_state(row), Outcome::Done(agent) if worker_ready(&agent))
    }

    fn prompt(&self, row: &Value, line: &str) -> Outcome<()> {
        Error::outcome((|| {
            let binding = Binding::read(row)?;
            let target = binding.target();
            let agent = binding
                .find(&target)?
                .filter(|agent| binding.is(agent) && worker_ready(agent))
                .ok_or_else(|| {
                    Error::Refused("the expected herdr agent is not ready for input".into())
                })?;
            target.invoke(&["agent", "prompt", binding.address(&agent), line])?;
            Ok(())
        })())
    }

    fn stop_worker(&self, row: &Value) -> Outcome<()> {
        Error::outcome(Binding::read(row).and_then(startup::stop))
    }

    fn ensure_running(&self, binding: &Value) -> Outcome<()> {
        Error::outcome((|| {
            if let Some(label) = binding["herdr_machine"].as_str() {
                Target::Machine(label.into()).read(&["agent", "list"])?;
                return Ok(());
            }
            let session = binding["herdr_session"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(session);
            let running = || {
                session_inventory().map(|sessions| {
                    sessions
                        .iter()
                        .any(|(name, running)| name == &session && *running)
                })
            };
            if running()? {
                return Ok(());
            }
            let mut child = Target::Session(session.clone())
                .command()
                .arg("server")
                .process_group(0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(Error::unavailable)?;
            for _ in 0..10 {
                thread::sleep(Duration::from_millis(250));
                if running()? {
                    thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return Ok(());
                }
                if child.try_wait().map_err(Error::unavailable)?.is_some() {
                    break;
                }
            }
            Err(Error::Unavailable(format!(
                "herdr session {session} did not start"
            )))
        })())
    }

    fn agents(&self, _scope: Scope) -> Outcome<Inventory<Value>> {
        let target = Target::caller();
        Error::outcome(target.agent_list().map(|agents| {
            let items = agents
                .into_iter()
                .map(|mut agent| {
                    let said = agent["name"]
                        .as_str()
                        .and_then(|name| target.tail(name, "recent-unwrapped").ok())
                        .unwrap_or_default();
                    agent["said"] = json!(said);
                    agent["state"] = agent["agent_status"].clone();
                    agent["path"] = agent["cwd"].clone();
                    agent["title"] = agent["terminal_title_stripped"].clone();
                    agent
                })
                .collect();
            Inventory {
                complete: true,
                items,
            }
        }))
    }

    fn live_coordinators(&self) -> Outcome<Inventory<PathBuf>> {
        Error::outcome(
            coordinator_paths_for_session(session()).map(|items| Inventory {
                complete: true,
                items,
            }),
        )
    }

    fn resolve_machine(&self, label: &str) -> Outcome<Value> {
        Error::outcome(find_machine(label))
    }
}

fn find_machine(label: &str) -> Result<Value> {
    let list = Target::caller().read(&["machine", "list", "--json"])?;
    list.as_array()
        .ok_or_else(|| Error::unavailable("invalid herdr machine list"))?
        .iter()
        .find(|machine| machine["label"] == label || machine["id"] == label)
        .cloned()
        .ok_or_else(|| Error::Refused(format!("unknown herdr machine {label}")))
}

pub(super) fn workspace_binding(
    path: &Path,
    name: &str,
    session: &str,
) -> std::result::Result<Value, String> {
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    let mut binding = workspace_in(
        &Target::Session(session.to_owned()),
        &path,
        name,
        |candidate| {
            candidate
                .canonicalize()
                .is_ok_and(|candidate| candidate == path)
        },
    )?;
    binding["herdr_session"] = json!(session);
    Ok(binding)
}

/// Find the open workspace of a worktree, or create one.
fn workspace_in(
    target: &Target,
    path: &Path,
    name: &str,
    same: impl Fn(&Path) -> bool,
) -> std::result::Result<Value, String> {
    let lookup = Error::outcome(workspaces(target, path))
        .into_result()
        .map_err(|e| e.to_string())?;
    let workspace = if let Some(workspace) = lookup.into_iter().find(|workspace| {
        !machine::text(&workspace.details["id"]).starts_with("path:")
            && workspace.local_path.as_deref().is_some_and(&same)
    }) {
        workspace.details["id"].clone()
    } else {
        let path = path.to_str().ok_or("invalid worktree path")?;
        let reply = Error::outcome(target.invoke(&[
            "workspace",
            "create",
            "--cwd",
            path,
            "--label",
            name,
            "--no-focus",
        ]))
        .into_result()
        .map_err(|e| e.to_string())?;
        reply["result"]["workspace"]["workspace_id"].clone()
    };
    if !workspace.is_string() {
        return Err("herdr did not confirm a workspace".into());
    }
    Ok(json!({"host":NAME,"agent_name":name,"workspace":workspace}))
}
