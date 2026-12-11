use super::*;
use crate::automation::machine;
use chrono::{DateTime, Utc};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

const HERDR: &str = herdr::ENTRY.name;
static HERDR_MARKED: AtomicBool = AtomicBool::new(false);

fn marker_path() -> machine::Result<PathBuf> {
    Ok(machine::home()?.join(MARKER_PATH))
}

fn edit_marker(edit: impl FnOnce(&mut Value) -> machine::Result<()>) -> machine::Result<()> {
    let path = marker_path()?;
    let lock = machine::state_lock(&path)?;
    lock.lock()?;
    let mut value = match read_marker(&path, |p| fs::symlink_metadata(p).map(|_| ()), fs_read) {
        Marker::Missing => json!({"version": 1, "hosts": {}}),
        Marker::Present(value) => value,
        Marker::Unreadable => return Err("hosts.json cannot be read".into()),
    };
    let before = value.clone();
    edit(&mut value["hosts"])?;
    if value != before {
        machine::save_state(&path, &value)?;
    }
    Ok(())
}

fn fs_read(path: &Path) -> io::Result<Vec<u8>> {
    fs::read(path)
}

fn ensure_host<'a>(hosts: &'a mut Value, name: &str) -> machine::Result<&'a mut Value> {
    let host = &mut hosts[name];
    if host.is_null() {
        *host = json!({"plans": [], "sessions": {}});
    }
    if !host["plans"].is_array() || !host["sessions"].is_object() {
        return Err(format!("invalid {name} marker").into());
    }
    Ok(host)
}

pub(super) fn record_caller() {
    static WRITTEN: OnceLock<()> = OnceLock::new();
    WRITTEN.get_or_init(|| {
        if let Err(error) = record_session(&herdr::session(), None) {
            warn_marker(format!("could not record the herdr session: {error}"));
        }
    });
}

pub(super) fn record_session(session: &str, plan: Option<&Path>) -> machine::Result<()> {
    edit_marker(|hosts| {
        let host = ensure_host(hosts, HERDR)?;
        let entry = &mut host["sessions"][session];
        let now = Utc::now();
        if DateTime::parse_from_rfc3339(machine::text(&entry["seen"])).map_or(true, |seen| {
            now - seen.with_timezone(&Utc) > chrono::Duration::minutes(10)
        }) {
            *entry = json!({"seen": now.to_rfc3339()});
        }
        if let Some(plan) = plan {
            let plan = json!(plan.canonicalize()?);
            let plans = host["plans"].as_array_mut().expect("validated plans array");
            if !plans.contains(&plan) {
                plans.push(plan);
            }
        }
        Ok(())
    })
}

pub(crate) fn record_keymap(dir: &Path, km: &Value) {
    let Some(hosted) = km["run"].get("hosted").and_then(Value::as_object) else {
        return;
    };
    if hosted.is_empty() {
        return;
    }
    if hosted.contains_key(HERDR) {
        HERDR_MARKED.store(true, Ordering::Relaxed);
    }
    let update = edit_marker(|hosts| {
        let dir = json!(dir.canonicalize()?);
        for (name, store) in hosted {
            if !HOSTS
                .iter()
                .any(|entry| entry.name == name && entry.name != orca::ENTRY.name)
            {
                continue;
            }
            let host = ensure_host(hosts, name)?;
            let plans = host["plans"].as_array_mut().expect("validated plans array");
            if !plans.contains(&dir) {
                plans.push(dir.clone());
            }
            if name == HERDR {
                let values = store["nodes"]
                    .as_object()
                    .into_iter()
                    .flat_map(|nodes| nodes.values())
                    .chain(
                        store["effort"]
                            .as_object()
                            .into_iter()
                            .flat_map(|effort| effort.values()),
                    );
                for row in values {
                    if row["herdr_machine"].is_null()
                        && let Some(session) = row["herdr_session"].as_str()
                        && host["sessions"].get(session).is_none()
                    {
                        host["sessions"][session] = json!({"seen": Utc::now().to_rfc3339()});
                    }
                }
            }
        }
        Ok(())
    });
    if let Err(error) = update {
        warn_marker(format!("could not record the hosted keymap: {error}"));
    }
}

pub(crate) fn hosted_wake_enabled() -> bool {
    (herdr::ENTRY.detect)()
        || HERDR_MARKED.load(Ordering::Relaxed)
        || match command_marker() {
            Marker::Missing => false,
            Marker::Present(value) => value["hosts"].get(HERDR).is_some(),
            Marker::Unreadable => true,
        }
}

/// Read all marked local hosts while the caller holds the admission lock.
/// A stopped session does not have agents. An unreadable list is inconclusive.
pub(crate) fn coordinator_paths(now: DateTime<Utc>) -> Result<Vec<PathBuf>, &'static str> {
    let mut paths = Vec::new();
    if env::var_os("ORCA_CLI_COMMAND").is_some()
        || machine::executable("orca").is_some()
        || Path::new("/Applications/Orca.app/Contents/Resources/bin/orca").is_file()
    {
        let inventory = orca::ENTRY
            .host
            .live_coordinators()
            .into_result()
            .map_err(|_| "Orca")?;
        if !inventory.complete {
            return Err("Orca");
        }
        paths.extend(inventory.items);
    }
    edit_marker(|hosts| {
        let known = ensure_host(hosts, HERDR)?["sessions"]
            .as_object_mut()
            .ok_or("invalid herdr sessions")?;
        if (herdr::ENTRY.detect)() {
            known.insert(herdr::session(), json!({"seen": now.to_rfc3339()}));
        }
        let sessions: BTreeMap<_, _> = herdr::Error::outcome(herdr::session_inventory())
            .into_result()?
            .into_iter()
            .collect();
        for (session, entry) in known.iter_mut() {
            if let Some(running) = sessions.get(session) {
                if *running {
                    paths.extend(
                        herdr::Error::outcome(herdr::coordinator_paths_for_session(
                            session.clone(),
                        ))
                        .into_result()?,
                    );
                }
                *entry = json!({"seen": now.to_rfc3339()});
            }
        }
        known.retain(|session, entry| {
            sessions.contains_key(session)
                || DateTime::parse_from_rfc3339(machine::text(&entry["seen"]))
                    .map_or(true, |seen| {
                        now - seen.with_timezone(&Utc) < chrono::Duration::hours(24)
                    })
        });
        Ok(())
    })
    .map_err(|_| HERDR)?;
    Ok(paths)
}
