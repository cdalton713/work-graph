use super::*;
use crate::{
    automation::{activity, live_loop, machine, manage, notices, precheck, sender},
    diagnostics::services,
    jobs::{launch, worktree},
    providers::collaboration,
    workflow::cleanup,
};
use std::fmt::Write as _;

struct Orca;

pub(super) const ENTRY: HostEntry = HostEntry {
    name: "orca",
    detect: || {
        ["ORCA_AGENT_SESSION_ID", "ORCA_TERMINAL_HANDLE"]
            .iter()
            .any(|key| env::var_os(key).is_some_and(|value| !value.is_empty()))
    },
    host: &Orca,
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

fn start_args(request: &StartRequest<'_>) -> Vec<String> {
    let row = request.row;
    let location = if let Some(id) = row["worktree"].as_str() {
        format!("id:{id}")
    } else if let Some(path) = row["path"].as_str() {
        format!("path:{path}")
    } else {
        "id:<child-id>".into()
    };
    let mut args = [
        "orchestration",
        "worker-start",
        "--spec-file",
        request.spec,
        "--task-title",
        request.title,
        "--worktree",
        &location,
        "--agent",
        request.agent,
        "--environment",
        "local",
    ]
    .map(str::to_owned)
    .to_vec();
    for field in ["model", "effort"] {
        if let Some(value) = row[field].as_str() {
            args.extend([format!("--{field}"), value.into()]);
        }
    }
    args
}

fn follow_up_args(request: &FollowUp<'_>) -> Vec<String> {
    vec![
        "orchestration".into(),
        "send".into(),
        "--to".into(),
        format!("dispatch:{}", request.dispatch),
        "--subject".into(),
        request.subject.into(),
        "--body-file".into(),
        request.spec.to_string_lossy().into_owned(),
    ]
}

impl Host for Orca {
    fn name(&self) -> &'static str {
        ENTRY.name
    }

    fn list_workspaces(&self, scope: WorkspaceScope) -> Outcome<Inventory<Value>> {
        let list = || -> machine::Result<_> {
            let args = ["worktree", "list", "--limit", "10000"];
            let mut response = match scope {
                WorkspaceScope::Dispatch => worktree::request(&args)?,
                WorkspaceScope::Workflow | WorkspaceScope::Cleanup => cleanup::orca(&args)?,
                WorkspaceScope::Schedule => machine::orca(&args)?,
            };
            let complete = response["truncated"] != true;
            let items = if !complete {
                Vec::new()
            } else {
                match (response.get_mut("worktrees").map(Value::take), scope) {
                    (Some(Value::Array(items)), _) => items,
                    (value, WorkspaceScope::Cleanup) => {
                        serde_json::from_value(value.unwrap_or_default())?
                    }
                    (_, WorkspaceScope::Dispatch) => return Err("expected an array".into()),
                    _ => return Err("missing worktrees".into()),
                }
            };
            Ok(Inventory { complete, items })
        };
        read(list())
    }

    fn workspace_for(&self, path: &str) -> Outcome<Option<Value>> {
        read(
            machine::orca(&["worktree", "show", "--worktree", &format!("path:{path}")])
                .map(|mut reply| reply.get_mut("worktree").map(Value::take)),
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
            WorkspaceParent::Schedule(id) => machine::orca(&[
                "worktree",
                "create",
                "--name",
                name,
                "--branch",
                branch,
                "--parent-worktree",
                &format!("id:{id}"),
                "--base-branch",
                base,
                "--setup",
                setup,
            ])
            .map(|mut reply| reply["worktree"].take())
            .map_err(|err| err.to_string()),
        };
        write(result.map(|details| Workspace {
            details,
            local_path: None,
        }))
    }

    fn name_workspace(&self, scope: WorkspaceScope, id: &str, display: &str) -> Outcome<()> {
        let args = [
            "worktree",
            "set",
            "--worktree",
            &format!("id:{id}"),
            "--display-name",
            display,
        ];
        write(
            match scope {
                WorkspaceScope::Dispatch => worktree::request(&args),
                WorkspaceScope::Workflow | WorkspaceScope::Cleanup => cleanup::orca(&args),
                WorkspaceScope::Schedule => machine::orca(&args).map_err(|err| err.to_string()),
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
        launch::launch(ctx, key, command, step, request.row, start_args(request))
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
            follow_up_args(request),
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
            quote(request.child)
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
                std::borrow::Cow::Borrowed(request.spec),
                start_args(request),
                " worktree=<worktree-id> run_id=<run_id>",
            ),
            WorkerCommand::FollowUp(request) => {
                (request.spec.to_string_lossy(), follow_up_args(request), "")
            }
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

    fn reply(&self, ask: &Ask<'_>, body: &str) -> io::Result<Outcome<()>> {
        Ok(write(live_loop::reply(ask.id, ask.run, body)?.and_then(
            |out| {
                if out.status.success() {
                    Ok(())
                } else {
                    Err(machine::process_error(&out).into())
                }
            },
        )))
    }

    fn deliver_page_reply(&self, effort: &Effort<'_>, reply: &Value) -> Value {
        sender::deliver(effort, reply)
    }

    fn installed_agents(&self) -> Outcome<Vec<Value>> {
        read(manage::installed())
    }

    fn install_schedule(&self, request: &ScheduleInstall<'_>) -> Outcome<String> {
        write(match request {
            ScheduleInstall::Create {
                name,
                trigger,
                prompt,
                provider,
                workspace,
                precheck,
                extra,
            } => manage::create(name, trigger, prompt, provider, workspace, precheck, extra),
            ScheduleInstall::Edit {
                id,
                precheck,
                prompt,
                agent,
            } => {
                let args = [
                    "automations",
                    "edit",
                    id,
                    "--precheck",
                    precheck,
                    "--prompt",
                    prompt,
                    "--enabled",
                ];
                if let Some((agent, extra)) = agent {
                    let mut args = args.map(str::to_owned).to_vec();
                    args.extend([
                        "--provider".into(),
                        (*agent).into(),
                        format!("--extra-agent-args={extra}"),
                    ]);
                    manage::call(&args)
                } else {
                    machine::orca(&args)
                }
                .map(|_| (*id).to_owned())
            }
        })
    }

    fn show_schedule(&self, id: &str) -> Outcome<Value> {
        read(machine::orca(&["automations", "show", id]))
    }

    fn remove_schedule(&self, id: &str) -> Outcome<()> {
        write(machine::orca(&["automations", "remove", id]).map(|_| ()))
    }

    fn sender_status(&self, probe: SenderProbe<'_>) -> Outcome<Option<Value>> {
        read(match probe {
            SenderProbe::Registration => services::plugin(),
            SenderProbe::Bundle(folder) => machine::orca(&["plugin", "inspect", folder]).map(Some),
        })
    }

    fn install_sender(&self, request: &SenderInstall<'_>, out: &mut dyn Write) -> Outcome<u8> {
        write(activity::plugin(
            request.dir,
            request.label,
            request.uninstall,
            request.approval,
            out,
        ))
    }
}
