//! Schedules for a host whose sender runs its own duties.
use crate::{
    automation::{machine::*, manage, scheduled, sender},
    host::{EffortRef, Host, ScheduleKind, check_caller, herdr, prune_empty_hosted, record_keymap},
    state::{PlanLock, load_keymap},
};
use serde_json::{Value, json};
use std::{path::Path, process::Command, time::Duration};

const HOST: &str = "herdr";

fn names(kind: ScheduleKind) -> (&'static str, &'static str) {
    match kind {
        ScheduleKind::Autostart => ("autostart", "autostart"),
        ScheduleKind::Health => ("health", "health_automation"),
    }
}

pub(in crate::host) fn schedule(
    kind: ScheduleKind,
    effort: &EffortRef<'_>,
    install: Option<bool>,
) -> Result<String> {
    let dir = effort.dir.canonicalize()?;
    let (name, field) = names(kind);
    let lock = PlanLock::acquire(&dir, Some(Duration::from_secs(5)))?;
    let mut km = load_keymap(&dir)?;
    check_caller(&km)?;
    let before = km.clone();
    let enabled = km["run"]["hosted"][HOST]["effort"][field].is_object();
    match install {
        None => Ok(if enabled {
            format!("{name} on: {HOST} sender")
        } else {
            format!("{name} off")
        }),
        Some(false) => {
            if enabled {
                let run = &mut km["run"];
                if let Some(row) = run["hosted"][HOST]["effort"].as_object_mut() {
                    row.shift_remove(field);
                }
                prune_empty_hosted(run);
                lock.save_keymap(&km)?;
                crate::local::record_workflow(&dir, name, &before, &km)?;
            }
            Ok(format!("{name} off"))
        }
        Some(true) => {
            let settings = effort.config.settings();
            if !plans(&sender::roots(settings, &[])?)?.contains(&dir) {
                return Err(format!("{name} requires an effort under tick_roots").into());
            }
            let session = herdr::session();
            let report = effort.config.report(Some(&dir))?;
            let mut agent = match kind {
                ScheduleKind::Autostart => report["agents"]["coordinator"].clone(),
                ScheduleKind::Health => json!({"agent":settings["health_agent"]}),
            };
            if let Some(kind) = effort
                .agent
                .filter(|kind| agent["agent"].as_str() != Some(kind))
            {
                agent = json!({"agent":kind});
            }
            if agent["agent"].is_null() {
                agent["agent"] = json!("claude");
            }
            for (key, value) in [("model", effort.model), ("effort", effort.effort)] {
                if let Some(value) = value {
                    agent[key] = json!(value);
                }
            }
            crate::state::validate_agents(&json!({"coordinator":agent}))?;
            let job = scheduled::sender_schedule(settings, HOST, effort.program, false)?;
            if matches!(kind, ScheduleKind::Health) {
                km["run"]["effort"]["health_worktree"] = json!(health_worktree(&dir, &report)?);
            }
            km["run"]["hosted"][HOST]["effort"][field] =
                json!({"herdr_session":session,"agent":agent});
            lock.save_keymap(&km)?;
            crate::local::record_workflow(&dir, name, &before, &km)?;
            record_keymap(&dir, &km);
            Ok(format!(
                "{name} on: {HOST} sender\nThe duty requires a running sender. If it is stopped, start it with:\n{job}"
            ))
        }
    }
}

fn health_worktree(dir: &Path, report: &Value) -> Result<std::path::PathBuf> {
    let slug = report["effort"]["slug"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            dir.file_name()?
                .to_str()?
                .strip_suffix("-core")
                .map(str::to_owned)
        })
        .ok_or("effort.slug is missing in plan.json")?;
    let name = format!("{slug}-health");
    let branch = format!("{}{name}", text(&report["config"]["branch_prefix"]));
    let host = herdr::ENTRY.host;
    let inventory = host.list_workspaces(dir).into_result()?;
    if !inventory.complete {
        return Err("herdr worktrees cannot be read".into());
    }
    if let Some(path) = inventory
        .items
        .into_iter()
        .find(|tree| tree.details["branch"] == branch)
        .and_then(|tree| tree.local_path)
    {
        return Ok(path);
    }
    host.create_workspace(&crate::host::WorkspaceRequest {
        name: &name,
        branch: &branch,
        base: "HEAD",
        setup: "skip",
        parent: crate::host::WorkspaceParent::Core {
            repo: dir,
            selector: "",
        },
    })
    .into_result()?
    .local_path
    .ok_or("herdr did not confirm the health worktree".into())
}

pub(crate) fn check_command(
    session: &str,
    command: &str,
    dir: &Path,
) -> Result<std::process::Output> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.env("HERDR_ENV", "1")
        .env("HERDR_SESSION", session)
        .env_remove("HERDR_SOCKET_PATH")
        .arg(command)
        .arg(dir);
    if command == "health" {
        cmd.arg("--due");
    }
    capture(&mut cmd, Duration::from_secs(45))
}

pub(in crate::host) fn run(
    host: &dyn Host,
    dir: &Path,
    record: &Value,
    health_path: &Value,
    kind: ScheduleKind,
    settings: &Value,
) -> Result<String> {
    let (verb, _) = names(kind);
    let session = record["herdr_session"]
        .as_str()
        .ok_or("schedule has no herdr session")?;
    if host.ensure_running(record).into_result().is_err() {
        return Ok(format!(
            "skip: herdr session {session} is not running and could not be started"
        ));
    }
    let result = check_command(
        session,
        if verb == "autostart" {
            "wake"
        } else {
            "health"
        },
        dir,
    )?;
    if !result.status.success() {
        if result.status.code() == Some(1) {
            return Ok(String::from_utf8_lossy(&result.stdout).trim().into());
        }
        return Err(format!(
            "{verb} precheck: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        )
        .into());
    }
    let path = match kind {
        ScheduleKind::Autostart => dir.to_path_buf(),
        ScheduleKind::Health => {
            Path::new(health_path.as_str().ok_or("health worktree is missing")?).to_path_buf()
        }
    };
    let name = host.agent_name(
        if verb == "health" {
            "health"
        } else {
            "coordinator"
        },
        &dir.to_string_lossy(),
    );
    let mut request = herdr::workspace_binding(&path, &name, session)?;
    let prompt = match kind {
        ScheduleKind::Autostart => {
            manage::autostart_prompt(&dir.to_string_lossy(), text(&settings["human"]))
        }
        ScheduleKind::Health => {
            manage::health_prompt(&dir.to_string_lossy(), &path.to_string_lossy())
        }
    };
    super::workers::configure_start(&mut request, &record["agent"], &path, verb, &prompt)?;
    host.start_agent(&request).into_result()?;
    Ok(format!("start: {verb} in herdr session {session}"))
}
