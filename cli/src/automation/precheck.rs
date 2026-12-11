//! Local guards for starting coordinator and health automations.
use super::machine::*;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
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
/// The status check runs `wg next` from its own worktree with `--no-publish`. A session takes
/// over the record only when Orca no longer lists the recorded one, so a reviewer that runs
/// `wg next` in the core worktree cannot take it from the coordinator.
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
    let km = crate::state::load_keymap(dir)?;
    let row = &km["run"]["effort"];
    if row["coordinator_session"] == session.as_str() {
        // A wait loop refreshes often; one write a minute keeps `coordinator_seen` fresh enough.
        if seconds(&row["coordinator_seen"]).is_some_and(|t| now.timestamp() as f64 - t < 60.) {
            return Ok(());
        }
    } else if (row["coordinator_session"].is_string()
        && coordinator(&km, &agents(false)?).is_some())
        || row["coordinator_released"] == session.as_str()
        || effort_worker(&km, &session)
    {
        // The recorded coordinator is still open in Orca (`wg wake` releases the record when it
        // replaces it), `wg wake` replaced this session, or it is a worker or a reviewer.
        return Ok(());
    }
    // The checks above read Orca without the lock: write only if the record is still the one
    // they read.
    let lock = crate::state::PlanLock::acquire(dir, None)?;
    let mut fresh = crate::state::load_keymap(dir)?;
    let effort = &mut fresh["run"]["effort"];
    if [
        "coordinator_session",
        "coordinator_seen",
        "coordinator_released",
    ]
    .iter()
    .any(|f| effort[*f] != row[*f])
    {
        return Ok(());
    }
    if !effort.is_object() {
        *effort = json!({});
    }
    let fields = effort.as_object_mut().ok_or("invalid effort row")?;
    fields.remove("coordinator_released");
    fields.insert("coordinator_session".into(), json!(session));
    fields.insert(
        "coordinator_seen".into(),
        json!(now.format("%Y-%m-%dT%H:%M:%SZ").to_string()),
    );
    Ok(lock.save_keymap(&fresh)?)
}

/// Whether `session` runs a dispatch of the effort's run rows (a worker, a reviewer, or a thorough
/// reviewer), by the dispatch's agent in Orca. When Orca cannot say, it counts as a worker.
fn effort_worker(km: &Value, session: &str) -> bool {
    let mut dispatches = km["run"]["nodes"]
        .as_object()
        .into_iter()
        .flat_map(|rows| rows.values())
        .flat_map(|r| {
            ["dispatch", "review_dispatch", "merge_review_dispatch"]
                .into_iter()
                .filter_map(|f| r[f].as_str())
        })
        .collect::<Vec<_>>();
    dispatches.sort_unstable();
    dispatches.dedup();
    dispatches.into_iter().any(|id| {
        orca(&["orchestration", "worker-show", "--dispatch", id, "--full"]).map_or_else(
            |e| !e.to_string().contains("dispatch_not_found"),
            |w| {
                let d = &w["dispatch"];
                d["processIncarnation"] == format!("structured:{session}").as_str()
                    || text(&d["assigneePaneKey"])
                        .starts_with(&format!("structured-agent-session-{session}:"))
            },
        )
    })
}

/// The recorded coordinator of a plan, if Orca lists its session.
fn coordinator<'a>(km: &Value, alive: &'a [Value]) -> Option<&'a Value> {
    let session = km["run"]["effort"]["coordinator_session"].as_str()?;
    alive.iter().find(|a| a["orcaSessionId"] == session)
}

/// Wake an idle coordinator: Orca delivers the message as its next turn. A chat agent takes its
/// session id; a terminal agent takes the handle of its pane.
pub fn nudge(agent: &Value) -> Result<()> {
    let to = if agent["kind"] == "terminal" {
        let reply = orca(&["terminal", "list", "--environment", "local"])?;
        reply["terminals"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| {
                t["worktreeId"] == agent["worktreeId"]
                    && format!("{}:{}", text(&t["tabId"]), text(&t["leafId"]))
                        == text(&agent["paneKey"])
            })
            .and_then(|t| t["handle"].as_str())
            .ok_or("the terminal of the coordinator is not found")?
            .to_owned()
    } else {
        format!("orca_session_id:{}", text(&agent["orcaSessionId"]))
    };
    orca(&[
        "orchestration",
        "send",
        "--to",
        &to,
        "--type",
        "handoff",
        "--subject",
        "wg wake: run wg next",
        "--body",
        "wg next has do lines and you are idle. Run wg next for your plan directory now and act on its lines, as references/coordinator.md \"Loop\" says.",
    ])?;
    Ok(())
}

/// Change wake.json under its lock, so wakes of other efforts keep their entries.
fn update(path: &Path, change: impl FnOnce(&mut Value)) -> Result<()> {
    let lock = state_lock(path)?;
    lock.lock()?;
    let mut state = read_state(path)?;
    change(&mut state);
    save_state(path, &state)
}

pub fn wake(
    dir: &Path,
    km: &Value,
    now: f64,
    remote: impl FnOnce() -> Result<Decision>,
    nudge: impl FnOnce(&Value) -> Result<()>,
) -> Result<Decision> {
    if unloaded(km) {
        return Ok(Decision::Skip("the plan is not loaded".into()));
    }
    let here = dir.canonicalize()?;
    let here_text = here.display().to_string();
    let path = home()?.join(".local/state/work-graph/wake.json");
    let alive = match agents(false) {
        Ok(alive) => alive,
        Err(e) => return Ok(unavailable(e)),
    };
    // One wake at a time for each effort: a second one would decide on the same old state.
    let hash = format!("{:x}", Sha256::digest(here_text.as_bytes()));
    let guard = state_lock(&path.with_file_name(format!("wake-{}.json", &hash[..12])))?;
    match guard.try_lock() {
        Ok(()) => (),
        Err(std::fs::TryLockError::WouldBlock) => {
            return Ok(Decision::Skip("another wake runs for this effort".into()));
        }
        Err(e) => return Err(e.into()),
    }
    let state = read_state(&path)?;
    let nudge_key = format!("{here_text}#nudge");
    let row = &km["run"]["effort"];
    let seen = seconds(&row["coordinator_seen"]);
    let current = coordinator(km, &alive);
    let mut nudged_at = None;
    // A coordinator that works, waits at a prompt, polls, or got a nudge just now needs no read.
    if let Some(agent) = current {
        let id = text(&agent["orcaSessionId"]);
        match text(&agent["state"]) {
            "working" => {
                // A coordinator can work for hours on the same lines: the read sends the alarm.
                if stall_due(dir, row)? {
                    remote()?;
                }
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
                update(&path, |s| {
                    s.as_object_mut().map(|s| s.remove(&nudge_key));
                })?;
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
            match nudge(agent) {
                Ok(()) => {
                    update(&path, |s| {
                        s[&nudge_key] = json!({"session": id, "at": now});
                    })?;
                    return Ok(Decision::Skip(format!(
                        "nudged the idle coordinator {id}: {reason}"
                    )));
                }
                // Orca can take a message after the client stopped waiting: count it as sent.
                Err(e) if e.to_string().contains("timed out") => {
                    update(&path, |s| {
                        s[&nudge_key] = json!({"session": id, "at": now});
                    })?;
                    return Ok(Decision::Skip(format!(
                        "the nudge to the idle coordinator {id} got no answer; it counts as sent"
                    )));
                }
                Err(e) => format!(
                    "the nudge to the idle coordinator {id} failed ({}): {reason}",
                    e.to_string().chars().take(120).collect::<String>()
                ),
            }
        }
    };
    // The read takes time: a coordinator that ran wg next or began to work meanwhile is not
    // started again. The plan lock holds the record still from this check to the start.
    let alive = match agents(false) {
        Ok(alive) => alive,
        Err(e) => return Ok(unavailable(e)),
    };
    let lock = crate::state::PlanLock::acquire(dir, None)?;
    let mut fresh = crate::state::load_keymap(dir)?;
    if fresh["run"]["effort"]["coordinator_session"] != row["coordinator_session"]
        || seconds(&fresh["run"]["effort"]["coordinator_seen"]) != seen
    {
        return Ok(Decision::Skip(
            "a coordinator ran wg next during this check".into(),
        ));
    }
    if let Some(agent) = coordinator(&fresh, &alive).filter(|a| a["state"] != "done") {
        return Ok(Decision::Skip(format!(
            "the coordinator {} is {} now",
            text(&agent["orcaSessionId"]),
            text(&agent["state"])
        )));
    }
    let decision = start(&here_text, km, &alive, now, &path, &state, reason)?;
    if let (Some(agent), Decision::Start(_)) = (current, &decision)
        && let Some(effort) = fresh["run"]["effort"].as_object_mut()
    {
        // The fresh coordinator records itself at its first wg next; the replaced session may
        // not take the record back.
        effort.remove("coordinator_session");
        effort.remove("coordinator_seen");
        effort.insert(
            "coordinator_released".into(),
            agent["orcaSessionId"].clone(),
        );
        lock.save_keymap(&fresh)?;
    }
    Ok(decision)
}

/// Whether the journal has no change for the stall time and that stall got no alarm yet.
fn stall_due(dir: &Path, row: &Value) -> Result<bool> {
    let Some(last) = super::findings::last_change(dir)? else {
        return Ok(false);
    };
    let stamp = DateTime::from_timestamp(last, 0)
        .ok_or("invalid journal time")?
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    Ok(Utc::now().timestamp() - last >= super::notices::STALL_AFTER
        && row["stall_alarm"] != stamp.as_str())
}

fn start(
    here: &str,
    km: &Value,
    alive: &[Value],
    now: f64,
    path: &Path,
    state: &Value,
    reason: String,
) -> Result<Decision> {
    let coordinators = alive
        .iter()
        .filter(|a| a["state"] != "done")
        .map(|a| Path::new(text(&a["path"])))
        .filter(|p| p.as_os_str() != here)
        .collect::<HashSet<_>>()
        .into_iter()
        .filter(|p| {
            crate::state::files(p).join("plan.json").is_file()
                && crate::state::load_keymap(p)
                    .is_ok_and(|km| coordinator(&km, alive).is_some_and(|a| a["state"] != "done"))
        })
        .count();
    if coordinators >= 2 {
        return Ok(Decision::Skip(format!(
            "{coordinators} coordinator agents run on this machine (limit 2)"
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
    update(path, |s| {
        s[here] = json!(starts);
        s[format!("{here}#last")] = json!({"at": now, "reason": reason});
    })?;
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
