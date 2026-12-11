//! Local guards for starting coordinator and health automations.
use super::machine::*;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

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
pub(crate) fn live() -> Result<Vec<Value>> {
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

pub fn wake(
    dir: &Path,
    km: &Value,
    now: f64,
    remote: impl FnOnce() -> Result<Decision>,
) -> Result<Decision> {
    if unloaded(km) {
        return Ok(Decision::Skip("the plan is not loaded".into()));
    }
    if crate::host::hosted_wake_enabled() {
        return hosted_wake(dir, now, remote);
    }
    let here = dir.canonicalize()?.display().to_string();
    let alive = match crate::host::for_caller().live_coordinators().into_result() {
        Ok(alive) => alive.items,
        Err(e) => return Ok(unavailable(e)),
    };
    if alive
        .iter()
        .any(|path| path.as_os_str() == std::ffi::OsStr::new(&here))
    {
        return Ok(Decision::Skip(
            "a coordinator agent runs in this worktree".into(),
        ));
    }
    let coordinators = alive
        .iter()
        .map(|path| path.as_path())
        .filter(|p| {
            let files = crate::state::files(p);
            files.join("plan.json").is_file() && files.join("keymap.json").is_file()
        })
        .collect::<HashSet<_>>();
    if coordinators.len() >= 2 {
        return Ok(Decision::Skip(format!(
            "{} coordinator agents run on this machine (limit 2)",
            coordinators.len()
        )));
    }
    let path = home()?.join(".local/state/work-graph/wake.json");
    let mut state = read_state(&path)?;
    let mut starts: Vec<f64> =
        serde_json::from_value(state.get(&here).cloned().unwrap_or(json!([])))?;
    starts.retain(|time| now - time < 3600.);
    if starts.len() >= 3 {
        return Ok(Decision::Skip(format!(
            "{} starts in the last hour (limit 3); start one by hand",
            starts.len()
        )));
    }
    let decision = remote()?;
    if matches!(decision, Decision::Start(_)) {
        starts.push(now);
        state[here] = json!(starts);
        save_state(&path, &state)?;
    }
    Ok(decision)
}

#[derive(serde::Deserialize, serde::Serialize)]
struct Reservation {
    host: String,
    at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_unreadable: Option<String>,
}

impl Reservation {
    fn pending(&self) -> String {
        format!("start pending since {}", self.at)
    }

    fn expired(&self, now: DateTime<Utc>) -> bool {
        let since = self.last_unreadable.as_deref().unwrap_or(&self.at);
        DateTime::parse_from_rfc3339(since)
            .is_ok_and(|since| now - since.with_timezone(&Utc) >= RESERVATION_WINDOW)
    }
}

const RESERVATION_WINDOW: chrono::Duration = chrono::Duration::minutes(20);

fn timestamp(seconds: f64) -> Option<DateTime<Utc>> {
    seconds
        .is_finite()
        .then(|| DateTime::from_timestamp_millis((seconds * 1000.).round() as i64))
        .flatten()
}

fn plan_path(path: PathBuf) -> Option<PathBuf> {
    let path = path.canonicalize().ok()?;
    let files = crate::state::files(&path);
    (files.join("plan.json").is_file() && files.join("keymap.json").is_file()).then_some(path)
}

fn saved_reservations(path: &Path) -> Result<Option<BTreeMap<PathBuf, Reservation>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn read_reservations(
    path: &Path,
    starts: &Value,
    now: DateTime<Utc>,
) -> Result<BTreeMap<PathBuf, Reservation>> {
    if let Some(reservations) = saved_reservations(path)? {
        return Ok(reservations);
    }
    let starts: BTreeMap<PathBuf, Vec<f64>> = serde_json::from_value(starts.clone())?;
    Ok(starts
        .into_iter()
        .filter_map(|(plan, starts)| {
            let at = timestamp(starts.into_iter().max_by(f64::total_cmp)?)?;
            (now - at < RESERVATION_WINDOW).then(|| {
                (
                    plan,
                    Reservation {
                        host: "orca".into(),
                        at: at.to_rfc3339(),
                        last_unreadable: None,
                    },
                )
            })
        })
        .collect())
}

fn hosted_wake(
    dir: &Path,
    seconds: f64,
    remote: impl FnOnce() -> Result<Decision>,
) -> Result<Decision> {
    let here = dir.canonicalize()?;
    let now = timestamp(seconds).ok_or("invalid wake time")?;
    let wake = home()?.join(".local/state/work-graph/wake.json");
    let lock = state_lock(&wake)?;
    lock.lock()?;
    let mut state = read_state(&wake)?;
    let path = wake.with_file_name("wake-reservations.json");
    let mut reservations = read_reservations(&path, &state, now)?;
    let mut repaired = false;
    let mut invalid = Vec::new();
    // A crash can leave a reservation without the second write to wake.json.
    for (dir, reservation) in &reservations {
        let Ok(at) = DateTime::parse_from_rfc3339(&reservation.at) else {
            eprintln!(
                "wg: warning: ignoring wake reservation for {} with an invalid start time",
                dir.display()
            );
            invalid.push(dir.clone());
            continue;
        };
        let at = at.with_timezone(&Utc);
        if now - at >= chrono::Duration::hours(1) {
            continue;
        }
        let dir = dir.to_str().ok_or("invalid reserved plan directory")?;
        let starts = state
            .as_object_mut()
            .ok_or("invalid wake state")?
            .entry(dir)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or("invalid wake start times")?;
        if !starts
            .iter()
            .any(|time| time.as_f64().and_then(timestamp) == Some(at))
        {
            starts.push(json!(at.timestamp_millis() as f64 / 1000.));
            repaired = true;
        }
    }
    for dir in invalid {
        reservations.remove(&dir);
    }
    if repaired {
        save_state(&wake, &state)?;
    }
    let alive: HashSet<_> = match crate::host::coordinator_paths(now) {
        Ok(paths) => paths.into_iter().filter_map(plan_path).collect(),
        Err(host) => {
            for reservation in reservations.values_mut() {
                reservation.last_unreadable = Some(now.to_rfc3339());
            }
            save_state(&path, &json!(reservations))?;
            let pending = reservations
                .get(&here)
                .or_else(|| reservations.values().min_by_key(|entry| &entry.at));
            return Ok(Decision::Skip(match pending {
                Some(entry) => format!("{}: {host} cannot be read", entry.pending()),
                None => format!("{host} cannot be read"),
            }));
        }
    };
    reservations.retain(|dir, entry| !alive.contains(dir) && !entry.expired(now));
    save_state(&path, &json!(reservations))?;
    if alive.contains(&here) {
        return Ok(Decision::Skip(
            "a coordinator agent runs in this worktree".into(),
        ));
    }
    if let Some(reservation) = reservations.get(&here) {
        return Ok(Decision::Skip(reservation.pending()));
    }
    if alive.len() + reservations.len() >= 2 {
        return Ok(Decision::Skip(
            "coordinators and pending starts fill the machine limit (2)".into(),
        ));
    }
    let mut starts: Vec<f64> = serde_json::from_value(
        state
            .get(here.to_str().ok_or("invalid plan directory")?)
            .cloned()
            .unwrap_or(json!([])),
    )?;
    starts.retain(|time| seconds - time < 3600.);
    if starts.len() >= 3 {
        return Ok(Decision::Skip(format!(
            "{} starts in the last hour (limit 3); start one by hand",
            starts.len()
        )));
    }
    let decision = remote()?;
    if matches!(decision, Decision::Start(_)) {
        reservations.insert(
            here.clone(),
            Reservation {
                host: crate::host::for_caller().name().into(),
                at: now.to_rfc3339(),
                last_unreadable: None,
            },
        );
        save_state(&path, &json!(reservations))?;
        starts.push(seconds);
        state[here.to_str().ok_or("invalid plan directory")?] = json!(starts);
        save_state(&wake, &state)?;
    }
    Ok(decision)
}

pub(super) fn clear_wake(dir: &Path) -> Result<()> {
    let wake = home()?.join(".local/state/work-graph/wake.json");
    let path = wake.with_file_name("wake-reservations.json");
    if !path.try_exists()? {
        return Ok(());
    }
    let here = dir.canonicalize()?;
    let lock = state_lock(&wake)?;
    lock.lock()?;
    if let Some(mut reservations) = saved_reservations(&path)?
        && reservations.remove(&here).is_some()
    {
        save_state(&path, &json!(reservations))?;
    }
    Ok(())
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
        match crate::host::for_caller().live_coordinators().into_result() {
            Ok(alive) if alive.items.iter().any(|agent_path| agent_path == &path) => {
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
