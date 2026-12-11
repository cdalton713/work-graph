use super::*;
use chrono::{DateTime, Utc};
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    time::SystemTime,
};
pub(super) fn entries(dir: &Path) -> Result<Vec<Value>> {
    let (entries, bad) = crate::state::journal_entries(dir).map_err(ioerr)?;
    if bad > 0 {
        eprintln!("warn: {bad} damaged journal line(s) skipped")
    }
    Ok(entries)
}
fn now() -> DateTime<Utc> {
    SystemTime::now().into()
}
fn at(s: &str) -> Option<i64> {
    time::parse(s).ok().map(|t| t.micros)
}
fn short(s: String, width: usize) -> String {
    if s.chars().count() > width {
        s.chars().take(width - 1).chain(['…']).collect()
    } else {
        s
    }
}
fn line(e: &Value) -> String {
    let t = text(e, "time");
    let cmd = e["command"].as_str().unwrap_or("wg");
    if matches!(e["kind"].as_str(), Some("hosted" | "hosted-baseline")) {
        return format!("{t} {cmd} {}: {}", text(e, "host"), text(e, "key"));
    }
    if e["kind"] == "baseline" {
        return format!(
            "{t} {cmd} baseline: the run rows of {} node(s)",
            e["run"]["nodes"].as_object().map_or(0, |o| o.len())
        );
    }
    let value = |v: &Value| short(if v.is_null() { "-".into() } else { val(v) }, 24);
    let fields = e["changes"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| format!("{k} {} -> {}", value(&v[0]), value(&v[1])))
        .collect::<Vec<_>>()
        .join(", ");
    short(
        format!("{t} {cmd} {} {fields}", e["key"].as_str().unwrap_or("-"))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        200,
    )
}
fn duration(s: Option<i64>) -> String {
    let Some(s) = s else { return "-".into() };
    let m = s.div_euclid(60_000_000);
    if m.div_euclid(1440) != 0 {
        format!("{}d{:02}h", m.div_euclid(1440), m.rem_euclid(1440) / 60)
    } else if m >= 60 {
        format!("{}h{:02}m", m / 60, m % 60)
    } else {
        format!("{m}m")
    }
}
fn times(p: &Value, entries: &[Value], cfg: &Value) {
    let mut any = false;
    for n in list(&p["nodes"]).iter().filter(|n| n["kind"] == "task") {
        let k = text(n, "key");
        let (mut job, mut seen) = ("", false);
        let (mut dispatch, mut code, mut merged, mut wait) = (None, None, None, None);
        let mut waited = 0;
        for e in entries {
            if e["kind"] == "baseline" {
                job = text(&e["run"]["nodes"][k], "job");
                continue;
            }
            if e["key"] != k {
                continue;
            }
            seen = true;
            let t = at(text(e, "time")).unwrap_or_default();
            let changes = &e["changes"];
            if e["kind"] == "run" || e["kind"].is_null() {
                if changes.get("job").is_some() {
                    job = changes["job"][1].as_str().unwrap_or("")
                }
                if dispatch.is_none() && job == "dispatch" && truth(&changes["started_at"][1]) {
                    dispatch = Some(t)
                }
                if code.is_none() && truth(&changes["code_done_head"][1]) {
                    code = Some(t)
                }
            }
            if e["kind"] == "status" && changes.get("status").is_some() {
                let s = &changes["status"][1];
                if s == "Ready to Merge" || s == &cfg["wait_status"] {
                    wait.get_or_insert(t);
                } else if let Some(start) = wait.take() {
                    waited += t - start
                }
                if merged.is_none() && matches!(s.as_str(), Some("Merged" | "Done")) {
                    merged = Some(t)
                }
            }
        }
        if seen {
            any = true;
            if let Some(start) = wait {
                waited += now().timestamp_micros() - start
            }
            println!(
                "{k}\tdispatch->code done {}\tcode done->merged {}\twait on {} {}",
                duration(code.zip(dispatch).map(|(a, b)| a - b)),
                duration(merged.zip(code).map(|(a, b)| a - b)),
                text(&cfg["config"], "human"),
                duration(Some(waited))
            )
        }
    }
    if !any {
        println!("no task in the journal")
    }
}
fn log_usage(reason: &str) -> Error {
    let usage = include_str!("help/log.txt").lines().next().unwrap();
    invalid(format!("{usage}\nwg log: error: {reason}"))
}
pub(super) fn log(dir: &Path, p: &Value, args: &[String], cfg: &Value) -> Result<u8> {
    let mut args = args.iter().map(String::as_str);
    let (mut key, mut raw_since, mut count, mut show_times) = (None, None, 30i64, false);
    while let Some(arg) = args.next() {
        let (flag, attached) = arg
            .split_once('=')
            .map_or((arg, None), |(f, v)| (f, Some(v)));
        let long = flag.starts_with("--") && flag.len() > 2;
        if long && "--times".starts_with(flag) && attached.is_none() {
            show_times = true
        } else if long && "--since".starts_with(flag) {
            raw_since = Some(
                attached
                    .or_else(|| args.next())
                    .ok_or_else(|| log_usage("argument --since: expected one argument"))?,
            );
        } else if let Some(suffix) = arg.strip_prefix("-n") {
            let v = if suffix.is_empty() {
                args.next()
                    .ok_or_else(|| log_usage("argument -n: expected one argument"))?
            } else {
                suffix.strip_prefix('=').unwrap_or(suffix)
            };
            count = v.parse().map_err(|_| {
                log_usage(&format!("argument -n: invalid int value: {}", repr_str(v)))
            })?;
        } else if !arg.starts_with('-') && key.is_none() {
            key = Some(arg);
        } else {
            let extra = std::iter::once(arg)
                .chain(args)
                .collect::<Vec<_>>()
                .join(" ");
            return Err(invalid(format!(
                "{}wg: error: unrecognized arguments: {extra}",
                include_str!("help/usage.txt")
            )));
        }
    }
    if let Some(k) = key
        && k != "@effort"
    {
        node(p, k)?;
    }
    if count < 1 {
        return Err(invalid("-n needs a positive number"));
    }
    let entries = entries(dir)?;
    let start = raw_since
        .filter(|s| !s.is_empty())
        .map(|s| time::since(s, now().timestamp_micros()).map_err(invalid))
        .transpose()?;
    let entries = entries
        .into_iter()
        .filter(|e| {
            e["kind"] != "hosted-generation"
                && key.is_none_or(|k| e["key"] == k)
                && start.is_none_or(|t| at(text(e, "time")).is_some_and(|v| v >= t))
        })
        .collect::<Vec<_>>();
    if show_times {
        times(p, &entries, cfg)
    } else if entries.is_empty() {
        println!("no journal entry")
    } else {
        for e in &entries[entries.len().saturating_sub(count as usize)..] {
            println!("{}", line(e))
        }
    }
    Ok(0)
}

/// Select the newest complete baseline. Stop replay at the start of any
/// later, incomplete frame, so its deltas cannot leak into the older state.
pub(super) fn generation(entries: &[Value]) -> Option<(usize, usize)> {
    let mut end = entries.len();
    for (index, entry) in entries.iter().enumerate().rev() {
        if entry["kind"] == "hosted-generation" {
            end = index;
        }
        if entry["kind"] != "baseline" {
            continue;
        }
        let Some(header) = index.checked_sub(1).and_then(|prev| {
            (entries[prev]["kind"] == "hosted-generation").then_some(&entries[prev])
        }) else {
            return Some((index, end));
        };
        let hosts = header["hosts"].as_array()?;
        let found = entries[index + 1..end]
            .iter()
            .take_while(|entry| entry["kind"] == "hosted-baseline")
            .map(|entry| &entry["host"]);
        if found.eq(hosts) {
            return Some((index, end));
        }
    }
    None
}
fn secret(f: &str) -> bool {
    let f = f.to_ascii_lowercase();
    ["key", "token", "secret", "password"]
        .iter()
        .any(|s| f.contains(s))
}
fn safe(f: &str, v: &Value) -> Value {
    if f == "approved" && v.as_str().is_some_and(|s| !s.is_empty()) {
        format!(
            "{}: approved; the words are in the Linear comment",
            val(v).chars().take(10).collect::<String>()
        )
        .into()
    } else {
        v.clone()
    }
}
fn fields(v: &Value) -> impl Iterator<Item = &String> {
    v.as_object().into_iter().flat_map(|o| o.keys())
}
fn redacted(mut row: Value) -> Value {
    if let Some(fields) = row.as_object_mut() {
        fields.retain(|key, value| {
            *value = if value.is_object() {
                redacted(value.clone())
            } else {
                safe(key, value)
            };
            !secret(key)
        });
    }
    row
}
fn sorted_line(mut v: Value) -> String {
    v.sort_all_objects();
    compact(&v) + "\n"
}
pub(super) fn record(dir: &Path, cmd: &str, before: &Value, after: &Value) -> io::Result<()> {
    let t = now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut keys = BTreeSet::new();
    keys.extend(
        fields(&before["nodes"])
            .chain(fields(&after["nodes"]))
            .map(String::as_str),
    );
    for k in std::iter::once("@effort").chain(keys) {
        let row = |v: &Value| {
            if k == "@effort" {
                v["effort"].clone()
            } else {
                v["nodes"][k].clone()
            }
        };
        let (a, b) = (row(before), row(after));
        let mut changes = json!({});
        for f in fields(&a).chain(fields(&b)) {
            if a[f] != b[f] && !secret(f) {
                changes[f] = json!([safe(f, &a[f]), safe(f, &b[f])])
            }
        }
        if changes == json!({}) {
            continue;
        }
        append(
            dir,
            cmd,
            after,
            &t,
            json!({"time":t,"command":cmd,"kind":"run","key":k,"changes":changes}),
        )?;
    }
    let hosts: BTreeSet<_> = fields(&before["hosted"])
        .chain(fields(&after["hosted"]))
        .collect();
    for host in hosts {
        let old = &before["hosted"][host];
        let new = &after["hosted"][host];
        let keys: BTreeSet<_> = fields(&old["nodes"])
            .chain(fields(&new["nodes"]))
            .map(String::as_str)
            .collect();
        for key in std::iter::once("@effort").chain(keys) {
            let row = |run: &Value| {
                redacted(if key == "@effort" {
                    run["effort"].clone()
                } else {
                    run["nodes"][key].clone()
                })
            };
            let next = row(new);
            if row(old) != next {
                append(
                    dir,
                    cmd,
                    after,
                    &t,
                    json!({"time":t,"command":cmd,"kind":"hosted","host":host,"key":key,"row":next}),
                )?;
            }
        }
    }
    Ok(())
}

pub(crate) fn record_status(
    dir: &Path,
    cmd: &str,
    run: &Value,
    key: &str,
    old: &str,
    new: &str,
) -> io::Result<()> {
    if old == new {
        return Ok(());
    }
    let t = now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    append(
        dir,
        cmd,
        run,
        &t,
        json!({"time":t,"command":cmd,"kind":"status","key":key,"changes":{"status":[old,new]}}),
    )
}

pub(crate) fn record_claim(
    dir: &Path,
    cmd: &str,
    key: &str,
    old: Option<&str>,
    new: Option<&str>,
) -> io::Result<()> {
    let _lock = PlanLock::acquire(dir, Some(std::time::Duration::from_secs(5)))?;
    let km = crate::state::load_keymap(dir)?;
    let t = now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    append(
        dir,
        cmd,
        &km["run"],
        &t,
        json!({"time":t,"command":cmd,"kind":"claim","key":key,"changes":{"claim":[old,new]}}),
    )
}

fn append(dir: &Path, cmd: &str, after: &Value, t: &str, entry: Value) -> io::Result<()> {
    let mut line = sorted_line(entry);
    let folder = crate::state::files_for_write(dir)?;
    let path = folder.join("journal.jsonl");
    let rotate = fs::metadata(&path).is_ok_and(|m| m.len() + line.len() as u64 > 5 * 1024 * 1024);
    let hosted = after["hosted"].as_object();
    if hosted.is_none() && rotate {
        fs::rename(&path, folder.join("journal.1.jsonl"))?;
    }
    // Keep the legacy append path, including its filesystem operations.
    if rotate && hosted.is_some() || !path.exists() {
        let mut run = json!({"effort":after["effort"].as_object().cloned().unwrap_or_default(),"nodes":after["nodes"].as_object().cloned().unwrap_or_default()});
        fn redact(row: &mut Value) {
            if let Some(o) = row.as_object_mut() {
                o.retain(|k, v| {
                    *v = safe(k, v);
                    !secret(k)
                })
            }
        }
        redact(&mut run["effort"]);
        if let Some(o) = run["nodes"].as_object_mut() {
            for row in o.values_mut() {
                redact(row)
            }
        }
        let baseline = sorted_line(
            json!({"time":t,"command":cmd,"kind":"baseline","key":"@baseline","changes":{},"run":run}),
        );
        if let Some(hosted) = hosted {
            // The frame names the full set before the legacy baseline. A reader
            // can reject a torn set even when no hosted baseline survived.
            let hosts: BTreeSet<_> = hosted.keys().collect();
            let mut temp = tempfile::NamedTempFile::new_in(&folder)?;
            temp.write_all(
                sorted_line(json!({"kind":"hosted-generation","hosts":hosts})).as_bytes(),
            )?;
            temp.write_all(baseline.as_bytes())?;
            for host in hosts {
                let run = &hosted[host];
                let nodes = run["nodes"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(key, row)| (key.clone(), redacted(row.clone())))
                    .collect::<serde_json::Map<_, _>>();
                let effort = redacted(Value::Object(
                    run["effort"].as_object().cloned().unwrap_or_default(),
                ));
                temp.write_all(sorted_line(json!({"time":t,"command":cmd,"kind":"hosted-baseline","host":host,"key":"@baseline","nodes":nodes,"effort":effort})).as_bytes())?;
            }
            temp.write_all(line.as_bytes())?;
            temp.as_file().sync_all()?;
            if rotate {
                fs::rename(&path, folder.join("journal.1.jsonl"))?;
            }
            temp.persist(&path)?;
            fs::File::open(folder)?.sync_all()?;
            return Ok(());
        }
        line = baseline + &line;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(line.as_bytes())
}

pub(crate) fn record_workflow(
    dir: &Path,
    cmd: &str,
    before: &Value,
    after: &Value,
) -> io::Result<()> {
    record(dir, cmd, &before["run"], &after["run"])?;
    let keys: BTreeSet<_> = fields(&before["nodes"])
        .chain(fields(&after["nodes"]))
        .collect();
    let t = now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    for k in keys {
        let old = &before["nodes"][k]["identifier"];
        let new = &after["nodes"][k]["identifier"];
        if old != new {
            append(
                dir,
                cmd,
                &after["run"],
                &t,
                json!({"time":t,"command":cmd,"kind":"issue","key":k,"changes":{"issue":[old,new]}}),
            )?;
        }
    }
    Ok(())
}
