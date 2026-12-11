//! Agent host selection and capabilities.

mod orca;
#[cfg(feature = "testhost")]
mod testhost;

pub use crate::{automation::production::Effort, jobs::lifecycle::Context};
use crate::{diagnostics::Lines, state::Config};
use serde_json::Value;
use std::{
    env,
    error::Error,
    ffi::OsString,
    fs, io,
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

pub enum WorkspaceParent<'a> {
    Child(&'a Value),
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
    row: &'a Value,
    spec: &'a Path,
    pub title: &'a str,
    pub kind: StartKind,
}

impl<'a> StartRequest<'a> {
    pub fn new(
        row: &'a Value,
        spec: &'a Path,
        title: &'a str,
        kind: StartKind,
    ) -> Result<Self, String> {
        spec.to_str().ok_or("invalid spec path")?;
        crate::jobs::lifecycle::field(row, "agent")?;
        Ok(Self {
            row,
            spec,
            title,
            kind,
        })
    }
}

pub struct FollowUp<'a> {
    pub row: &'a Value,
    pub dispatch: &'a str,
    pub spec: &'a Path,
    pub subject: &'a str,
    pub(crate) orca_args: fn(&Self) -> Vec<String>,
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
    pub child: Option<&'a str>,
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

pub type MsgRef = Option<String>;

#[derive(Clone, Copy)]
pub enum ScheduleKind {
    Autostart,
    Health,
}

pub struct EffortRef<'a> {
    pub dir: &'a Path,
    pub config: &'a Config,
    pub program: &'a Path,
    pub agent: Option<&'a str>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
}

pub trait Host {
    fn name(&self) -> &'static str;

    fn list_workspaces(&self, _repo: &Path) -> Outcome<Inventory<Workspace>> {
        not_used(self)
    }
    fn workspace_for(&self, _path: &Path) -> Outcome<Option<Workspace>> {
        not_used(self)
    }
    fn create_workspace(&self, _request: &WorkspaceRequest<'_>) -> Outcome<Workspace> {
        not_used(self)
    }
    fn name_workspace(&self, _id: &str, _display: &str) -> Outcome<()> {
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
    fn reply(&self, _ask: &Ask<'_>, _body: &str) -> Outcome<MsgRef> {
        not_used(self)
    }
    fn deliver_page_reply(&self, _effort: &Effort<'_>, reply: &Value) -> Value {
        serde_json::json!({"id": reply["id"], "status": "refused", "reason": unused_reason(self)})
    }

    fn install_schedule(
        &self,
        _kind: ScheduleKind,
        _effort: &EffortRef<'_>,
    ) -> Result<String, String> {
        not_used_error(self)
    }
    fn show_schedule(
        &self,
        _kind: ScheduleKind,
        _effort: &EffortRef<'_>,
    ) -> Result<String, String> {
        not_used_error(self)
    }
    fn remove_schedule(
        &self,
        _kind: ScheduleKind,
        _effort: &EffortRef<'_>,
    ) -> Result<String, String> {
        not_used_error(self)
    }
    fn sender_status(&self) -> Lines {
        Vec::new()
    }
    fn install_sender(&self, _approve: Option<&str>) -> Result<String, String> {
        not_used_error(self)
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
    pub host: &'static (dyn Host + Sync),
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
        .map(|entry| entry.host as &dyn Host)
}

pub(crate) fn for_workflow() -> &'static dyn Host {
    let host = for_caller();
    if host.name() == orca::ENTRY.name {
        &orca::WORKFLOW
    } else {
        host
    }
}

pub(crate) fn for_cleanup() -> &'static dyn Host {
    let host = for_caller();
    if host.name() == orca::ENTRY.name {
        &orca::CLEANUP
    } else {
        host
    }
}

pub(crate) use orca::{install_sender, reply, sender_status};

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

#[cfg(test)]
thread_local! {
    static MARKER_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MARKER_STATS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MARKER_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn marker(home: Option<OsString>) -> Marker {
    #[cfg(test)]
    MARKER_CHECKS.with(|count| count.set(count.get() + 1));
    home.filter(|home| !home.is_empty())
        .map_or(Marker::Missing, |home| {
            read_marker(
                &PathBuf::from(home).join(MARKER_PATH),
                |path| {
                    #[cfg(test)]
                    MARKER_STATS.with(|count| count.set(count.get() + 1));
                    fs::symlink_metadata(path).map(|_| ())
                },
                |path| {
                    #[cfg(test)]
                    MARKER_READS.with(|count| count.set(count.get() + 1));
                    fs::read(path)
                },
            )
        })
}

/// Read the marker at the command boundary. Admission will use this snapshot.
pub(crate) fn gate() {
    let _hosts = installed();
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
    use std::process::Command;

    #[test]
    fn absent_marker_costs_one_stat_and_no_state_reads_per_command() {
        const CHILD: &str = "WG_MARKER_COST_TEST";
        if env::var_os(CHILD).is_none() {
            let home = tempfile::tempdir().unwrap();
            let out = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "host::tests::absent_marker_costs_one_stat_and_no_state_reads_per_command",
                ])
                .env_clear()
                .env("HOME", home.path())
                .env("PATH", home.path())
                .env("ORCA_CLI_COMMAND", "/usr/bin/false")
                .env(CHILD, "1")
                .current_dir(home.path())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
            return;
        }

        // Use the real command handlers. The private home has no plans or marker
        // and its PATH keeps the commands from calling the installed host.
        let counts = || (MARKER_CHECKS.get(), MARKER_STATS.get(), MARKER_READS.get());
        for arguments in [
            &["dispatch", "missing-core", "task"][..],
            &["claim", "missing-core", "task", "dispatch"],
            &["cleanup", "missing-core"],
            &["move", "missing-core", "task", "Merged"],
            &["load", "missing-core"],
            &["next", "missing-core"],
            &["watch", "missing-core"],
            &["wake", "missing-core"],
            &["tick"],
            &["autostart", "missing-core"],
            &["health", "missing-core", "--due"],
            &["health", "missing-core"],
            &["agents", "--once"],
            &["agents", "--uninstall"],
            &["doctor"],
        ] {
            let (checks, stats, reads) = counts();
            match arguments[0] {
                "dispatch" | "claim" | "cleanup" => crate::jobs::run_test_command(arguments),
                "move" | "load" => crate::workflow::run_test_command(arguments),
                "doctor" => {
                    let _ =
                        crate::integration::command(arguments.iter().map(OsString::from)).unwrap();
                }
                _ => {
                    let args = std::iter::once("wg")
                        .chain(arguments.iter().copied())
                        .map(OsString::from)
                        .collect::<Vec<_>>();
                    let _ = crate::automation::local_command(&args).unwrap();
                }
            }
            assert_eq!(counts(), (checks + 1, stats + 1, reads), "{arguments:?}");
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
