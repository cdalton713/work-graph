use super::*;
use crate::host::fill::trust;
use std::time::Instant;

pub(super) mod coordinator;
pub(super) mod setup;
use coordinator::{Coordinator, reason};

const CLAUDE_INTERRUPT_DELAY: Duration = Duration::from_millis(300);

/// The saved binding is filled with the tab and pane after herdr confirms them.
/// The request adds a worktree path, agent kind, arguments, and optional first prompt.
pub(super) fn start(request: &Value) -> Result<Value> {
    let mut binding = Binding::read(request)?;
    // Only the agent that this start confirms counts.
    binding.identity = None;
    let target = binding.target();
    let kind = request["agent"].as_str().unwrap_or_default();
    if super::super::shared_agent_kind(kind).is_none() {
        return Err(Error::Refused(format!("no trust rule for agent {kind}")));
    }
    let ssh_alias = request["ssh_alias"].as_str();
    let path = Path::new(field(request, "path")?);
    let path = if binding.machine.is_none() {
        path.canonicalize().map_err(Error::unavailable)?
    } else {
        if !path.is_absolute() || ssh_alias.is_none() {
            return Err(Error::Refused(
                "remote start requires a canonical path and an SSH alias".into(),
            ));
        }
        path.to_path_buf()
    };
    let cwd = path
        .to_str()
        .ok_or_else(|| Error::Refused("invalid herdr worktree path".into()))?;
    let workspace = binding
        .workspace
        .clone()
        .ok_or_else(|| Error::Refused("herdr binding has no workspace".into()))?;
    let lock_key = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&json!([binding.session, binding.machine, binding.name]))
                .map_err(Error::unavailable)?
        )
    );
    let record = coordinator::records_dir()
        .map_err(Error::unavailable)?
        .join(lock_key)
        .with_extension("json");
    let lock = machine::state_lock(&record).map_err(Error::unavailable)?;
    lock.lock().map_err(Error::unavailable)?;

    let config = crate::state::Config::discover().map_err(Error::unavailable)?;
    let prepare_access = || trust::arguments(kind, &path, ssh_alias).map_err(Error::Refused);
    let (label, location) = if let Some(job) = request["restart_job"].as_str() {
        let label = restart_label(&binding, job);
        let location = recovery_location(&target, &binding, &workspace, cwd, &label)?;
        binding.tab = None;
        binding.pane = None;
        (label, location)
    } else {
        (
            binding.name.clone(),
            find_tab(&target, &workspace, &binding.name)?,
        )
    };
    let ((tab, pane), access_args) = match location {
        Some(location) => (location, None),
        None => {
            if binding.tab.is_some()
                || binding.pane.is_some()
                || target.agent(&binding.name)?.is_some()
            {
                return Err(Error::Refused(
                    "the saved herdr tab or agent is in a different location".into(),
                ));
            }
            let access_args = prepare_access()?;
            if binding.machine.is_none() && request["setup"] == "run" {
                setup::run(&path, &binding.name)?;
            }
            (
                create_tab(&target, &workspace, cwd, &label)?,
                Some(access_args),
            )
        }
    };
    if binding
        .tab
        .as_ref()
        .is_some_and(|expected| expected != &tab)
        || binding
            .pane
            .as_ref()
            .is_some_and(|expected| expected != &pane)
    {
        return Err(Error::Refused(
            "the herdr tab or pane does not match its saved binding".into(),
        ));
    }
    binding.tab = Some(tab);
    binding.pane = Some(pane.clone());
    let coordinator = Coordinator::new(&target, &binding, kind, cwd, &record);
    let mut recovered = false;
    // The terminal of the agent that this call launched, once herdr names it.
    let launched = std::cell::RefCell::new(None::<Option<String>>);
    let result = (|| {
        if health_name(&binding.name)
            && let Some(agent) = target.agent(&binding.name)?
            && binding.matches(&agent)
            && agent["cwd"] == cwd
            && inactive(&agent)
        {
            stop_finished_health(&target, &binding, cwd, &agent)?;
        }
        if let Some(agent) = target.agent(&binding.name)? {
            return existing(&target, &binding, &agent);
        }
        if let Some(coordinator) = &coordinator {
            recovered = coordinator.recover()?;
        }
        confirm_empty(&target, &pane)?;
        wait_shell(&target, &pane, cwd, Duration::from_secs(30))?;
        if let Some(agent) = target.agent(&binding.name)? {
            return existing(&target, &binding, &agent);
        }
        let args: Vec<String> = match request.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(args) => serde_json::from_value(args.clone()).map_err(Error::unavailable)?,
        };
        // A running Claude can overwrite its config while the setup script or tab starts.
        let access_args = access_args
            .filter(|_| kind != "claude" || binding.machine.is_some())
            .map_or_else(prepare_access, Ok)?;
        let launch = |access_args: &[String], recovered| {
            let mut command = vec![
                "agent",
                "start",
                &binding.name,
                "--kind",
                kind,
                "--pane",
                &pane,
                "--timeout",
                "60000",
                "--",
            ];
            command.extend(args.iter().map(String::as_str));
            command.extend(access_args.iter().map(String::as_str));
            if kind == "codex" {
                command.extend(["-c", "check_for_update_on_startup=false"]);
            }
            command.extend(config.agent_args(kind).iter().map(String::as_str));
            confirm_empty(&target, &pane)?;
            launched.replace(Some(None));
            let reply = target.json(&command, Duration::from_secs(65), true);
            if let Some(coordinator) = &coordinator {
                // herdr 0.9.5 returns these codes before it writes to the pane.
                let refused = reply.as_ref().is_err_and(|error| {
                    [
                        "invalid_agent_name",
                        "unsupported_agent_kind",
                        "invalid_agent_argument",
                        "invalid_agent_timeout",
                        "agent_pane_not_found",
                        "agent_pane_busy",
                        "agent_name_taken",
                    ]
                    .iter()
                    .any(|code| error.code(code))
                });
                coordinator.observe_launch(recovered, refused);
            }
            let reply = reply?;
            let agent = &reply["result"]["agent"];
            launched.replace(Some(agent["terminal_id"].as_str().map(String::from)));
            existing(&target, &binding, agent)
        };
        let result = match launch(&access_args, recovered) {
            Err(error) if !recovered && error.code("agent_not_ready") => {
                retry_trust(&target, &binding, kind, &pane, cwd, || {
                    launch(&prepare_access()?, false)
                })
            }
            result => result,
        };
        if !recovered
            && result.is_err()
            && let Some(coordinator) = &coordinator
            && coordinator.recover()?
        {
            recovered = true;
            return launch(&prepare_access()?, true);
        }
        match result {
            Err(Error::Unconfirmed(reason, _)) => {
                if let Some(agent) = target.agent(&binding.name)? {
                    return existing(&target, &binding, &agent);
                }
                if coordinator.is_none() {
                    confirm_empty(&target, &pane)?;
                }
                Err(Error::Unconfirmed(reason, Some(binding.name.clone())))
            }
            Err(error) if error.code("agent_pane_busy") => {
                confirm_empty(&target, &pane)?;
                Err(error)
            }
            result => result,
        }
    })();
    // Only the agent that this call launched gets the first prompt. An agent
    // that was already running keeps its own turns.
    let launched = launched.into_inner();
    let result = match (&coordinator, request["prompt"].as_str()) {
        (Some(coordinator), Some(prompt)) if let Some(terminal) = launched.clone() => result
            .and_then(|binding| {
                coordinator
                    .send_first_prompt(prompt, terminal)
                    .map(|()| binding)
            }),
        (None, Some(prompt)) => result.and_then(|value| {
            send_first_prompt(&target, &binding, prompt, launched.as_ref()).map(|()| value)
        }),
        _ => result,
    };
    let lost_name = result
        .as_ref()
        .is_err_and(|error| error.code("agent_name_not_found"));
    match coordinator {
        Some(coordinator) => coordinator.finish(result, recovered || lost_name, launched.is_some()),
        None => result,
    }
}

/// An agent gets its first prompt after readiness, not with `agent start`. A first turn that is
/// longer than the start limit makes herdr drop the name, and `wg` then finds no agent.
/// `launched` has the terminal of the agent that this call started, if herdr named it. An agent
/// from an interrupted start gets the prompt too, unless it already had a turn.
pub(super) fn send_first_prompt(
    target: &Target,
    binding: &Binding,
    prompt: &str,
    launched: Option<&Option<String>>,
) -> Result<()> {
    let unsent = |detail: &str| {
        Error::Unconfirmed(
            format!("agent step: the first prompt was not sent ({detail})"),
            Some(binding.name.clone()),
        )
    };
    let agent = target
        .agent(&binding.name)
        .map_err(|error| unsent(reason(&error)))?
        .filter(|agent| {
            binding.matches(agent)
                && launched
                    .and_then(Option::as_deref)
                    .is_none_or(|terminal| agent["terminal_id"] == terminal)
        })
        .ok_or_else(|| unsent("the launched agent is no longer in its pane"))?;
    // herdr counts the completed turns of an agent, but shows no count during a turn.
    if launched.is_none()
        && (agent["agent_status"] == "working" || !agent["completion_seq"].is_null())
    {
        return Ok(());
    }
    if !ready(&agent) {
        return Err(unsent("the agent is not ready for input"));
    }
    target
        .invoke(&["agent", "prompt", &binding.name, prompt])
        .map(|_| ())
        .map_err(|error| unsent(reason(&error)))
}

fn stop_finished_health(
    target: &Target,
    binding: &Binding,
    cwd: &str,
    previous: &Value,
) -> Result<()> {
    let terminal = field(previous, "terminal_id")?;
    let mut current = target.agent(&binding.name)?;
    for _ in 0..4 {
        let Some(agent) = current else {
            return Ok(());
        };
        if !binding.matches(&agent)
            || agent["cwd"] != cwd
            || agent["terminal_id"] != terminal
            || !finished_health(&agent)
        {
            return Err(Error::Refused(format!(
                "agent step: status check {} changed before replacement",
                binding.name
            )));
        }
        let sent = target.invoke(&["agent", "send-keys", &binding.name, "ctrl+c"]);
        let sent = sent.and_then(|_| {
            repeat_claude_interrupt(target, binding, &agent, |current| {
                current["cwd"] == cwd && finished_health(current)
            })
        });
        thread::sleep(Duration::from_secs(2));
        current = target.agent(&binding.name)?;
        if current.is_none() {
            return Ok(());
        }
        sent?;
    }
    Err(Error::Unconfirmed(
        "stop_unknown: herdr still lists the status check agent".into(),
        Some(binding.name.clone()),
    ))
}

fn repeat_claude_interrupt(
    target: &Target,
    binding: &Binding,
    agent: &Value,
    eligible: impl FnOnce(&Value) -> bool,
) -> Result<()> {
    if agent["agent"] != "claude" {
        return Ok(());
    }
    let terminal = field(agent, "terminal_id")?;
    thread::sleep(CLAUDE_INTERRUPT_DELAY);
    if let Some(current) = binding.find(target)?
        && binding.is(&current)
        && current["agent"] == "claude"
        && current["terminal_id"] == terminal
        && eligible(&current)
    {
        target.invoke(&["agent", "send-keys", binding.address(&current), "ctrl+c"])?;
    }
    Ok(())
}

fn restart_label(binding: &Binding, job: &str) -> String {
    format!("{}-{job}", binding.name)
}

/// The binding of the agent that an interrupted start of this job left running. No agent
/// starts here, so a tab that a person has split is no problem.
pub(super) fn restarted(row: &Value, job: &str, finished: bool) -> Result<Option<Value>> {
    let mut binding = Binding::read(&row["binding"])?;
    let target = binding.target();
    let Some(agent) = target.agent(&binding.name)? else {
        return Ok(None);
    };
    let workspace = binding
        .workspace
        .as_deref()
        .ok_or_else(|| Error::Refused("herdr binding has no workspace".into()))?;
    let pane = field(&agent, "pane_id")?;
    let panes = target.read(&["pane", "list", "--workspace", workspace])?;
    let Some(tab) = array(&panes["result"], "panes")?
        .iter()
        .find(|row| row["pane_id"] == pane)
        .and_then(|row| row["tab_id"].as_str())
    else {
        return Ok(None);
    };
    if !(binding.matches(&agent) && binding.tab.as_deref() == Some(tab)) {
        let label = restart_label(&binding, job);
        let tabs = target.read(&["tab", "list", "--workspace", workspace])?;
        if !array(&tabs["result"], "tabs")?.iter().any(|row| {
            row["tab_id"] == tab && (row["label"] == label || row["label"] == binding.name)
        }) {
            return Ok(None);
        }
    }
    binding.tab = Some(tab.into());
    binding.pane = Some(pane.into());
    if finished {
        return Ok(Some(binding.confirmed(&agent)));
    }
    existing(&target, &binding, &agent).map(Some)
}

fn recovery_location(
    target: &Target,
    binding: &Binding,
    workspace: &str,
    cwd: &str,
    restart_label: &str,
) -> Result<Option<(String, String)>> {
    if let Some(found) = find_tab(target, workspace, restart_label)? {
        return Ok(Some(found));
    }
    if let (Some(tab), Some(pane)) = (&binding.tab, &binding.pane) {
        let reply = target.read(&["pane", "list", "--workspace", workspace])?;
        if array(&reply["result"], "panes")?
            .iter()
            .any(|row| row["pane_id"] == *pane && row["tab_id"] == *tab)
        {
            if target
                .agent(&binding.name)?
                .is_some_and(|agent| binding.matches(&agent))
            {
                return Ok(Some((tab.clone(), pane.clone())));
            }
            if !pane_has_agent(target, pane)? {
                match shell(target, pane, cwd, target.read_timeout()) {
                    Ok(true) => return Ok(Some((tab.clone(), pane.clone()))),
                    Ok(false) | Err(Error::Refused(_)) => (),
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(None)
}

fn location(tab: &Value, pane: &Value) -> Result<(String, String)> {
    Ok((field(tab, "tab_id")?.into(), field(pane, "pane_id")?.into()))
}

fn find_tab(target: &Target, workspace: &str, name: &str) -> Result<Option<(String, String)>> {
    let reply = target.read(&["tab", "list", "--workspace", workspace])?;
    let mut tabs = array(&reply["result"], "tabs")?
        .iter()
        .filter(|tab| tab["label"] == name);
    let Some(tab) = tabs.next() else {
        return Ok(None);
    };
    if tabs.next().is_some() || tab["pane_count"] != 1 || tab["number"] == 1 {
        return Err(Error::Refused(
            "the worker tab is ambiguous or is the workspace's first tab".into(),
        ));
    }
    let tab_id = field(tab, "tab_id")?;
    let reply = target.read(&["pane", "list", "--workspace", workspace])?;
    let mut panes = array(&reply["result"], "panes")?
        .iter()
        .filter(|pane| pane["tab_id"] == tab_id);
    let pane = panes
        .next()
        .ok_or_else(|| Error::unavailable("worker tab has no pane"))?;
    if panes.next().is_some() {
        return Err(Error::Refused(
            "the worker tab has more than one pane".into(),
        ));
    }
    location(tab, pane).map(Some)
}

fn create_tab(target: &Target, workspace: &str, cwd: &str, name: &str) -> Result<(String, String)> {
    match target.invoke(&[
        "tab",
        "create",
        "--workspace",
        workspace,
        "--cwd",
        cwd,
        "--label",
        name,
        "--no-focus",
    ]) {
        Ok(reply) => location(&reply["result"]["tab"], &reply["result"]["root_pane"]),
        Err(error @ Error::Unconfirmed(..)) => find_tab(target, workspace, name)?.ok_or(error),
        Err(error) => Err(error),
    }
}

fn process_info(target: &Target, pane: &str, timeout: Duration) -> Result<Value> {
    let mut reply = target.json(&["pane", "process-info", "--pane", pane], timeout, false)?;
    Ok(reply["result"]["process_info"].take())
}

fn shell(target: &Target, pane: &str, cwd: &str, timeout: Duration) -> Result<bool> {
    let info = process_info(target, pane, timeout)?;
    let foreground = array(&info, "foreground_processes")?;
    let shell = info["shell_pid"]
        .as_u64()
        .ok_or_else(|| Error::unavailable("herdr pane has no shell pid"))?;
    let is_shell = foreground.len() == 1
        && foreground[0]["pid"].as_u64() == Some(shell)
        && info["foreground_process_group_id"].as_u64() == Some(shell);
    if is_shell && foreground[0]["cwd"] != cwd {
        return Err(Error::Refused(format!(
            "agent step: pane {pane} has a different working directory"
        )));
    }
    Ok(is_shell)
}

fn wait_shell(target: &Target, pane: &str, cwd: &str, wait: Duration) -> Result<()> {
    let until = Instant::now() + wait;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Error::Refused(format!(
                "agent step: pane {pane} did not return to its shell"
            )));
        }
        if shell(target, pane, cwd, left.min(target.read_timeout()))? {
            return Ok(());
        }
        thread::sleep(Duration::from_secs(1).min(until.saturating_duration_since(Instant::now())));
    }
}

fn pane_has_agent(target: &Target, pane: &str) -> Result<bool> {
    Ok(target
        .agent_list()?
        .iter()
        .any(|agent| agent["pane_id"] == pane))
}

fn confirm_empty(target: &Target, pane: &str) -> Result<()> {
    if pane_has_agent(target, pane)? {
        return Err(Error::Refused(format!(
            "agent step: pane {pane} already contains an agent"
        )));
    }
    Ok(())
}

fn blocked(target: &Target, binding: &Binding) -> Error {
    let tail = target.tail(&binding.name, "detection");
    Error::Refused(match tail {
        Ok(screen) => format!("agent step: {} is blocked\n{screen}", binding.name),
        Err(_) => format!(
            "agent step: {} is blocked and its screen could not be read",
            binding.name
        ),
    })
}

fn existing(target: &Target, binding: &Binding, agent: &Value) -> Result<Value> {
    let state = state(agent)?;
    if !binding.matches(agent) {
        return Err(Error::Refused(
            "the herdr agent name belongs to another pane".into(),
        ));
    }
    match state {
        "blocked" => Err(blocked(target, binding)),
        "unknown" if agent["launch_pending"] == true => Err(Error::Unconfirmed(
            "herdr agent startup is pending".into(),
            Some(binding.name.clone()),
        )),
        _ => Ok(binding.confirmed(agent)),
    }
}

fn asks_for_trust(kind: &str, screen: &str) -> bool {
    match kind {
        // Claude Code 2.1.358 has the second text.
        "claude" => [
            "Is this a project you created or one you trust",
            "Trust this repository?",
        ]
        .iter()
        .any(|question| screen.contains(question)),
        "codex" => {
            screen.contains("Do you trust the contents of this directory")
                || (screen.contains("Folder access")
                    && screen.contains("Trust this folder?")
                    && screen.contains("Back to Agent Command Center"))
        }
        _ => false,
    }
}

fn retry_trust(
    target: &Target,
    binding: &Binding,
    kind: &str,
    pane: &str,
    cwd: &str,
    launch: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    let Some(agent) = target.agent(&binding.name)? else {
        return Err(Error::Refused(
            "agent step: the blocked agent exited before its screen could be read".into(),
        ));
    };
    if !binding.matches(&agent) {
        return Err(Error::Refused(
            "the blocked herdr agent is in a different pane".into(),
        ));
    }
    let coordinator = kind == "claude" && binding.name.starts_with("wgc-");
    if coordinator && ready(&agent) {
        return existing(target, binding, &agent);
    }
    let screen = target.tail(&binding.name, "detection")?;
    let trusted_dialog = asks_for_trust(kind, &screen);
    let refused = || Error::Refused(format!("agent step: {} is blocked\n{screen}", binding.name));
    if !trusted_dialog || agent["agent_status"] != "blocked" {
        return Err(refused());
    }
    target.invoke(&["agent", "send-keys", &binding.name, "esc"])?;
    let until = Instant::now() + Duration::from_secs(10);
    // This Codex dialog returns to the command center. The capture shows that
    // Ctrl-C exits it after Escape. Check the exact live agent again before input.
    let mut exit_center = kind == "codex" && screen.contains("Back to Agent Command Center");
    loop {
        let wait = until.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            return Err(refused());
        }
        let at_shell = shell(target, pane, cwd, wait.min(target.read_timeout()))?;
        let agent = target.agent(&binding.name)?;
        if !at_shell
            && coordinator
            && let Some(agent) = &agent
            && binding.matches(agent)
            && ready(agent)
        {
            return existing(target, binding, agent);
        }
        if agent.is_none() {
            if at_shell && !pane_has_agent(target, pane)? {
                return match launch() {
                    Err(error) if error.code("agent_not_ready") => Err(blocked(target, binding)),
                    result => result,
                };
            }
            if !at_shell && coordinator && pane_has_agent(target, pane)? {
                return Err(Error::Refused(format!(
                    "agent step: pane {pane} already contains an agent"
                )));
            }
        }
        if exit_center
            && !at_shell
            && agent.is_some_and(|agent| binding.matches(&agent) && ready(&agent))
            && target
                .tail(&binding.name, "detection")?
                .contains("Ask Codex to do anything")
        {
            exit_center = false;
            target.invoke(&["agent", "send-keys", &binding.name, "ctrl+c"])?;
        }
        thread::sleep(Duration::from_secs(1).min(until.saturating_duration_since(Instant::now())));
    }
}

pub(super) fn stop(mut binding: Binding) -> Result<()> {
    let target = binding.target();
    let Some(mut agent) = binding.find(&target)? else {
        return Ok(());
    };
    if binding.pane.is_none()
        && let Some(workspace) = &binding.workspace
        && let Some((_, pane)) = find_tab(&target, workspace, &binding.name)?
    {
        binding.pane = Some(pane);
    }
    for _ in 0..4 {
        if !binding.is(&agent) {
            return Err(Error::Refused(
                "the herdr agent name belongs to another agent".into(),
            ));
        }
        let address = binding.address(&agent);
        let interrupt = ["agent", "send-keys", address, "ctrl+c", "ctrl+c"];
        let sent = if binding.machine.is_some() && agent["agent"] == "claude" {
            // Claude exits on a second key that comes soon. A second call to another machine is
            // too late.
            target.invoke(&interrupt).map(|_| ())
        } else {
            target
                .invoke(&interrupt[..4])
                .and_then(|_| repeat_claude_interrupt(&target, &binding, &agent, |_| true))
        };
        thread::sleep(Duration::from_secs(2));
        let Some(current) = binding.find(&target)? else {
            // An agent in the pane can still be this one, in a state that herdr shows differently.
            let pane = binding.pane.as_deref().or(agent["pane_id"].as_str());
            if target
                .agent_list()?
                .iter()
                .any(|other| other["pane_id"].as_str() == pane)
            {
                break;
            }
            return Ok(());
        };
        sent?;
        agent = current;
    }
    Err(Error::Unconfirmed(
        "stop_unknown: herdr still lists the agent".into(),
        Some(binding.name),
    ))
}

#[cfg(test)]
mod tests {
    use super::asks_for_trust;

    #[test]
    fn both_trust_questions_of_claude_are_known() {
        for screen in [
            " Is this a project you created or one you trust? (Like your own code)",
            " Trust this repository?\n\n /code/app\n Opened from /code/app-00\n",
        ] {
            assert!(asks_for_trust("claude", screen));
        }
        assert!(!asks_for_trust("claude", " Allow the proposed command?"));
        assert!(!asks_for_trust("codex", " Trust this repository?"));
    }
}
