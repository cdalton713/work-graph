//! Agent host selection and capabilities.

mod fill;
pub(crate) use fill::mailbox;
pub(crate) use fill::workers::{
    check_older_worker, finish_receipt, resume_herdr_worker, send_follow_up, stop_worker,
    wake_coordinator_for_mail, watch_mail,
};
pub(crate) use fill::{prepare, remote};
mod commands;
pub(crate) use commands::Commands;
mod herdr;
pub(crate) use herdr::{
    WorkerState, diagnostics as sender_diagnostics, remote_worker, run_sender, sender_health,
};
pub(crate) use herdr::{herdr_live_health_paths, herdr_recoverable_launch_ms};
pub(crate) use herdr::{
    worker_first_prompt as herdr_worker_first_prompt, worker_restarted as herdr_worker_restarted,
    worker_state as herdr_worker_state,
};

pub(crate) enum SenderHealth {
    MissingHeartbeat,
    LastRan(i64),
    SessionListFailed(String),
}

pub(crate) fn hosted_precheck_command(
    session: Option<&str>,
    command: &str,
    dir: &Path,
) -> crate::automation::machine::Result<u8> {
    let session = session.map(str::to_owned).unwrap_or_else(herdr::session);
    let host = herdr::ENTRY.host;
    if host
        .ensure_running(&serde_json::json!({"herdr_session":session}))
        .into_result()
        .is_err()
    {
        println!("skip: herdr session {session} is not running and could not be started");
        return Ok(1);
    }
    let result = fill::duties::check_command(&session, command, dir)?;
    io::stdout().write_all(&result.stdout)?;
    io::stderr().write_all(&result.stderr)?;
    Ok(result
        .status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(2))
}
mod orca;
mod presence;
mod storage;
#[cfg(feature = "testhost")]
mod testhost;

pub use crate::{automation::production::Effort, jobs::lifecycle::Context};
use crate::{diagnostics::Lines, state::Config};
pub(crate) use presence::{coordinator_paths, hosted_wake_enabled, record_keymap};
use serde_json::Value;
use std::{
    env,
    error::Error,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};
pub use storage::{HOST_SUPPORT_SINCE, open_hosts, rows, view, write_row};
pub(crate) use storage::{check_caller, prune_empty_hosted, rollback_guard, selected_row};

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
    /// Worktree details from the host.
    pub details: Value,
    /// Canonical local path of a newly created coordinator worktree.
    pub local_path: Option<PathBuf>,
}

#[derive(Clone, Copy)]
pub enum StartKind {
    Dispatch,
    Claim,
    Review {
        kind: &'static str,
        prefix: &'static str,
        part: &'static str,
    },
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
    pub display: &'a str,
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

pub struct SenderContext<'a> {
    pub dir: Option<&'a Path>,
    pub config: &'a Config,
    pub settings: &'a Value,
    pub resources: Option<&'a Path>,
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
        ctx: &Context<'_>,
        key: &str,
        request: &StartRequest<'_>,
    ) -> Result<u8, String> {
        fill::workers::start(self, ctx, key, request)
    }
    fn follow_up(
        &self,
        ctx: &Context<'_>,
        key: &str,
        request: &FollowUp<'_>,
    ) -> Result<u8, String> {
        fill::workers::follow_up(self, ctx, key, request)
    }
    fn stop_worker(&self, _row: &Value) -> Outcome<()> {
        not_used(self)
    }
    fn installed_agents(&self) -> Outcome<Vec<String>> {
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
    fn mail_binding(&self, row: &Value, name: &str) -> Result<Value, String> {
        Ok(serde_json::json!({"agent_name":name, "workspace":row["worktree"]}))
    }
    fn mail_coordinator(&self, _dir: &Path) -> Outcome<Option<Value>> {
        Outcome::Done(None)
    }
    /// The binding for a prompt to the worker of a run row, or for its stop. It is none when the
    /// worker ended, and an error when it is not clear which agent is the worker.
    fn worker_binding(&self, row: &Value) -> Result<Option<Value>, String> {
        Ok(Some(row["binding"].clone()))
    }
    fn trust_worker(&self, _kind: &str, _path: &Path) -> Result<(), String> {
        Ok(())
    }
    /// Run the setup script of the repository. The result is false when it has none.
    fn setup_worker(&self, _path: &Path, _name: &str) -> Result<bool, String> {
        Ok(false)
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
    fn sender_status(&self, _context: &SenderContext<'_>) -> Lines {
        Vec::new()
    }
    fn install_sender(&self, _approve: Option<&str>, _out: &mut dyn Write) -> Result<u8, String> {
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
    herdr::ENTRY,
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

/// Resolve a host tag from a binding. Physical row fields may contain arbitrary legacy data.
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
        Some(value) if valid_marker(&value) => Marker::Present(value),
        _ => Marker::Unreadable,
    }
}

fn valid_marker(value: &Value) -> bool {
    value["version"] == 1
        && value["hosts"].as_object().is_some_and(|hosts| {
            hosts.values().all(|host| {
                host["plans"]
                    .as_array()
                    .is_some_and(|plans| plans.iter().all(Value::is_string))
                    && host["sessions"].as_object().is_some_and(|sessions| {
                        sessions.values().all(|session| {
                            session["seen"].as_str().is_some_and(|seen| {
                                chrono::DateTime::parse_from_rfc3339(seen).is_ok()
                            })
                        })
                    })
            })
        })
}

fn warn_marker(error: impl std::fmt::Display) {
    static WARNED: OnceLock<()> = OnceLock::new();
    WARNED.get_or_init(|| eprintln!("wg: warning: {error}"));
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

fn command_marker() -> &'static Marker {
    static MARKER: OnceLock<Marker> = OnceLock::new();
    MARKER.get_or_init(|| {
        let snapshot = marker(env::var_os("HOME"));
        if matches!(snapshot, Marker::Unreadable) {
            warn_marker("hosts.json cannot be read");
        }
        snapshot
    })
}

/// Nested services use the same marker snapshot as the command.
pub(crate) fn gate() {
    if (herdr::ENTRY.detect)() {
        presence::record_caller();
    }
    let _ = command_marker();
}

/// A long-lived sender checks again at the start of each subsequent pass.
/// This release reads the marker only. Sender duties will consume the refreshed snapshot.
pub(crate) fn refresh_sender_marker() {
    let _ = marker(env::var_os("HOME"));
}

/// Return the hosts recorded in the command's marker snapshot.
pub fn installed() -> impl Iterator<Item = &'static HostEntry> {
    let marker = command_marker();
    HOSTS.iter().filter(move |entry| {
        entry.name == orca::ENTRY.name
            || match marker {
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
        let status = Command::new("python3")
            .arg("-IB")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host/marker_fixture.py"))
            .arg(env::current_exe().unwrap())
            .status()
            .unwrap();
        assert!(status.success(), "marker command fixtures failed");
    }

    #[test]
    fn marker_fixture_command() {
        let Some(arguments) = env::var_os("WG_MARKER_FIXTURE_ARGS") else {
            return;
        };
        let arguments: Vec<String> = serde_json::from_str(arguments.to_str().unwrap()).unwrap();
        let args = arguments.iter().map(String::as_str).collect::<Vec<_>>();

        let code = match args[0] {
            "dispatch" | "claim" | "cleanup" => {
                crate::jobs::run_test_command(&args).unwrap().into()
            }
            "move" | "load" => crate::workflow::run_test_command(&args).unwrap().into(),
            "doctor" => crate::integration::command(args.iter().map(OsString::from)).unwrap(),
            "join" => crate::page::preview(&arguments).unwrap().status.into(),
            _ => {
                let argv = std::iter::once("wg")
                    .chain(args.iter().copied())
                    .map(OsString::from)
                    .collect::<Vec<_>>();
                crate::automation::local_command(&argv).unwrap()
            }
        };
        assert_eq!(code, std::process::ExitCode::SUCCESS, "{args:?}");
        assert_eq!(
            (MARKER_CHECKS.get(), MARKER_STATS.get(), MARKER_READS.get()),
            (1, 1, 0),
            "{args:?}"
        );
    }

    #[test]
    fn registered_orca_handles_mail_and_sender_operations() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        const CHILD: &str = "WG_ORCA_CAPABILITY_FIXTURE";
        if env::var_os(CHILD).is_none() {
            let home = tempfile::tempdir().unwrap();
            let root = home.path();
            let plugin = root.join("orca-plugin");
            fs::create_dir_all(&plugin).unwrap();
            fs::write(plugin.join("orca-plugin.json"), "{}").unwrap();
            let skill = root.join("skills/work-graph");
            fs::create_dir_all(&skill).unwrap();
            let skills = root.join(".agents/skills");
            fs::create_dir_all(&skills).unwrap();
            symlink(skill, skills.join("work-graph")).unwrap();
            let orca = root.join("orca");
            fs::write(&orca, r#"#!/bin/sh
case "$1 $2" in
  'orchestration reply')
    [ "$(/bin/cat)" = 'fixture reply' ] || exit 1
    printf '{"result":{"message":{"id":"fixture"}}}'
    ;;
  'plugin list')
    if [ -f "$HOME/registered-plugin.json" ]; then
        /bin/cat "$HOME/registered-plugin.json"
    else
        printf '{"ok":true,"result":{"plugins":[]}}'
    fi
    ;;
  'plugin inspect')
    printf '{"ok":true,"result":{"contentHash":"fixture"}}'
    ;;
  'plugin install')
    if [ "$4" = '--approve' ] && [ "$5" = 'fixture-approval' ]; then
        printf '{"ok":true,"result":{"plugins":[{"pluginKey":"fixture.wg-agents","status":"active","source":{"contentHash":"fixture","reference":"%s"}}]}}' "$3" > "$HOME/registered-plugin.json"
        printf '{"ok":true,"result":{}}'
    else
        printf '{"ok":false,"error":{"code":"approval_required","data":{"command":"orca plugin install --approve fixture-approval"}}}'
    fi
    ;;
  *) exit 1 ;;
esac
"#).unwrap();
            fs::set_permissions(&orca, fs::Permissions::from_mode(0o755)).unwrap();
            for (scenario, message) in [
                (
                    "needs-approval",
                    "To approve it, run: wg agents --install --approve fixture-approval",
                ),
                (
                    "approved",
                    "the Orca plugin fixture.wg-agents is installed and current (active)",
                ),
            ] {
                let output = Command::new(env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "host::tests::registered_orca_handles_mail_and_sender_operations",
                    ])
                    .env_clear()
                    .env("HOME", root)
                    .env("PATH", root)
                    .env("ORCA_CLI_COMMAND", &orca)
                    .env(CHILD, scenario)
                    .output()
                    .unwrap();
                let stdout = String::from_utf8_lossy(&output.stdout);
                assert!(output.status.success(), "{scenario}: {stdout}");
                assert!(stdout.contains(message), "{scenario}: {stdout}");
            }
            return;
        }

        let approved = env::var(CHILD).unwrap() == "approved";
        let mut args = vec!["wg", "agents", "--install"];
        if approved {
            args.extend(["--approve", "fixture-approval"]);
        }
        let args = args.into_iter().map(OsString::from).collect::<Vec<_>>();
        let code = crate::automation::local_command(&args).unwrap();
        assert_eq!(
            code,
            std::process::ExitCode::from(if approved { 0 } else { 3 })
        );
        assert_eq!(
            (MARKER_CHECKS.get(), MARKER_STATS.get(), MARKER_READS.get()),
            (1, 1, 0)
        );
        if !approved {
            return;
        }

        let ask = Ask {
            id: "fixture",
            run: None,
        };
        assert!(matches!(
            for_row(&Value::Null).unwrap().reply(&ask, "fixture reply"),
            Outcome::Done(_)
        ));
        let host = installed().find(|entry| entry.name == "orca").unwrap().host;
        let home = PathBuf::from(env::var_os("HOME").unwrap());
        let dir = home.join("sample-core");
        fs::create_dir(&dir).unwrap();
        let stamp = crate::automation::activity::stamp_path(&dir).unwrap();
        fs::create_dir_all(stamp.parent().unwrap()).unwrap();
        fs::write(stamp, r#"{"at":"2000-01-01T00:00:00Z"}"#).unwrap();
        let config = Config::discover().unwrap();
        let report = config.report(None).unwrap();
        let lines = host.sender_status(&SenderContext {
            dir: Some(&dir),
            config: &config,
            settings: &report["config"],
            resources: Some(&home),
        });
        assert!(
            lines
                .iter()
                .any(|(_, line)| line.contains("fixture.wg-agents"))
        );
        assert!(lines.iter().any(|(_, line)| line == "agents: service stopped; last send: 2000-01-01T00:00:00Z"));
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
