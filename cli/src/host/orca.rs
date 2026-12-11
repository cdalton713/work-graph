use super::*;
use crate::{
    automation::{
        activity,
        arguments::{Autostart, Health},
        machine, manage, notices, precheck, sender,
    },
    diagnostics::services,
    jobs::{launch, worktree},
    providers::collaboration,
    workflow::cleanup,
};
use std::{cell::Cell, fmt::Write as _};

pub(super) enum Orca {
    Dispatch,
    Workflow,
    Cleanup,
}

pub(super) const WORKFLOW: Orca = Orca::Workflow;
pub(super) const CLEANUP: Orca = Orca::Cleanup;

pub(super) const ENTRY: HostEntry = HostEntry {
    name: "orca",
    detect: || {
        ["ORCA_AGENT_SESSION_ID", "ORCA_TERMINAL_HANDLE"]
            .iter()
            .any(|key| env::var_os(key).is_some_and(|value| !value.is_empty()))
    },
    host: &Orca::Dispatch,
    row_binding: |row| row.get("worktree").filter(|id| id.is_string()).cloned(),
    agent_kind: shared_agent_kind,
    skill_reference: "references/host-orca.md",
};

fn read<T, E: Into<Box<dyn Error>>>(result: Result<T, E>) -> Outcome<T> {
    match result {
        Ok(value) => Outcome::Done(value),
        Err(error) => Outcome::Unavailable(error.into()),
    }
}

// The old helpers report stderr without classifying transport failures.
// Preserve that text and treat ambiguous writes as unconfirmed.
fn write<T, E: std::fmt::Display>(result: Result<T, E>) -> Outcome<T> {
    match result {
        Ok(value) => Outcome::Done(value),
        Err(error) => Outcome::Unconfirmed(error.to_string(), None),
    }
}

impl Workspace {
    fn from_details(details: Value) -> Self {
        Self {
            details,
            local_path: None,
        }
    }
}

impl Host for Orca {
    fn name(&self) -> &'static str {
        ENTRY.name
    }

    fn list_workspaces(&self, _repo: &Path) -> Outcome<Inventory<Workspace>> {
        let list = || -> machine::Result<_> {
            let args = ["worktree", "list", "--limit", "10000"];
            let mut response = match self {
                Self::Dispatch => worktree::request(&args)?,
                Self::Workflow | Self::Cleanup => cleanup::orca(&args)?,
            };
            let complete = response["truncated"] != true;
            let items = if !complete {
                Vec::new()
            } else {
                match (response.get_mut("worktrees").map(Value::take), self) {
                    (Some(Value::Array(items)), _) => items,
                    (value, Self::Cleanup) => serde_json::from_value(value.unwrap_or_default())?,
                    (_, Self::Dispatch) => return Err("expected an array".into()),
                    _ => return Err("missing worktrees".into()),
                }
            };
            Ok(Inventory {
                complete,
                items: items.into_iter().map(Workspace::from_details).collect(),
            })
        };
        read(list())
    }

    fn workspace_for(&self, path: &Path) -> Outcome<Option<Workspace>> {
        read(
            machine::orca(&[
                "worktree",
                "show",
                "--worktree",
                &format!("path:{}", path.display()),
            ])
            .map(|mut reply| {
                reply
                    .get_mut("worktree")
                    .map(Value::take)
                    .map(Workspace::from_details)
            }),
        )
    }

    fn create_workspace(&self, request: &WorkspaceRequest<'_>) -> Outcome<Workspace> {
        let WorkspaceRequest {
            name,
            branch,
            parent,
            base,
            setup,
        } = request;
        let result = match parent {
            WorkspaceParent::Child(parent) => worktree::create(name, branch, parent, base, setup),
            WorkspaceParent::Core { repo, selector } => {
                return write(
                    collaboration::create_core_worktree(repo, name, branch, selector, base).map(
                        |path| Workspace {
                            details: Value::Null,
                            local_path: Some(path),
                        },
                    ),
                );
            }
        };
        write(result.map(|details| Workspace {
            details,
            local_path: None,
        }))
    }

    fn name_workspace(&self, id: &str, display: &str) -> Outcome<()> {
        let args = [
            "worktree",
            "set",
            "--worktree",
            &format!("id:{id}"),
            "--display-name",
            display,
        ];
        write(
            match self {
                Self::Dispatch => worktree::request(&args),
                Self::Workflow | Self::Cleanup => cleanup::orca(&args),
            }
            .map(|_| ()),
        )
    }

    fn remove_workspace(&self, id: &str) -> Outcome<()> {
        write(cleanup::orca(&["worktree", "rm", "--worktree", &format!("id:{id}")]).map(|_| ()))
    }

    fn start_worker(
        &self,
        ctx: &Context<'_>,
        key: &str,
        request: &StartRequest<'_>,
    ) -> Result<u8, String> {
        let (command, step) = match request.kind {
            StartKind::Dispatch => ("dispatch", "start"),
            StartKind::Claim => ("claim", "send"),
        };
        let args = launch::start_args(request.row, request.spec, request.title)?;
        launch::launch(ctx, key, command, step, request.row, args)
    }

    fn follow_up(
        &self,
        ctx: &Context<'_>,
        key: &str,
        request: &FollowUp<'_>,
    ) -> Result<u8, String> {
        launch::launch(
            ctx,
            key,
            "claim",
            "send",
            request.row,
            (request.orca_args)(request),
        )
    }

    fn printed_dispatch(&self, request: &DispatchCommands<'_>) -> String {
        use launch::quote;

        let branch = quote(request.branch);
        let lower = quote(request.lower);
        let plan_dir = quote(&request.dir.to_string_lossy());
        let parent = request.stax_parent.map(quote);
        let tracking = parent.as_ref().map_or_else(
            || ", not tracked by stax".into(),
            |parent| format!(", stax parent {parent}"),
        );
        let mut text = format!(
            "branch {branch} on {lower}{tracking}\nRun these in order. Each <...> is an id or a path from Orca's output:\n  orca worktree list --json    # find the coordinator at {plan_dir}\n"
        );
        let Some(child) = request.child else {
            return text;
        };
        if let Some(lane) = &request.lane {
            let stack = quote(lane.name);
            let stack_branch = quote(lane.branch);
            let base = quote(lane.base);
            writeln!(text,
                "  orca worktree create --name {stack} --branch {stack_branch} --parent-worktree id:<core-id> --base-branch {base} --setup skip --json    # only when {stack} is missing"
            ).unwrap();
        }
        writeln!(text,
            "  orca worktree create --name {} --branch {branch} --base-branch {lower} --parent-worktree id:<parent-id> --setup run --json",
            quote(child)
        ).unwrap();
        writeln!(
            text,
            "  orca worktree set --worktree id:<child-id> --display-name {} --json",
            quote(request.display)
        )
        .unwrap();
        if let Some(parent) = parent {
            writeln!(
                text,
                "  (cd \"<child-path>\" && st branch track --parent {parent})"
            )
            .unwrap();
        }
        writeln!(
            text,
            "  wg dispatch {plan_dir} {} --worktree \"<child-path>\"",
            quote(request.key)
        )
        .unwrap();
        text
    }

    fn printed_follow_up(&self, dir: &Path, key: &str, command: &WorkerCommand<'_>) -> String {
        use launch::quote;

        let (spec, args, extra) = match command {
            WorkerCommand::Start(request) => (
                request.spec.to_string_lossy(),
                launch::start_args(request.row, request.spec, request.title)
                    .expect("validated worker start request"),
                " worktree=<worktree-id> run_id=<run_id>",
            ),
            WorkerCommand::FollowUp(request) => (
                request.spec.to_string_lossy(),
                (request.orca_args)(request),
                "",
            ),
        };
        let command = args
            .iter()
            .map(|arg| quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "spec {}\n  orca {command} --json\n  wg started {} {} dispatch=<dispatch_id> task=<task_id>{extra}\n",
            quote(&spec),
            quote(&dir.to_string_lossy()),
            quote(key)
        )
    }

    fn agents(&self, scope: Scope) -> Outcome<Inventory<Value>> {
        read(
            machine::agents(matches!(scope, Scope::Local)).map(|items| Inventory {
                complete: true,
                items,
            }),
        )
    }

    fn live_coordinators(&self) -> Outcome<Inventory<PathBuf>> {
        read(precheck::live().map(|agents| {
            Inventory {
                complete: true,
                items: agents
                    .iter()
                    .map(|agent| PathBuf::from(machine::text(&agent["path"])))
                    .collect(),
            }
        }))
    }

    fn ready_for_input(&self, agent: &Value) -> bool {
        sender::terminal_ready(agent).unwrap_or(false)
    }

    fn open_asks(&self, effort: &Effort<'_>) -> Outcome<Vec<Value>> {
        Outcome::Done(notices::asks(effort))
    }

    fn deliver_page_reply(&self, effort: &Effort<'_>, reply: &Value) -> Value {
        sender::deliver(effort, reply)
    }

    fn install_schedule(
        &self,
        kind: ScheduleKind,
        effort: &EffortRef<'_>,
    ) -> Result<String, String> {
        schedule(kind, effort, true, false)
    }

    fn show_schedule(&self, kind: ScheduleKind, effort: &EffortRef<'_>) -> Result<String, String> {
        schedule(kind, effort, false, false)
    }

    fn remove_schedule(
        &self,
        kind: ScheduleKind,
        effort: &EffortRef<'_>,
    ) -> Result<String, String> {
        schedule(kind, effort, false, true)
    }
}

fn schedule(
    kind: ScheduleKind,
    effort: &EffortRef<'_>,
    install: bool,
    uninstall: bool,
) -> Result<String, String> {
    match kind {
        ScheduleKind::Autostart => manage::autostart(
            &Autostart {
                dir: effort.dir.into(),
                install,
                uninstall,
                agent: effort.agent.map(str::to_owned),
                model: effort.model.map(str::to_owned),
                effort: effort.effort.map(str::to_owned),
            },
            effort.config,
            effort.program,
        ),
        ScheduleKind::Health => manage::health_schedule(
            &Health {
                dir: effort.dir.into(),
                install,
                uninstall,
                due: false,
                report: None,
            },
            effort.config,
            effort.program,
        ),
    }
    .map_err(|error| error.to_string())
}

// This context belongs to the Orca plugin code. The Host method accepts only approval.
struct SenderInstall<'a> {
    dir: &'a Path,
    label: &'a str,
    status: Cell<u8>,
}

impl Host for SenderInstall<'_> {
    fn name(&self) -> &'static str {
        ENTRY.name
    }

    fn install_sender(&self, approve: Option<&str>) -> Result<String, String> {
        let status = activity::plugin(
            self.dir,
            self.label,
            false,
            approve,
            &mut std::io::stdout().lock(),
        )
        .map_err(|error| error.to_string())?;
        self.status.set(status);
        Ok(String::new())
    }
}

pub(crate) fn install_sender(
    dir: &Path,
    label: &str,
    approve: Option<&str>,
) -> machine::Result<u8> {
    let orca = SenderInstall {
        dir,
        label,
        status: Cell::new(0),
    };
    let selected = for_caller();
    let host: &dyn Host = if selected.name() == ENTRY.name {
        &orca
    } else {
        selected
    };
    let message = host.install_sender(approve)?;
    if !message.is_empty() {
        println!("{message}");
    }
    Ok(orca.status.get())
}

struct SenderStatus<'a> {
    dir: Option<&'a Path>,
    config: &'a Config,
    settings: &'a Value,
    resources: Option<&'a Path>,
}

impl Host for SenderStatus<'_> {
    fn name(&self) -> &'static str {
        ENTRY.name
    }

    fn sender_status(&self) -> Lines {
        services::sender_status(self.dir, self.config, self.settings, self.resources)
    }
}

pub(crate) fn sender_status(
    dir: Option<&Path>,
    config: &Config,
    settings: &Value,
    resources: Option<&Path>,
) -> Lines {
    let selected = for_caller();
    let orca = SenderStatus {
        dir,
        config,
        settings,
        resources,
    };
    let host: &dyn Host = if selected.name() == ENTRY.name {
        &orca
    } else {
        selected
    };
    host.sender_status()
}

struct Reply<'a, F> {
    send: &'a F,
}

impl<F> Host for Reply<'_, F>
where
    F: Fn(&str) -> io::Result<machine::Result<std::process::Output>>,
{
    fn name(&self) -> &'static str {
        ENTRY.name
    }

    fn reply(&self, _ask: &Ask<'_>, body: &str) -> Outcome<MsgRef> {
        match (self.send)(body) {
            Err(error) => Outcome::Unavailable(error.into()),
            Ok(result) => write(result.and_then(|out| {
                if out.status.success() {
                    Ok(None)
                } else {
                    Err(machine::process_error(&out).into())
                }
            })),
        }
    }
}

pub(crate) fn reply(
    ask: &Ask<'_>,
    body: &str,
    send: impl Fn(&str) -> io::Result<machine::Result<std::process::Output>>,
) -> Outcome<MsgRef> {
    let selected = for_caller();
    let orca = Reply { send: &send };
    let host: &dyn Host = if selected.name() == ENTRY.name {
        &orca
    } else {
        selected
    };
    host.reply(ask, body)
}
