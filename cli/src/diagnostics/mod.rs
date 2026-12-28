//! Read-only observations shared by the status check and the doctor command.
use crate::{
    automation::machine::{self, Result, text},
    state,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

mod agent_setup;
mod hosted;
pub(crate) mod services;

pub(crate) use agent_setup::agent_setup;

pub type Lines = Vec<(String, String)>;

/// The mapped-issue reader supplies normalized status and issue labels, selected for this effort's workspace.
pub struct MappedIssue {
    pub status: String,
    pub labels: Vec<String>,
}

fn line(level: &str, message: impl Into<String>) -> (String, String) {
    (level.into(), message.into())
}

fn settled(status: &str) -> bool {
    matches!(status, "Merged" | "Done" | "Canceled")
}

fn worktrees(km: &Value, statuses: &BTreeMap<String, String>) -> Lines {
    let mut lines = vec![];
    if let Some(rows) = km["run"]["nodes"].as_object() {
        for (key, row) in rows.iter().collect::<BTreeMap<_, _>>() {
            let Some(path) = row["path"].as_str().filter(|p| !p.is_empty()) else {
                continue;
            };
            if !statuses.get(key).is_some_and(|s| settled(s)) && !Path::new(path).exists() {
                lines.push(line(
                    "FAIL",
                    format!("worktree {key}: {path} does not exist"),
                ));
            }
        }
    }
    if lines.is_empty() {
        lines.push(line("ok", "worktrees: each path in the run rows exists"));
    }
    lines
}

fn keymap(
    dir: &Path,
    km: &Value,
    issues: &BTreeMap<String, MappedIssue>,
    now: i64,
    statuses: &mut BTreeMap<String, String>,
) -> Result<Lines> {
    let mut lines = vec![];
    let nodes = km["nodes"].as_object().ok_or("nodes must be an object")?;
    let entries = state::journal_entries(dir)?.0;
    for (key, entry) in nodes.iter().collect::<BTreeMap<_, _>>() {
        let name = format!(
            "keymap {key} {}",
            entry["identifier"].as_str().unwrap_or("-")
        );
        let Some(issue) = issues.get(entry["id"].as_str().ok_or("missing mapped issue id")?) else {
            lines.push(line(
                "FAIL",
                format!("{name}: the issue is gone from Linear; recovery.md \"Run state\""),
            ));
            continue;
        };
        statuses.insert(key.clone(), issue.status.clone());
        let job = text(&km["run"]["nodes"][key]["state"]);
        let live = matches!(job, "creating" | "starting" | "running");
        if !live && let Some(claim) = issue.labels.iter().find(|l| l.starts_with("agent:")) {
            lines.push(line(
                "FAIL",
                format!("{name}: {claim} with no live job in the run row"),
            ));
        }
        if matches!(job, "creating" | "starting") {
            let at = entries
                .iter()
                .rev()
                .find(|e| e["key"] == *key && e["changes"]["state"][1] == job)
                .and_then(|e| DateTime::parse_from_rfc3339(text(&e["time"])).ok())
                .map(|t| t.timestamp());
            let at = match at {
                Some(t) => t,
                None => DateTime::<Utc>::from(
                    crate::state::files(dir)
                        .join("keymap.json")
                        .metadata()?
                        .modified()?,
                )
                .timestamp(),
            };
            if now - at > 1800 {
                let age = crate::automation::precheck::duration(now - at);
                lines.push(line(
                    "FAIL",
                    format!("{name}: state={job} for {age}; recovery.md \"Resume\""),
                ));
            }
        }
        if live
            && (settled(&issue.status)
                || matches!(
                    issue.status.as_str(),
                    "Todo" | "Ready" | "Backlog" | "Triage"
                ))
        {
            lines.push(line(
                "FAIL",
                format!(
                    "{name}: state={job} in the run row, but the issue is {}",
                    issue.status
                ),
            ));
        }
    }
    if lines.is_empty() {
        lines.push(line(
            "ok",
            format!("keymap: {} node(s) agree with Linear", nodes.len()),
        ));
    }
    Ok(lines)
}

fn failure(name: &str, error: impl std::fmt::Display) -> (String, String) {
    let message = error
        .to_string()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    let message = if message.chars().count() > 300 {
        format!("{}…", message.chars().take(299).collect::<String>())
    } else {
        message
    };
    line("FAIL", format!("{name}: {message}"))
}

pub fn effort(
    dir: &Path,
    now: i64,
    fetch: impl FnOnce(&Value) -> Result<BTreeMap<String, MappedIssue>>,
) -> Lines {
    let km = match state::load_keymap(dir) {
        Ok(km) => km,
        Err(e) => return vec![failure("keymap", &e), failure("worktrees", e)],
    };
    let mut statuses = BTreeMap::new();
    let mut lines = if km["nodes"].as_object().is_some_and(|n| n.is_empty()) {
        vec![line("warn", "keymap: no nodes; run wg load --apply")]
    } else {
        fetch(&km)
            .and_then(|issues| keymap(dir, &km, &issues, now, &mut statuses))
            .unwrap_or_else(|e| vec![failure("keymap", e)])
    };
    lines.extend(worktrees(&km, &statuses));
    lines
}

fn trigger(automation: &Value, hourly: bool) -> Option<bool> {
    let cron = if hourly { "0 * * * *" } else { "*/5 * * * *" };
    if let Some(trigger) = automation.get("trigger").filter(|v| !v.is_null()) {
        return Some(trigger == cron);
    }
    let rule = automation["rrule"].as_str()?.trim();
    if matches!(rule, "0 * * * *" | "*/5 * * * *") {
        return Some(rule == cron);
    }
    let rule = rule.to_ascii_uppercase();
    if !rule.contains("FREQ=") {
        return None;
    }
    let mut parts = rule
        .split(';')
        .filter_map(|p| p.split_once('='))
        .collect::<BTreeMap<_, _>>();
    if parts.get("BYSECOND") == Some(&"0") {
        parts.remove("BYSECOND");
    }
    if parts.get("INTERVAL") == Some(&"1") {
        parts.remove("INTERVAL");
    }
    Some(if hourly {
        parts == BTreeMap::from([("FREQ", "HOURLY")])
            || parts == BTreeMap::from([("FREQ", "HOURLY"), ("BYMINUTE", "0")])
    } else {
        parts == BTreeMap::from([("FREQ", "MINUTELY"), ("INTERVAL", "5")])
            || parts
                == BTreeMap::from([
                    ("FREQ", "HOURLY"),
                    ("BYMINUTE", "0,5,10,15,20,25,30,35,40,45,50,55"),
                ])
    })
}

fn schedules(dirs: &BTreeSet<PathBuf>, hourly: bool) -> Result<Lines> {
    let (name, field, period) = if hourly {
        ("health", "health_automation", "each hour")
    } else {
        ("autostart", "autostart", "each 5 minutes")
    };
    if dirs.is_empty() {
        return Ok(vec![line(
            "warn",
            format!("{name}: no effort under tick_roots is loaded"),
        )]);
    }
    let mut lines = vec![];
    for dir in dirs {
        let km = state::load_keymap(dir)?;
        let row = &km["run"]["effort"];
        let Some(id) = row[field].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        let fix = format!(
            "wg {name} {} --install",
            machine::quote(&dir.to_string_lossy())
        );
        let title = format!("{name} {}: automation {id}", dir.display());
        let shown = match machine::orca(&["automations", "show", id]) {
            Ok(result) => result,
            Err(e) => {
                lines.push(line("FAIL", format!("{title}: {e}; {fix}")));
                continue;
            }
        };
        let shown = &shown["automation"];
        let worktree = text(&row["health_worktree"]);
        let finding = if hourly && !worktree.is_empty() && !Path::new(worktree).exists() {
            line(
                "FAIL",
                format!("{title}: its worktree {worktree} does not exist; {fix}"),
            )
        } else if shown["enabled"] == false {
            line("warn", format!("{title} disabled"))
        } else {
            match trigger(shown, hourly) {
                None => line(
                    "warn",
                    format!("{title} on, but its trigger is not readable"),
                ),
                Some(false) => line(
                    "FAIL",
                    format!(
                        "{title} does not run {period} ({}); {fix}",
                        shown["rrule"].as_str().unwrap_or(text(&shown["trigger"]))
                    ),
                ),
                Some(true) if hourly => line(
                    "ok",
                    format!(
                        "{title} on, {period}; last check {}",
                        row["health"].as_str().unwrap_or("none")
                    ),
                ),
                Some(true) => line("ok", format!("{title} on, {period}")),
            }
        };
        lines.push(finding);
    }
    if lines.is_empty() {
        lines.push(line("ok", format!("{name}: off for each loaded effort")))
    }
    Ok(lines)
}

pub fn tools() -> Lines {
    let orca = machine::orca_path();
    [
        ("gh auth", "gh", &["auth", "status"][..]),
        ("st", "st", &["--version"][..]),
        ("orca", orca.to_str().unwrap_or("orca"), &["--version"][..]),
    ]
    .into_iter()
    // An effort in herdr does not need Orca. The bare name means that no Orca was found.
    .filter(|(name, program, _)| {
        *name != "orca" || *program != "orca" || crate::host::for_caller().name() == "orca"
    })
    .map(|(name, program, args)| {
        match machine::output(Command::new(program).args(args), Duration::from_secs(30)) {
            Ok(_) => line("ok", format!("{name}: {program} {}", args.join(" "))),
            Err(e) => failure(name, format!("{program}: {e}")),
        }
    })
    .collect()
}

/// Run the shared local checks against the caller's loaded plans and scoped issue snapshot.
/// Each check retains its own failures so later checks still run.
pub fn collect(
    dir: Option<&Path>,
    roots: &[PathBuf],
    now: i64,
    fetch: impl FnOnce(&Value) -> Result<BTreeMap<String, MappedIssue>>,
) -> Lines {
    let install = match crate::linear::Installation::load() {
        Ok(i) => i,
        Err(e) => return vec![failure("config", e)],
    };
    let plan = dir.and_then(|p| install.config.load_plan(p).ok());
    collect_ordered(&install, dir, plan.as_ref(), roots, now, vec![], fetch)
}

pub(crate) fn collect_ordered(
    install: &crate::linear::Installation,
    dir: Option<&Path>,
    plan: Option<&Value>,
    roots: &[PathBuf],
    now: i64,
    before_effort: Lines,
    fetch: impl FnOnce(&Value) -> Result<BTreeMap<String, MappedIssue>>,
) -> Lines {
    crate::host::gate();
    let hosted = hosted::inspect(dir, plan, install).unwrap_or_else(|e| hosted::Hosted {
        page: vec![failure("hosted diagnostics", e)],
        ..Default::default()
    });
    let mut lines = hosted.keys;
    lines.extend(tools());
    lines.extend(hosted.page);
    lines.extend(
        services::inspect(dir, &install.config).unwrap_or_else(|e| vec![failure("config", e)]),
    );
    lines.extend(crate::host::sender_diagnostics(&install.config));
    if crate::host::installed().any(|entry| entry.name == "herdr") {
        for kind in crate::host::AGENT_KINDS {
            let args = install.config.agent_args(kind);
            if kind == "codex" && args.is_empty() {
                lines.push(line(
                    "warn",
                    "herdr Codex workers stop at the first git commit in a linked worktree; set agent_args.codex (README Config)",
                ));
            } else {
                lines.push(line(
                    "ok",
                    format!("herdr agent_args.{kind}: {}", serde_json::json!(args)),
                ));
            }
        }
    }
    match machine::plans(roots) {
        Ok(mut dirs) => {
            if let Some(dir) = dir {
                dirs.insert(dir.canonicalize().unwrap_or_else(|_| dir.into()));
            }
            for (name, hourly) in [("autostart", false), ("health", true)] {
                lines.extend(schedules(&dirs, hourly).unwrap_or_else(|e| vec![failure(name, e)]));
            }
        }
        Err(e) => lines.push(failure("plans", e)),
    }
    lines.extend(before_effort);
    if let Some(dir) = dir.filter(|_| plan.is_some()) {
        lines.extend(effort(dir, now, fetch));
        lines.extend(hosted.effort);
    }
    lines
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod schedule_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_cron_text_from_rrule() {
        assert_eq!(trigger(&json!({"rrule": "*/5 * * * *"}), false), Some(true));
        assert_eq!(trigger(&json!({"rrule": "0 * * * *"}), true), Some(true));
        assert_eq!(trigger(&json!({"rrule": "0 * * * *"}), false), Some(false));
        assert_eq!(trigger(&json!({"rrule": "unknown"}), false), None);
    }

    #[test]
    fn reports_when_tick_roots_have_no_loaded_efforts() {
        for (name, hourly) in [("autostart", false), ("health", true)] {
            assert_eq!(
                schedules(&BTreeSet::new(), hourly).unwrap(),
                vec![line(
                    "warn",
                    format!("{name}: no effort under tick_roots is loaded")
                )],
            );
        }
    }
}
