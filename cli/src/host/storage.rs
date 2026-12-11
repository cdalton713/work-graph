use super::*;
use std::borrow::Cow;
use std::collections::BTreeMap;

pub const HOST_SUPPORT_SINCE: &str = "0.6.0";
const ORCA: &str = orca::ENTRY.name;
const SCHEDULES: [&str; 2] = ["autostart", "health_automation"];

fn row_is_open(row: &Value) -> bool {
    matches!(
        row["state"].as_str(),
        Some("creating" | "starting" | "running")
    )
}

fn hosted(km: &Value) -> impl Iterator<Item = (&str, &Value)> {
    km["run"]["hosted"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| name.as_str() != ORCA)
        .map(|(host, run)| (host.as_str(), run))
}

fn stores(km: &Value) -> impl Iterator<Item = (&str, &Value)> {
    std::iter::once((ORCA, &km["run"])).chain(hosted(km))
}

pub fn rows(km: &Value) -> impl Iterator<Item = (&str, &str, &Value)> {
    stores(km).flat_map(|(host, run)| {
        run["nodes"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, row)| row.is_object())
            .map(move |(key, row)| (host, key.as_str(), row))
    })
}

/// Prefer an open row to a historical row with the same key. Admission
/// uses the physical stores so a collision cannot hide another open host.
pub fn view(km: &Value) -> Cow<'_, Value> {
    if !km["run"]["hosted"].is_object() {
        return Cow::Borrowed(km);
    }
    let mut view = km.clone();
    for (host, key, row) in rows(km).filter(|(host, _, _)| *host != ORCA) {
        let selected = &view["run"]["nodes"][key];
        if prefer_row(row, selected) {
            let mut row = row.clone();
            row["host"] = host.into();
            view["run"]["nodes"][key] = row;
        }
    }
    Cow::Owned(view)
}

/// Return the physical store name with the unmodified row.
pub(crate) fn selected_row<'a>(km: &'a Value, key: &str) -> (&'a str, &'a Value) {
    let mut selected = &km["run"]["nodes"][key];
    let mut host = ORCA;
    for (candidate, store) in hosted(km) {
        let row = &store["nodes"][key];
        if row.is_object() && prefer_row(row, selected) {
            selected = row;
            host = candidate;
        }
    }
    (host, selected)
}

fn prefer_row(row: &Value, selected: &Value) -> bool {
    !selected.is_object() || (!row_is_open(selected) && row_is_open(row))
}

/// Write a physical row to the selected host's store. A null row deletes it.
pub fn write_row(km: &mut Value, host: &str, key: &str, row: Value) -> Result<(), String> {
    if row.is_null() {
        let store = km.get_mut("run").and_then(|run| {
            if host == ORCA {
                Some(run)
            } else {
                run.get_mut("hosted")?.get_mut(host)
            }
        });
        if let Some(nodes) = store
            .and_then(|run| run.get_mut("nodes"))
            .and_then(Value::as_object_mut)
        {
            nodes.shift_remove(key);
        }
        if host != ORCA
            && let Some(run) = km.get_mut("run")
        {
            prune_empty_hosted(run);
        }
        return Ok(());
    }
    if !row.is_object() {
        return Err("invalid run row".into());
    }
    let run = &mut km["run"];
    let store = if host == ORCA {
        run
    } else {
        &mut run["hosted"][host]
    };
    if !store["nodes"].is_null() && !store["nodes"].is_object() {
        return Err("invalid run nodes".into());
    }
    store["nodes"][key] = row;
    Ok(())
}

pub(crate) fn prune_empty_hosted(run: &mut Value) {
    let Some(hosted) = run.get_mut("hosted").and_then(Value::as_object_mut) else {
        return;
    };
    hosted.retain(|_, store| {
        !store.is_null()
            && !store.as_object().is_some_and(|fields| {
                fields.iter().all(|(field, value)| {
                    matches!(field.as_str(), "nodes" | "effort")
                        && value.as_object().is_some_and(serde_json::Map::is_empty)
                })
            })
    });
    if hosted.is_empty() {
        run.as_object_mut().unwrap().shift_remove("hosted");
    }
}

/// List each open host with the rows and schedules that keep it open.
pub fn open_hosts(km: &Value) -> BTreeMap<&str, Vec<String>> {
    let mut open = BTreeMap::<_, Vec<_>>::new();
    for (host, key, row) in rows(km) {
        if row_is_open(row) {
            open.entry(host).or_default().push(format!("row {key}"));
        }
    }
    for (host, run) in stores(km) {
        for schedule in SCHEDULES {
            let value = &run["effort"][schedule];
            if value.as_str().is_some_and(|id| !id.is_empty()) || value.is_object() {
                open.entry(host)
                    .or_default()
                    .push(format!("schedule {schedule}"));
            }
        }
    }
    open
}

pub(crate) fn check_caller(km: &Value) -> Result<(), String> {
    let caller = for_caller().name();
    if caller == ORCA && km["run"].get("hosted").is_none() {
        return Ok(());
    }
    validate_hosted(km).map_err(|error| error.to_string())?;
    let conflicts: Vec<_> = open_hosts(km)
        .into_iter()
        .filter(|(host, _)| *host != caller)
        .map(|(host, open)| format!("{host} ({})", open.join(", ")))
        .collect();
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "cannot act from {caller}: open work on {}. Finish or stop the jobs and remove the schedules from their host.",
            conflicts.join("; ")
        ))
    }
}

pub(crate) fn rollback_guard(older: bool) -> Result<(), String> {
    if !older {
        return Ok(());
    }
    rollback_marker(marker(env::var_os("HOME")))
}

fn rollback_marker(marker: Marker) -> Result<(), String> {
    let entries = match marker {
        Marker::Missing => return Ok(()),
        Marker::Present(value) => value,
        Marker::Unreadable => return Err(rollback_refusal(&["hosts.json cannot be read".into()])),
    };
    let mut blockers = Vec::new();
    for (name, entry) in entries["hosts"].as_object().into_iter().flatten() {
        if name == ORCA {
            continue;
        }
        if let Some(plans) = entry["plans"].as_array() {
            for plan in plans {
                let Some(plan) = plan.as_str().filter(|path| Path::new(path).is_absolute()) else {
                    blockers.push(format!("{name}: invalid plan directory"));
                    continue;
                };
                match rollback_keymap(Path::new(plan)) {
                    Ok(km) => {
                        for (host, open) in open_hosts(&km)
                            .into_iter()
                            .filter(|(host, _)| *host != ORCA)
                        {
                            blockers.push(format!("{plan}: {host} ({})", open.join(", ")));
                        }
                    }
                    Err(_) => blockers.push(format!("{plan}: plan or keymap cannot be read")),
                }
            }
        } else {
            blockers.push(format!("{name}: plans cannot be read"));
        }
        match HOSTS
            .iter()
            .find(|host| host.name == name)
            .map(|host| host.host.live_coordinators())
        {
            Some(Outcome::Done(inventory)) if inventory.complete => {
                for dir in inventory.items {
                    blockers.push(format!("{name}: live coordinator at {}", dir.display()));
                }
            }
            _ => blockers.push(format!("{name} cannot be read")),
        }
    }
    blockers.sort();
    blockers.dedup();
    if blockers.is_empty() {
        Ok(())
    } else {
        Err(rollback_refusal(&blockers))
    }
}

fn rollback_keymap(dir: &Path) -> io::Result<Value> {
    let read = |name| {
        let path = dir.join(crate::state::FOLDER).join(name);
        let bytes = match fs::read(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => fs::read(dir.join(name))?,
            result => result?,
        };
        let value: Value = serde_json::from_slice(&bytes)?;
        if !value.is_object() {
            return Err(crate::state::invalid("expected an object"));
        }
        Ok(value)
    };
    let plan = read("plan.json")?;
    if !plan["effort"].is_object() || !plan["nodes"].is_array() {
        return Err(crate::state::invalid("invalid plan"));
    }
    let km = read("keymap.json")?;
    validate_hosted(&km)?;
    Ok(km)
}

fn validate_hosted(km: &Value) -> io::Result<()> {
    let run = &km["run"];
    if (!run.is_null() && !run.is_object())
        || !run.get("hosted").is_none_or(|hosted| {
            hosted.as_object().is_some_and(|hosts| {
                hosts.iter().all(|(host, run)| {
                    !host.is_empty()
                        && host != ORCA
                        && run.is_object()
                        && run.get("nodes").is_none_or(|rows| {
                            rows.as_object()
                                .is_some_and(|rows| rows.values().all(Value::is_object))
                        })
                        && run.get("effort").is_none_or(Value::is_object)
                })
            })
        })
    {
        return Err(crate::state::invalid("invalid hosted state"));
    }
    Ok(())
}

fn rollback_refusal(blockers: &[String]) -> String {
    format!(
        "cannot roll back below {HOST_SUPPORT_SINCE}: {}. Finish or stop the non-Orca jobs, stop the non-Orca coordinators, remove the non-Orca sender and schedules, and remove Orca autostart for those efforts.",
        blockers.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_open_row_wins_a_collision_and_deletion_preserves_the_other_store() {
        let mut km = json!({"run":{
            "nodes":{"a":{"branch":"old"}},
            "hosted":{"testhost":{"nodes":{"a":{"state":"running","branch":"current"}}}}
        }});
        let (host, row) = selected_row(&km, "a");
        assert_eq!(host, "testhost");
        assert_eq!(row["branch"], "current");
        let mut saved = row.clone();
        saved["step"] = "claim".into();
        write_row(&mut km, "testhost", "a", saved).unwrap();
        assert!(km["run"]["hosted"]["testhost"]["nodes"]["a"]["host"].is_null());
        assert_eq!(km["run"]["nodes"]["a"], json!({"branch":"old"}));
        write_row(&mut km, "testhost", "a", Value::Null).unwrap();
        assert!(km["run"].get("hosted").is_none());
        assert_eq!(selected_row(&km, "a").1, &json!({"branch":"old"}));
    }

    #[test]
    fn rollback_fails_closed_for_unreadable_plans_or_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join(crate::state::FOLDER);
        fs::create_dir(&data).unwrap();
        fs::write(data.join("plan.json"), r#"{"effort":{},"nodes":[]}"#).unwrap();
        let km = data.join("keymap.json");
        fs::write(
            &km,
            r#"{"run":{"hosted":{"fixture":{"nodes":{"a":{"state":"running"}}}}}}"#,
        )
        .unwrap();
        let marker = json!({"version":1,"hosts":{"fixture":{"plans":[dir.path()],"sessions":{}}}});
        let refused = rollback_marker(Marker::Present(marker.clone())).unwrap_err();
        assert!(refused.contains("fixture (row a)"), "{refused}");
        assert!(refused.contains("fixture cannot be read"), "{refused}");
        fs::remove_file(km).unwrap();
        let refused = rollback_marker(Marker::Present(marker)).unwrap_err();
        assert!(
            refused.contains("plan or keymap cannot be read"),
            "{refused}"
        );
        assert!(
            rollback_marker(Marker::Unreadable)
                .unwrap_err()
                .contains("hosts.json cannot be read")
        );
        assert!(rollback_marker(Marker::Missing).is_ok());
    }
}
