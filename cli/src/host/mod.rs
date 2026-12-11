//! Agent host selection and capabilities.

mod orca;
#[cfg(feature = "testhost")]
mod testhost;

pub use crate::{automation::production::Effort, jobs::lifecycle::Context};
use serde_json::Value;
use std::{
    env,
    error::Error,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const AGENT_KINDS: [&str; 2] = ["codex", "claude"];
const MARKER_PATH: &str = ".local/state/work-graph/hosts.json";

#[derive(Debug)]
pub enum Outcome<T> {
    Done(T),
    Refused(String),
    Unconfirmed(String, Option<String>),
    Unavailable(Box<dyn Error>),
}

impl<T> Outcome<T> {
    pub fn into_result(self) -> Result<T, Box<dyn Error>> {
        match self {
            Self::Done(value) => Ok(value),
            Self::Refused(reason) | Self::Unconfirmed(reason, _) => Err(reason.into()),
            Self::Unavailable(error) => Err(error),
        }
    }
}

#[derive(Debug)]
pub struct Inventory<T> {
    pub complete: bool,
    pub items: Vec<T>,
}

#[derive(Clone, Copy)]
pub enum Scope {
    Local,
    All,
}

/// The existing Orca paths use different process and response handling.
#[derive(Clone, Copy)]
pub enum WorkspaceScope {
    Dispatch,
    Workflow,
    Cleanup,
    Schedule,
}

pub enum WorkspaceParent<'a> {
    Child(&'a Value),
    Schedule(&'a str),
    Core { repo: &'a Path, selector: &'a str },
}

pub struct WorkspaceRequest<'a> {
    pub name: &'a str,
    pub branch: &'a str,
    pub parent: WorkspaceParent<'a>,
    pub base: &'a str,
    pub setup: &'a str,
}

pub struct Workspace {
    pub details: Value,
    pub local_path: Option<PathBuf>,
}

#[derive(Clone, Copy)]
pub enum StartKind {
    Dispatch,
    Claim,
}

pub struct StartRequest<'a> {
    pub row: &'a Value,
    pub spec: &'a str,
    pub title: &'a str,
    pub agent: &'a str,
    pub kind: StartKind,
}

impl<'a> StartRequest<'a> {
    pub(crate) fn new(
        row: &'a Value,
        spec: &'a Path,
        title: &'a str,
        kind: StartKind,
    ) -> Result<Self, String> {
        Ok(Self {
            row,
            spec: spec.to_str().ok_or("invalid spec path")?,
            title,
            agent: crate::jobs::lifecycle::field(row, "agent")?,
            kind,
        })
    }
}

pub struct FollowUp<'a> {
    pub row: &'a Value,
    pub dispatch: &'a str,
    pub spec: &'a Path,
    pub subject: &'a str,
}

pub enum WorkerCommand<'a> {
    Start(StartRequest<'a>),
    FollowUp(FollowUp<'a>),
}

pub struct DispatchCommands<'a> {
    pub dir: &'a Path,
    pub key: &'a str,
    pub branch: &'a str,
    pub lower: &'a str,
    pub lane: Option<LaneCommands<'a>>,
    pub child: &'a str,
    pub display: &'a str,
    pub stax_parent: Option<&'a str>,
}

pub struct LaneCommands<'a> {
    pub name: &'a str,
    pub branch: &'a str,
    pub base: &'a str,
}

pub struct Ask<'a> {
    pub id: &'a str,
    pub run: Option<&'a str>,
}

pub enum ScheduleInstall<'a> {
    Create {
        name: &'a str,
        trigger: &'a str,
        prompt: &'a str,
        provider: &'a str,
        workspace: &'a str,
        precheck: &'a str,
        extra: &'a str,
    },
    Edit {
        id: &'a str,
        precheck: &'a str,
        prompt: &'a str,
        agent: Option<(&'a str, &'a str)>,
    },
}

pub enum SenderProbe<'a> {
    Registration,
    Bundle(&'a str),
}

pub struct SenderInstall<'a> {
    pub dir: &'a Path,
    pub label: &'a str,
    pub uninstall: bool,
    pub approval: Option<&'a str>,
}

pub trait Host: Sync {
    fn name(&self) -> &'static str;

    fn list_workspaces(&self, _scope: WorkspaceScope) -> Outcome<Inventory<Value>> {
        not_used(self)
    }
    fn workspace_for(&self, _path: &str) -> Outcome<Option<Value>> {
        not_used(self)
    }
    fn create_workspace(&self, _request: &WorkspaceRequest<'_>) -> Outcome<Workspace> {
        not_used(self)
    }
    fn name_workspace(&self, _scope: WorkspaceScope, _id: &str, _display: &str) -> Outcome<()> {
        not_used(self)
    }
    fn remove_workspace(&self, _id: &str) -> Outcome<()> {
        not_used(self)
    }

    fn start_worker(
        &self,
        _ctx: &Context<'_>,
        _key: &str,
        _request: &StartRequest<'_>,
    ) -> Result<u8, String> {
        not_used_error(self)
    }
    fn follow_up(
        &self,
        _ctx: &Context<'_>,
        _key: &str,
        _request: &FollowUp<'_>,
    ) -> Result<u8, String> {
        not_used_error(self)
    }
    fn stop_worker(&self, _row: &Value) -> Outcome<()> {
        not_used(self)
    }
    fn printed_dispatch(&self, _request: &DispatchCommands<'_>) -> String {
        unused_reason(self)
    }
    fn printed_follow_up(&self, _dir: &Path, _key: &str, _command: &WorkerCommand<'_>) -> String {
        unused_reason(self)
    }

    // Hosts which start workers directly do not use these agent operations.
    fn start_agent(&self, _request: &Value) -> Outcome<Value> {
        not_used(self)
    }
    fn agent_name(&self, _role: &str, _seed: &str) -> String {
        unused_reason(self)
    }
    fn agent_state(&self, _agent: &Value) -> Outcome<Value> {
        not_used(self)
    }
    fn prompt(&self, _agent: &Value, _line: &str) -> Outcome<()> {
        not_used(self)
    }
    fn ensure_running(&self, _binding: &Value) -> Outcome<()> {
        not_used(self)
    }
    fn agents(&self, _scope: Scope) -> Outcome<Inventory<Value>> {
        not_used(self)
    }
    fn live_coordinators(&self) -> Outcome<Inventory<PathBuf>> {
        not_used(self)
    }
    fn ready_for_input(&self, _agent: &Value) -> bool {
        false
    }
    fn open_asks(&self, _effort: &Effort<'_>) -> Outcome<Vec<Value>> {
        not_used(self)
    }
    fn reply(&self, _ask: &Ask<'_>, _body: &str) -> io::Result<Outcome<()>> {
        Ok(not_used(self))
    }
    fn deliver_page_reply(&self, _effort: &Effort<'_>, reply: &Value) -> Value {
        serde_json::json!({"id": reply["id"], "status": "refused", "reason": unused_reason(self)})
    }

    fn installed_agents(&self) -> Outcome<Vec<Value>> {
        not_used(self)
    }
    fn install_schedule(&self, _request: &ScheduleInstall<'_>) -> Outcome<String> {
        not_used(self)
    }
    fn show_schedule(&self, _id: &str) -> Outcome<Value> {
        not_used(self)
    }
    fn remove_schedule(&self, _id: &str) -> Outcome<()> {
        not_used(self)
    }
    fn sender_status(&self, _probe: SenderProbe<'_>) -> Outcome<Option<Value>> {
        not_used(self)
    }
    fn install_sender(&self, _request: &SenderInstall<'_>, _out: &mut dyn Write) -> Outcome<u8> {
        not_used(self)
    }
    fn resolve_machine(&self, _label: &str) -> Outcome<Value> {
        not_used(self)
    }
}

fn unused_reason(host: &(impl Host + ?Sized)) -> String {
    format!("not used by {}", host.name())
}

fn not_used<T>(host: &(impl Host + ?Sized)) -> Outcome<T> {
    Outcome::Refused(unused_reason(host))
}

fn not_used_error<T>(host: &(impl Host + ?Sized)) -> Result<T, String> {
    Err(unused_reason(host))
}

pub struct HostEntry {
    pub name: &'static str,
    pub detect: fn() -> bool,
    pub host: &'static dyn Host,
    pub row_binding: fn(&Value) -> Option<Value>,
    pub agent_kind: fn(&str) -> Option<&'static str>,
    pub skill_reference: &'static str,
}

pub static HOSTS: &[HostEntry] = &[
    #[cfg(feature = "testhost")]
    testhost::ENTRY,
    orca::ENTRY,
];

pub fn for_caller() -> &'static dyn Host {
    if let [entry] = HOSTS {
        return entry.host;
    }
    HOSTS
        .iter()
        .find(|entry| (entry.detect)())
        .unwrap_or(&orca::ENTRY)
        .host
}

pub fn for_row(row: &Value) -> Option<&'static dyn Host> {
    let name = match &row["host"] {
        Value::Null => orca::ENTRY.name,
        value => value.as_str()?,
    };
    HOSTS
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.host)
}

fn shared_agent_kind(kind: &str) -> Option<&'static str> {
    AGENT_KINDS.into_iter().find(|&shared| shared == kind)
}

#[derive(Debug)]
enum Marker {
    Missing,
    Present(Value),
    Unreadable,
}

fn read_marker(
    path: &Path,
    stat: impl FnOnce(&Path) -> io::Result<()>,
    read: impl FnOnce(&Path) -> io::Result<Vec<u8>>,
) -> Marker {
    match stat(path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Marker::Missing,
        Err(_) => return Marker::Unreadable,
    }
    let parsed = read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    match parsed {
        Some(value) if value["version"] == 1 && value["hosts"].is_object() => {
            Marker::Present(value)
        }
        _ => Marker::Unreadable,
    }
}

fn marker(home: Option<OsString>) -> Marker {
    home.filter(|home| !home.is_empty())
        .map_or(Marker::Missing, |home| {
            read_marker(
                &PathBuf::from(home).join(MARKER_PATH),
                |path| fs::symlink_metadata(path).map(|_| ()),
                |path| fs::read(path),
            )
        })
}

/// Take one snapshot at a command boundary, or at the start of a sender pass.
pub fn installed() -> impl Iterator<Item = &'static HostEntry> {
    let marker = marker(env::var_os("HOME"));
    HOSTS.iter().filter(move |entry| {
        entry.name == orca::ENTRY.name
            || match &marker {
                Marker::Missing => false,
                Marker::Present(value) => value["hosts"].get(entry.name).is_some(),
                Marker::Unreadable => true,
            }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn absent_marker_costs_one_stat_and_no_state_reads_per_command() {
        let path = Path::new(MARKER_PATH);
        let checks = Cell::new(0);
        for command in 1..=2 {
            let found = read_marker(
                path,
                |checked| {
                    assert_eq!(checked, path);
                    checks.set(checks.get() + 1);
                    Err(io::ErrorKind::NotFound.into())
                },
                |_| panic!("a missing marker must not read state"),
            );
            assert!(matches!(found, Marker::Missing));
            assert_eq!(checks.get(), command);
        }
    }

    #[test]
    fn unreadable_or_invalid_marker_cannot_be_treated_as_missing() {
        let path = Path::new(MARKER_PATH);
        assert!(matches!(
            read_marker(
                path,
                |_| Err(io::ErrorKind::PermissionDenied.into()),
                |_| panic!("stat failed")
            ),
            Marker::Unreadable
        ));
        assert!(matches!(
            read_marker(
                path,
                |_| Ok(()),
                |_| Ok(br#"{"version":2,"hosts":{}}"#.to_vec())
            ),
            Marker::Unreadable
        ));
        assert!(matches!(
            read_marker(
                path,
                |_| Ok(()),
                |_| Ok(br#"{"version":1,"hosts":{"herdr":{"sessions":{},"plans":[]}}}"#.to_vec())
            ),
            Marker::Present(_)
        ));
    }
}
