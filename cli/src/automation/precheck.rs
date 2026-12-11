//! Local guards for starting coordinator and health automations.
use super::machine::*;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

pub enum Decision {
    Start(String),
    Skip(String),
}
impl Decision {
    pub fn result(self) -> (u8, String) {
        match self {
            Self::Start(reason) => (0, format!("start: {reason}")),
            Self::Skip(reason) => (1, format!("skip: {reason}")),
        }
    }
}
fn unloaded(km: &Value) -> bool {
    text(&km["project"]["id"]).is_empty()
        || km["nodes"].as_object().is_none_or(|nodes| nodes.is_empty())
}
fn live() -> Result<Vec<Value>> {
    Ok(agents(false)?
        .into_iter()
        .filter(|a| a["state"] != "done")
        .collect())
}
fn unavailable(e: Box<dyn std::error::Error>) -> Decision {
    Decision::Skip(format!(
        "Orca cannot be read ({})",
        e.to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(120)
            .collect::<String>()
    ))
}

/// A coordinator that ran `wg next` this recently is polling, not stalled.
const POLLING: f64 = 600.;
/// How long a nudged coordinator has to run `wg next` before wake starts a fresh one.
const NUDGE_WAIT: f64 = 600.;
/// How long a started coordinator has to run its first `wg next`.
const STARTING: f64 = 900.;

fn seconds(value: &Value) -> Option<f64> {
    epoch(value).map(|t| t as f64)
}

/// Record the Orca session that runs `wg next` in the plan worktree as the effort's coordinator.
/// Reviewers and other workers in that worktree never run `wg next`, and the status check runs
/// it from its own worktree.
pub fn record_coordinator(dir: &Path, now: DateTime<Utc>) -> Result<()> {
    let Some(session) = std::env::var("ORCA_AGENT_SESSION_ID")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        return Ok(());
    };
    let here = dir.canonicalize()?;
    if !std::env::current_dir()?.canonicalize()?.starts_with(&here) {
        return Ok(());
    }
    // A wait loop refreshes often; one write a minute keeps `coordinator_seen` fresh enough.
    let row = &crate::state::load_keymap(dir)?["run"]["effort"];
    if row["coordinator_session"] == session.as_str()
        && seconds(&row["coordinator_seen"]).is_some_and(|t| now.timestamp() as f64 - t < 60.)
    {
        return Ok(());
    }
    save_fields(
        dir,
        &[
            ("coordinator_session", json!(session)),
            (
                "coordinator_seen",
                json!(now.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
            ),
        ],
    )
}

/// The recorded coordinator of a plan, if Orca lists its session.
fn coordinator<'a>(km: &Value, alive: &'a [Value]) -> Option<&'a Value> {
    let session = km["run"]["effort"]["coordinator_session"].as_str()?;
    alive.iter().find(|a| a["orcaSessionId"] == session)
}

/// An effort with no recorded coordinator keeps the old rule until its first `wg next`:
/// any agent that runs in the plan worktree counts as its coordinator.
fn runs_coordinator(path: &Path, km: &Value, alive: &[Value]) -> bool {
    if km["run"]["effort"]["coordinator_session"].is_string() {
        coordinator(km, alive).is_some_and(|a| a["state"] != "done")
    } else {
        alive
            .iter()
            .any(|a| a["state"] != "done" && Path::new(text(&a["path"])) == path)
    }
}

/// Whether the recorded coordinator of the effort works now (a stall alarm waits for it).
pub(super) fn coordinator_working(km: &Value) -> Result<bool> {
    let alive = agents(false)?;
    Ok(coordinator(km, &alive).is_some_and(|a| a["state"] == "working"))
}

pub fn wake(
    dir: &Path,
    km: &Value,
    now: f64,
    remote: impl FnOnce() -> Result<Decision>,
    nudge: impl FnOnce(&str) -> Result<()>,
) -> Result<Decision> {
    if unloaded(km) {
        return Ok(Decision::Skip("the plan is not loaded".into()));
    }
    let here = dir.canonicalize()?;
    let alive = match agents(false) {
        Ok(alive) => alive,
        Err(e) => return Ok(unavailable(e)),
    };
    let row = &km["run"]["effort"];
    if !row["coordinator_session"].is_string()
        && alive
            .iter()
            .any(|a| a["state"] != "done" && Path::new(text(&a["path"])) == here)
    {
        return Ok(Decision::Skip(
            "an agent runs in this worktree, and no coordinator session is recorded yet".into(),
        ));
    }
    let here_text = here.display().to_string();
    let path = home()?.join(".local/state/work-graph/wake.json");
    let mut state = read_state(&path)?;
    let nudge_key = format!("{here_text}#nudge");
    let seen = seconds(&row["coordinator_seen"]);
    let current = coordinator(km, &alive);
    let mut nudged_at = None;
    // A coordinator that works, waits at a prompt, polls, or got a nudge just now needs no read.
    if let Some(agent) = current {
        let id = text(&agent["orcaSessionId"]);
        match text(&agent["state"]) {
            "working" => {
                return Ok(Decision::Skip(format!("the coordinator {id} is working")));
            }
            "waiting" | "blocked" => {
                return Ok(Decision::Skip(format!(
                    "the coordinator {id} waits at a prompt"
                )));
            }
            _ => (),
        }
        if let Some(age) = seen.map(|t| now - t).filter(|age| *age < POLLING) {
            return Ok(Decision::Skip(format!(
                "the coordinator {id} ran wg next {} ago",
                duration(age as i64)
            )));
        }
        let nudged = &state[&nudge_key];
        nudged_at = nudged["at"]
            .as_f64()
            .filter(|_| nudged["session"] == id)
            .filter(|at| seen.is_none_or(|s| s <= *at));
        if let Some(at) = nudged_at.filter(|at| now - at < NUDGE_WAIT) {
            return Ok(Decision::Skip(format!(
                "the coordinator {id} was nudged {} ago",
                duration((now - at) as i64)
            )));
        }
    }
    // The read also sends the notices of the human's moves and the stall alarm.
    let reason = match remote()? {
        Decision::Skip(reason) => {
            if state.get(&nudge_key).is_some() {
                state.as_object_mut().map(|s| s.remove(&nudge_key));
                save_state(&path, &state)?;
            }
            return Ok(Decision::Skip(reason));
        }
        Decision::Start(reason) => reason,
    };
    let reason = match (current, nudged_at) {
        (None, _) => reason,
        (Some(agent), Some(at)) => format!(
            "the coordinator {} stayed idle {} after a nudge: {reason}",
            text(&agent["orcaSessionId"]),
            duration((now - at) as i64)
        ),
        (Some(agent), None) => {
            let id = text(&agent["orcaSessionId"]);
            match nudge(id) {
                Ok(()) => {
                    state[&nudge_key] = json!({"session": id, "at": now});
                    save_state(&path, &state)?;
                    return Ok(Decision::Skip(format!(
                        "nudged the idle coordinator {id}: {reason}"
                    )));
                }
                Err(e) => format!(
                    "the nudge to the idle coordinator {id} failed ({}): {reason}",
                    e.to_string().chars().take(120).collect::<String>()
                ),
            }
        }
    };
    start(&here_text, km, &alive, now, &path, &mut state, reason)
}

fn start(
    here: &str,
    km: &Value,
    alive: &[Value],
    now: f64,
    path: &Path,
    state: &mut Value,
    reason: String,
) -> Result<Decision> {
    let coordinators = alive
        .iter()
        .filter(|a| a["state"] != "done")
        .map(|a| Path::new(text(&a["path"])))
        .filter(|p| p.as_os_str() != here)
        .filter(|p| {
            let files = crate::state::files(p);
            files.join("plan.json").is_file()
                && crate::state::load_keymap(p).is_ok_and(|km| runs_coordinator(p, &km, alive))
        })
        .collect::<HashSet<_>>();
    if coordinators.len() >= 2 {
        return Ok(Decision::Skip(format!(
            "{} coordinator agents run on this machine (limit 2)",
            coordinators.len()
        )));
    }
    let mut starts: Vec<f64> =
        serde_json::from_value(state.get(here).cloned().unwrap_or(json!([])))?;
    starts.retain(|time| now - time < 3600.);
    if let Some(last) = starts.last().filter(|t| now - **t < STARTING)
        && seconds(&km["run"]["effort"]["coordinator_seen"]).is_none_or(|seen| seen < *last)
    {
        return Ok(Decision::Skip(format!(
            "a coordinator started {} ago and has not run wg next yet",
            duration((now - last) as i64)
        )));
    }
    if starts.len() >= 3 {
        return Ok(Decision::Skip(format!(
            "{} starts in the last hour (limit 3); start one by hand",
            starts.len()
        )));
    }
    starts.push(now);
    state[here] = json!(starts);
    state[format!("{here}#last")] = json!({"at": now, "reason": reason});
    save_state(path, state)?;
    Ok(Decision::Start(reason))
}

pub(crate) fn duration(seconds: i64) -> String {
    let minutes = seconds.div_euclid(60);
    if minutes >= 1440 {
        format!("{}d{:02}h", minutes / 1440, minutes % 1440 / 60)
    } else if minutes >= 60 {
        format!("{}h{:02}m", minutes / 60, minutes % 60)
    } else {
        format!("{minutes}m")
    }
}
pub trait HealthReads {
    fn paused(&mut self) -> Result<bool>;
    fn complete(&mut self) -> Result<bool>;
    fn changed_since(&mut self, since: i64) -> Result<bool>;
}
pub fn due(
    dir: &Path,
    km: &Value,
    interval_hours: f64,
    now: DateTime<Utc>,
    service: &mut impl HealthReads,
) -> Result<Decision> {
    if unloaded(km) {
        return Ok(Decision::Skip("the plan is not loaded".into()));
    }
    let row = &km["run"]["effort"];
    if let Some(path) = row["health_worktree"].as_str() {
        let path = std::fs::canonicalize(path).or_else(|_| std::path::absolute(path))?;
        match live() {
            Ok(alive) if alive.iter().any(|a| Path::new(text(&a["path"])) == path) => {
                return Ok(Decision::Skip("a status check agent runs".into()));
            }
            Err(e) => return Ok(unavailable(e)),
            _ => (),
        }
    }
    let last = ["health_started", "health_at"]
        .iter()
        .filter_map(|k| DateTime::parse_from_rfc3339(text(&row[k])).ok())
        .map(|t| t.timestamp())
        .max();
    let elapsed = last.map(|t| now.timestamp() - t);
    let interval = (interval_hours * 3600.) as i64;
    if let Some(age) = elapsed.filter(|age| *age < interval) {
        return Ok(Decision::Skip(format!(
            "the last check was {} ago (interval {})",
            duration(age),
            duration(interval)
        )));
    }
    if service.paused()? {
        return Ok(Decision::Skip("the effort is paused".into()));
    }
    if service.complete()? {
        return Ok(Decision::Skip("the effort is complete".into()));
    }
    let reason = match last {
        None => "no check yet".into(),
        Some(_)
            if text(&row["health_at"]).is_empty()
                || text(&row["health_started"]) > text(&row["health_at"]) =>
        {
            "the last start gave no report".into()
        }
        Some(t) if now.timestamp() - t >= 86400 => {
            format!("no check for {}", duration(now.timestamp() - t))
        }
        Some(t) if service.changed_since(t)? => "the effort changed since the last check".into(),
        _ => return Ok(Decision::Skip("no change since the last check".into())),
    };
    save_fields(
        dir,
        &[(
            "health_started",
            json!(now.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
        )],
    )?;
    Ok(Decision::Start(reason))
}
