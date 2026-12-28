use super::{machine::*, production::Effort, publish};
use crate::{ConfigProvider, page::page_credential, providers::PageSettings, state, state::minute};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{Seek, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    sync::LazyLock,
    time::{Duration, Instant},
};

pub(super) fn page_request(
    e: &Effort,
    path: &[&str],
    body: Option<&Value>,
    time: Duration,
) -> Result<Value> {
    let scope = e.scope()?;
    let settings = PageSettings(e.install).resolve(scope)?;
    let c = &e.km["collab"];
    let base = c["page"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| env::var("WG_UI_URL").ok())
        .or(settings.page.clone())
        .unwrap_or_else(|| "http://127.0.0.1:4747".into());
    let token = page_credential(
        &settings,
        &base,
        scope,
        text(&c["workspace"]).starts_with("shared:"),
        e.install,
    )?;
    let mut url = url::Url::parse(&base)?;
    url.path_segments_mut()
        .map_err(|_| "invalid page path")?
        .pop_if_empty()
        .extend(path);
    let client = reqwest::blocking::Client::builder()
        .timeout(time)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut req = if let Some(value) = body {
        client
            .post(url)
            .header("Content-Type", "application/json")
            .body(serde_json::to_vec(value)?)
    } else {
        client.get(url)
    };
    req = req.header("x-workspace", c["workspace"].as_str().unwrap_or(scope));
    if let Some(token) = token {
        req = req.header("Authorization", token.into_header())
    } else if body.is_some() {
        return Err("missing page token".into());
    }
    let response = req
        .send()
        .map_err(|_| "page request failed")?
        .error_for_status()
        .map_err(|err| {
            format!(
                "page answered HTTP {}",
                err.status().map(|s| s.as_u16()).unwrap_or(0)
            )
        })?;
    Ok(serde_json::from_slice(&response.bytes()?)?)
}

pub(super) struct HostedMail {
    pub asks: Vec<Value>,
    pub lines: Vec<(String, String)>,
    pub shown: Vec<crate::host::mailbox::Message>,
}

pub(super) fn hosted_mail(e: &Effort, host: &dyn crate::host::Host) -> Result<HostedMail> {
    use crate::host::mailbox::{EffectState, JobState, Kind, Mailbox};
    use crate::jobs::launch::quote;
    let dir = e.dir.canonicalize()?;
    if let Err(error) = crate::host::watch_mail(host, &dir, &e.km) {
        eprintln!("warn mail: {error}");
    }
    let mailbox = Mailbox::at(&dir);
    let _lock = mailbox.lock()?;
    let km = state::load_keymap(&dir)?;
    let (messages, handled) = mailbox.coordinator_inbox(&km, host.name())?;
    let mut result = HostedMail {
        asks: Vec::new(),
        lines: Vec::new(),
        shown: Vec::new(),
    };
    let plan = quote(&dir.to_string_lossy());
    for message in messages {
        if message.kind == Kind::PageReply && message.to == "coordinator" {
            if !mailbox.was_read(&message)? {
                result.lines.push((
                    "do".into(),
                    format!(
                        "answer @effort -: {}",
                        text(&message.body["text"])
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                    ),
                ));
                result.shown.push(message);
            }
            continue;
        }
        let Ok((key, row)) = crate::local::mail::node_for(&km, &message) else {
            continue;
        };
        let entry = handled.get(&message.id);
        if entry.is_some_and(|entry| entry.state == EffectState::Done) {
            continue;
        }
        let issue = text(&km["nodes"][key]["identifier"]);
        let id = &message.id;
        let body = message.body["text"].as_str().unwrap_or_default();
        let replay = if entry.is_some() {
            " (acting; check the recorded effect)"
        } else {
            ""
        };
        let line = match message.kind {
            Kind::Question => {
                result.asks.push(json!({
                    "id":id,"key":key,"issue":issue,"from":message.from,"at":message.created_at,
                    "kind":"question","body":body,
                }));
                format!(
                    "question {key} {issue} --mail {id}{replay}: {body} -> wg mail reply {plan} {id} --mail {id} --body-file <file>"
                )
            }
            Kind::Escalation => {
                result.asks.push(json!({
                    "id":id,"key":key,"issue":issue,"from":message.from,"at":message.created_at,
                    "kind":"escalation","body":body,
                }));
                format!("escalation {key} {issue} --mail {id}{replay}: {body}")
            }
            Kind::WorkerDone => match message.completion(row) {
                JobState::Adopted
                    if entry.is_none_or(|entry| entry.state != EffectState::Stale) =>
                {
                    format!(
                        "worker_done {key} {issue} --mail {id}{replay}: {body} -> wg done {plan} {} --mail {id}",
                        quote(key)
                    )
                }
                JobState::Pending => format!(
                    "worker_done {key} {issue} --mail {id}: the start of its job is not recorded; {body} -> wg dispatch {plan} {} --run, then wg next",
                    quote(key)
                ),
                state @ (JobState::Settled | JobState::Superseded) => {
                    result.lines.push((
                        "note".into(),
                        format!(
                            "stale {key} {issue} --mail {id}: worker_done {}",
                            state.refusal()
                        ),
                    ));
                    continue;
                }
                _ => continue,
            },
            _ => continue,
        };
        result.lines.push(("do".into(), line));
        if message.kind.gets_read_receipt() {
            result.shown.push(message);
        }
    }
    Ok(result)
}

pub(super) fn send(
    channel: &Value,
    title: &str,
    body: &str,
    link: &str,
    key: &str,
    time: Duration,
) -> Result<()> {
    if channel["type"] == "command" {
        let args = channel["argv"].as_array().ok_or("invalid notice argv")?;
        let fill = |v: &Value| {
            text(v)
                .replace("{title}", title)
                .replace("{body}", body)
                .replace("{url}", link)
                .replace("{key}", key)
        };
        let mut cmd = Command::new(expand(Path::new(
            args.first()
                .and_then(Value::as_str)
                .ok_or("missing notice command")?,
        ))?);
        cmd.args(args[1..].iter().map(fill));
        let mut input = tempfile::tempfile()?;
        writeln!(input, "{title}\n{body}\n{link}")?;
        input.rewind()?;
        let output = capture_with_input(&mut cmd, time, input.into())
            .map_err(|_| "notice command failed")?;
        if !output.status.success() {
            return Err(format!("notice command exited {}", output.status).into());
        }
    } else if channel["type"] == "webhook" {
        let mut url = channel["url_env"]
            .as_str()
            .and_then(|n| env::var(n).ok())
            .unwrap_or_default();
        if url.trim().is_empty()
            && let Some(path) = channel["url_file"].as_str()
        {
            let p = expand(Path::new(path))?;
            if p.metadata()?.permissions().mode() & 0o077 != 0 {
                return Err("webhook URL file must have mode 600".into());
            }
            url = fs::read_to_string(p)?;
        }
        let data = json!({"title":title,"body":format!("{body}\n{link}"),"url":link,"text":format!("{title}\n{body}\n{link}")});
        reqwest::blocking::Client::builder()
            .timeout(time)
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(url.trim())
            .header("Content-Type", "application/json")
            .header("X-Template", "yes")
            .header("X-Title", "{{.title}}")
            .header("X-Message", "{{.body}}")
            .header("X-Click", link)
            .body(data.to_string())
            .send()
            .map_err(|_| "webhook request failed")?
            .error_for_status()
            .map_err(|_| "webhook refused the notice")?;
    } else {
        return Err("unknown notification channel".into());
    }
    Ok(())
}

pub(crate) fn asks(e: &Effort) -> Vec<Value> {
    // Orca's inbox can only read run IDs from Orca rows.
    let rows = crate::host::rows(&e.km)
        .filter(|(host, _, _)| *host == "orca")
        .map(|(_, key, row)| (key, row))
        .collect::<Vec<_>>();
    let mut asks = vec![];
    for run in rows
        .iter()
        .filter_map(|(_, r)| r["run_id"].as_str())
        .collect::<BTreeSet<_>>()
    {
        let Ok(reply) = orca(&[
            "orchestration",
            "inbox",
            "--run",
            run,
            "--full",
            "--limit",
            "100",
        ]) else {
            continue;
        };
        for m in reply["messages"].as_array().into_iter().flatten() {
            if m["handled"] == true
                || !matches!(m["type"].as_str(), Some("question" | "escalation"))
            {
                continue;
            }
            let payload = m["payload"]
                .as_str()
                .and_then(|t| serde_json::from_str(t).ok())
                .unwrap_or_else(|| m["payload"].clone());
            let dispatch = payload["dispatchId"].as_str().or(m["from"].as_str());
            if let Some((key, _)) = rows
                .iter()
                .find(|(_, r)| dispatch.is_some() && r["dispatch"].as_str() == dispatch)
            {
                let body = m["body"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| {
                        payload["stopReason"]
                            .as_str()
                            .map(|s| format!("The worker stopped: {s}"))
                    })
                    .unwrap_or_default();
                // Orca names the time `created_at`; older versions used `createdAt`.
                let at = ["created_at", "createdAt", "at"]
                    .iter()
                    .find_map(|k| m[*k].as_str())
                    .unwrap_or_default();
                asks.push(json!({"id":m["id"],"key":key,"issue":e.km["nodes"][key]["identifier"],"from":text(&m["from"]),"at":at,"run":run,"kind":m["type"],"body":body}));
            }
        }
    }
    asks
}

fn signature(s: &str) -> String {
    format!("{:x}", Sha256::digest(s))[..12].to_owned()
}
fn saved(row: &Value, k: &str) -> BTreeSet<String> {
    text(&row[k])
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
fn store(row: &mut Value, k: &str, ids: BTreeSet<String>) {
    if ids.is_empty() {
        if let Some(m) = row.as_object_mut() {
            m.remove(k);
        }
    } else {
        row[k] = json!(ids.into_iter().collect::<Vec<_>>().join(","));
    }
}
/// A channel with `"only": "reminders"` gets the reminders and the stall alarms, not each new move.
fn reminders_only(channel: &Value) -> bool {
    channel["only"] == "reminders"
}

/// The human's moves of these lines: signature to (line, issue, page notice kind).
/// A move of the human: its line, its issue, and its page notice kind, by signature.
type Entries = BTreeMap<String, (String, String, &'static str)>;

pub(super) fn human_entries(lines: &[(String, String)], asks: &[Value]) -> Entries {
    let mut entries = BTreeMap::new();
    for (level, t) in lines {
        let parts = t.split_whitespace().collect::<Vec<_>>();
        if matches!(
            (level.as_str(), parts.first().copied()),
            ("wait", Some("human")) | ("do", Some("ask" | "ask-merge" | "ask-ready"))
        ) && parts.len() >= 3
        {
            let msg = format!("{level} {t}");
            let kind = if matches!(parts[0], "ask-merge" | "ask-ready")
                || t.contains(": merge PR #")
                || t.contains(": mark PR #")
            {
                "merge"
            } else if parts[0] == "ask" {
                "decision"
            } else {
                "wait"
            };
            entries.insert(
                signature(&msg),
                (msg, parts[2].trim_end_matches(':').to_string(), kind),
            );
        }
    }
    for ask in asks {
        let issue = ask["issue"].as_str().unwrap_or(text(&ask["key"]));
        entries.insert(
            signature(&format!("ask:{}", text(&ask["id"]))),
            (
                format!(
                    "{} {issue}: {}",
                    text(&ask["kind"]),
                    text(&ask["body"])
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(200)
                        .collect::<String>()
                ),
                issue.into(),
                "question",
            ),
        );
    }
    entries
}

pub(super) fn notify(e: &Effort, lines: &[(String, String)], asks: &[Value]) -> Result<()> {
    let Some(channels) = e.install.config.settings()["notify"]
        .as_array()
        .filter(|v| !v.is_empty())
    else {
        return Ok(());
    };
    if lines.iter().any(|(_, t)| t.starts_with("paused @effort")) {
        return Ok(());
    }
    let entries = human_entries(lines, asks);
    let now = Utc::now();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut pending = BTreeMap::new();
    {
        let guard = state::PlanLock::acquire(e.dir, None)?;
        let mut km = state::load_keymap(e.dir)?;
        let before = km.clone();
        let row = &mut km["run"]["effort"];
        for n in (0..channels.len()).filter(|n| !reminders_only(&channels[*n])) {
            let key = format!("notified_{n}");
            let mut sent = saved(row, &key);
            sent.retain(|k| entries.contains_key(k));
            let failed = row[format!("notify_failed_{n}")]
                .as_str()
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .is_some_and(|t| now.timestamp() - t.timestamp() < 300);
            if !failed {
                let new = entries
                    .keys()
                    .filter(|k| !sent.contains(*k))
                    .cloned()
                    .collect::<Vec<_>>();
                if !new.is_empty() {
                    sent.extend(new.clone());
                    pending.insert(n, new);
                }
            }
            store(row, &key, sent);
        }
        if km != before {
            guard.save_keymap(&km)?;
        }
    }
    for (n, ids) in pending {
        let channel = &channels[n];
        let mut accepted = 0;
        let result = (|| -> Result<()> {
            let remaining = || {
                deadline
                    .checked_duration_since(Instant::now())
                    .ok_or("no time left")
            };
            if channel["type"] == "page" {
                page_notices(e, channel, &ids, &entries, deadline, &mut accepted)?;
            } else {
                let title = format!(
                    "work-graph: {} new move(s) for {} in {}",
                    ids.len(),
                    text(&e.install.config.settings()["human"]),
                    text(&e.plan["effort"]["name"])
                );
                let body = ids
                    .iter()
                    .map(|id| entries[id].0.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                send(
                    channel,
                    &title,
                    &body,
                    &publish::url(e)?,
                    &format!("wg-{}", ids.join("-")),
                    remaining()?,
                )?;
            }
            Ok(())
        })();
        let guard = state::PlanLock::acquire(e.dir, None)?;
        let mut km = state::load_keymap(e.dir)?;
        let row = &mut km["run"]["effort"];
        let failed = format!("notify_failed_{n}");
        if let Err(err) = result {
            let key = format!("notified_{n}");
            let mut sent = saved(row, &key);
            for id in &ids[accepted..] {
                sent.remove(id);
            }
            store(row, &key, sent);
            row[failed] = json!(now.format("%Y-%m-%dT%H:%M:%SZ").to_string());
            eprintln!("warn notify: {}: {err}", text(&channel["type"]));
        } else if let Some(m) = row.as_object_mut() {
            m.remove(&failed);
        }
        guard.save_keymap(&km)?;
    }
    remind(e, channels, &entries, asks, now)
}

/// A move of the human that waits this long gets one reminder through every channel.
const REMIND_AFTER: i64 = 15 * 60;

static IDENTIFIER: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^[A-Za-z][A-Za-z0-9_]*-[0-9]+$").unwrap());
static URGENT: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?i)\b(production|incident)\b").unwrap());

fn remaining(deadline: Instant) -> Result<Duration> {
    Ok(deadline
        .checked_duration_since(Instant::now())
        .ok_or("no time left")?)
}

/// Push one page notice for each of `ids` whose issue is a Linear identifier. `accepted` counts
/// the entries done, so a failure retries only the rest.
fn page_notices(
    e: &Effort,
    channel: &Value,
    ids: &[String],
    entries: &Entries,
    deadline: Instant,
    accepted: &mut usize,
) -> Result<()> {
    let c = &e.km["collab"];
    let mut target = json!({"workspace":c["workspace"].as_str().unwrap_or(e.scope()?),"project":c["project"].as_str().unwrap_or(e.project()?)});
    if let Some(to) = channel.get("to") {
        target["recipient"] = to.clone();
    }
    for id in ids {
        let (_, issue, kind) = &entries[id];
        target["issue"] = json!(issue);
        target["kind"] = json!(kind);
        if IDENTIFIER.is_match(issue) {
            page_request(
                e,
                &["api", "push", "notices"],
                Some(&target),
                remaining(deadline)?,
            )?;
        }
        *accepted += 1;
    }
    Ok(())
}

/// Send one notice through each channel in 5 seconds together; return whether one took it.
fn broadcast<'c>(
    e: &Effort,
    channels: impl Iterator<Item = &'c Value>,
    title: &str,
    body: &str,
    key: &str,
) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut sent = false;
    for c in channels {
        let result = (|| send(c, title, body, &publish::url(e)?, key, remaining(deadline)?))();
        match result {
            Ok(()) => sent = true,
            Err(err) => eprintln!("warn notify: {}: {err}", text(&c["type"])),
        }
    }
    sent
}

/// Whether `now` is in the quiet hours: `quiet_hours` of the config, else 21:00 to 07:00 in the
/// machine's local time. `"quiet_hours": false` turns them off.
pub(super) fn quiet(settings: &Value, now: DateTime<Utc>) -> bool {
    let default = json!({"from": "21:00", "to": "07:00"});
    let hours = match settings.get("quiet_hours") {
        None | Some(Value::Null) => &default,
        Some(hours) => hours,
    };
    let (Some(from), Some(to)) = (minute(&hours["from"]), minute(&hours["to"])) else {
        return false;
    };
    let local = match hours["zone"].as_str() {
        Some(zone) => zone_minute(zone, now),
        None => {
            use chrono::Timelike;
            let t = now.with_timezone(&chrono::Local);
            Some(t.hour() * 60 + t.minute())
        }
    };
    let Some(at) = local else { return false };
    if from <= to {
        (from..to).contains(&at)
    } else {
        at >= from || at < to
    }
}
/// A production problem is sent in the quiet hours too.
pub(super) fn urgent(message: &str) -> bool {
    URGENT.is_match(message)
}
/// The minute of the day in an IANA time zone. The system `date` reads the zone database.
fn zone_minute(zone: &str, now: DateTime<Utc>) -> Option<u32> {
    let date = |args: &[&str]| {
        output(
            Command::new("date").env("TZ", zone).args(args),
            Duration::from_secs(2),
        )
    };
    let at = now.timestamp().to_string();
    let out = date(&["-r", &at, "+%H:%M"])
        .or_else(|_| date(&["-d", &format!("@{at}"), "+%H:%M"]))
        .ok()?;
    minute(&json!(out.trim()))
}

/// A move to remind: its line, its issue, its page notice kind, and when it began, if known.
pub(super) type Reminders = BTreeMap<String, (String, String, &'static str, Option<String>)>;

/// The moves of `human_entries`, keyed by their issue and kind (a merge stays one move when its
/// line changes from `ask-merge` to `wait human`), or by the worker question.
pub(super) fn reminders(entries: &Entries, asks: &[Value]) -> Reminders {
    let mut out = Reminders::new();
    for (id, (msg, issue, kind)) in entries {
        let ask = asks
            .iter()
            .find(|a| *id == signature(&format!("ask:{}", text(&a["id"]))));
        // Marking a PR ready and merging it are two moves with the same page notice kind.
        let action = if msg.contains(" ask-ready ") || msg.contains(": mark PR #") {
            "ready"
        } else {
            kind
        };
        let key = match ask {
            Some(_) => id.clone(),
            None => signature(&format!("{issue}:{action}")),
        };
        let onset = ask
            .and_then(|a| a["at"].as_str())
            .filter(|at| epoch(&json!(at)).is_some())
            .map(str::to_owned);
        out.entry(key)
            .or_insert_with(|| (msg.clone(), issue.clone(), kind, onset));
    }
    out
}

/// Record when each move began (`human_since` of `@effort`) and, for each channel `n`, the moves
/// that waited [`REMIND_AFTER`] with no reminder on that channel yet (`reminded_<n>`), outside
/// the quiet hours. The returned moves are recorded before they are sent, so two runs do not
/// both send them.
pub(super) fn due_reminders(
    row: &mut Value,
    moves: &Reminders,
    channels: usize,
    settings: &Value,
    now: DateTime<Utc>,
) -> Vec<(usize, Vec<String>)> {
    let stamp = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut since = serde_json::Map::new();
    for (id, (.., onset)) in moves {
        let at = row["human_since"]
            .get(id)
            .filter(|at| epoch(at).is_some())
            .cloned()
            .or_else(|| onset.clone().map(Value::from))
            .unwrap_or_else(|| json!(stamp));
        since.insert(id.clone(), at);
    }
    let mut hold = None;
    let ready = since
        .iter()
        .filter(|(id, at)| {
            epoch(at).is_some_and(|t| now.timestamp() - t >= REMIND_AFTER)
                && (urgent(&moves[*id].0) || !*hold.get_or_insert_with(|| quiet(settings, now)))
        })
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    if since.is_empty() {
        if let Some(m) = row.as_object_mut() {
            m.remove("human_since");
        }
    } else {
        row["human_since"] = Value::Object(since);
    }
    let mut due = vec![];
    for n in 0..channels {
        let key = format!("reminded_{n}");
        let mut reminded = saved(row, &key);
        reminded.retain(|k| moves.contains_key(k));
        let new = ready
            .iter()
            .filter(|id| !reminded.contains(*id))
            .cloned()
            .collect::<Vec<_>>();
        reminded.extend(new.iter().cloned());
        store(row, &key, reminded);
        if !new.is_empty() {
            due.push((n, new));
        }
    }
    due
}

/// Send the one reminder of each move that waits on the human, through each channel: a page
/// notice, or one message for each move with its own key.
fn remind(
    e: &Effort,
    channels: &[Value],
    entries: &Entries,
    asks: &[Value],
    now: DateTime<Utc>,
) -> Result<()> {
    let settings = e.install.config.settings();
    let moves = reminders(entries, asks);
    let due = {
        let guard = state::PlanLock::acquire(e.dir, None)?;
        let mut km = state::load_keymap(e.dir)?;
        let before = km.clone();
        let due = due_reminders(
            &mut km["run"]["effort"],
            &moves,
            channels.len(),
            settings,
            now,
        );
        if km != before {
            guard.save_keymap(&km)?;
        }
        due
    };
    let human = text(&settings["human"]);
    let effort = text(&e.plan["effort"]["name"]);
    // Each channel gets its share of the 5 seconds, so a slow one does not starve the others.
    let share = Duration::from_secs(5) / due.len().max(1) as u32;
    for (n, ids) in due {
        let channel = &channels[n];
        let deadline = Instant::now() + share;
        let mut done = 0;
        let result = if channel["type"] == "page" {
            let page = ids
                .iter()
                .map(|id| {
                    (
                        id.clone(),
                        (moves[id].0.clone(), moves[id].1.clone(), moves[id].2),
                    )
                })
                .collect::<Entries>();
            page_notices(e, channel, &ids, &page, deadline, &mut done)
        } else {
            ids.iter().try_for_each(|id| {
                send(
                    channel,
                    &format!("work-graph: a move waits on {human} for 15 minutes in {effort}"),
                    &moves[id].0,
                    &publish::url(e)?,
                    &format!("wg-remind-{id}"),
                    remaining(deadline)?,
                )?;
                done += 1;
                Ok(())
            })
        };
        if let Err(err) = result {
            eprintln!("warn notify: {}: {err}", text(&channel["type"]));
            // The moves that were not sent are tried again at a later run.
            let guard = state::PlanLock::acquire(e.dir, None)?;
            let mut km = state::load_keymap(e.dir)?;
            let row = &mut km["run"]["effort"];
            let key = format!("reminded_{n}");
            let mut reminded = saved(row, &key);
            for id in &ids[done..] {
                reminded.remove(id);
            }
            store(row, &key, reminded);
            guard.save_keymap(&km)?;
        }
    }
    Ok(())
}

/// With no state change for this long while the effort has `do` lines, the effort is stalled.
pub(super) const STALL_AFTER: i64 = 30 * 60;

/// Send one stall alarm for each stall: `stall_alarm` of `@effort` holds the time of the last
/// state change that was reported. It is recorded before the send, so two runs send it once.
pub(super) fn stall(e: &Effort, lines: &[(String, String)], now: DateTime<Utc>) -> Result<()> {
    let Some((changed, summary)) = stalled(e.dir, lines, now.timestamp())? else {
        return Ok(());
    };
    let settings = e.install.config.settings();
    if e.km["run"]["effort"]["paused"] == "yes" || (quiet(settings, now) && !urgent(&summary)) {
        return Ok(());
    }
    {
        let guard = state::PlanLock::acquire(e.dir, None)?;
        let mut km = state::load_keymap(e.dir)?;
        let row = &mut km["run"]["effort"];
        if row["stall_alarm"] == changed.as_str() {
            return Ok(());
        }
        row["stall_alarm"] = json!(changed);
        guard.save_keymap(&km)?;
    }
    eprintln!("warn stall: {summary}");
    let title = format!("work-graph: {} is stalled", text(&e.plan["effort"]["name"]));
    let key = format!(
        "wg-stall-{}",
        signature(&format!("{}{changed}", e.dir.display()))
    );
    let mut channels = settings["notify"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"] != "page")
        .peekable();
    // A page channel gets a notice on the first issue that a `do` line names.
    let issue = lines
        .iter()
        .filter(|(l, _)| l == "do")
        .flat_map(|(_, t)| t.split_whitespace())
        .map(|w| w.trim_end_matches([':', ',']))
        .find(|w| IDENTIFIER.is_match(w))
        .map(str::to_owned);
    // Each channel that can take the alarm; one that took it is the one report of this stall.
    let some = channels.peek().is_some()
        || issue.is_some()
            && settings["notify"]
                .as_array()
                .is_some_and(|c| c.iter().any(|c| c["type"] == "page"));
    let mut sent = channels.peek().is_some() && broadcast(e, channels, &title, &summary, &key);
    if let Some(issue) = issue {
        let entries = Entries::from([(key.clone(), (summary.clone(), issue, "wait"))]);
        for c in settings["notify"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["type"] == "page")
        {
            let deadline = Instant::now() + Duration::from_secs(5);
            match page_notices(e, c, std::slice::from_ref(&key), &entries, deadline, &mut 0) {
                Ok(()) => sent = true,
                Err(err) => eprintln!("warn notify: page: {err}"),
            }
        }
    }
    // No channel took it: a later run tries again. With no channel at all, the warning line above
    // is the one report.
    if some && !sent {
        save_fields(e.dir, &[("stall_alarm", Value::Null)])?;
    }
    Ok(())
}

/// The last state change and the alarm text, when the effort has `do` lines and no state change
/// for [`STALL_AFTER`].
pub(super) fn stalled(
    dir: &Path,
    lines: &[(String, String)],
    now: i64,
) -> Result<Option<(String, String)>> {
    let todo = lines
        .iter()
        .filter(|(l, _)| l == "do")
        .map(|(_, t)| t.as_str())
        .collect::<Vec<_>>();
    if todo.is_empty() {
        return Ok(None);
    }
    let Some(last) = super::findings::last_change(dir)? else {
        return Ok(None);
    };
    let idle = now - last;
    if idle < STALL_AFTER {
        return Ok(None);
    }
    let changed = DateTime::from_timestamp(last, 0)
        .ok_or("invalid journal time")?
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    Ok(Some((
        changed,
        format!(
            "no state change for {} while {} line(s) wait for the coordinator; first: {}",
            super::precheck::duration(idle),
            todo.len(),
            todo[0].chars().take(200).collect::<String>()
        ),
    )))
}

pub(super) fn health(e: &Effort, value: &str, faults: &BTreeMap<String, Value>, url: &str) {
    let title = format!("work-graph: {} is {value}", text(&e.plan["effort"]["name"]));
    let mut body = faults
        .iter()
        .filter(|(_, f)| f["level"].is_string())
        .take(10)
        .map(|(id, f)| {
            format!(
                "{} {id}: {}",
                text(&f["level"]),
                text(&f["text"]).chars().take(200).collect::<String>()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    if !url.is_empty() {
        body += &format!("\n{url}");
    }
    let key = format!("wg-health-{}", signature(&body));
    let channels = e.install.config.settings()["notify"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"] != "page" && !reminders_only(c));
    broadcast(e, channels, &title, &body, &key);
}

pub(super) fn agent_notices(
    e: &Effort,
    entries: BTreeMap<String, String>,
    state: &mut Value,
) -> Result<()> {
    let Some(channels) = e.install.config.settings()["notify"]
        .as_array()
        .filter(|v| !v.is_empty())
    else {
        return Ok(());
    };
    let key = format!("{}/{}", e.scope()?, e.project()?);
    if entries.is_empty() && state.get(&key).is_none() {
        return Ok(());
    }
    let record = &mut state[&key];
    let deadline = Instant::now() + Duration::from_secs(5);
    let now = Utc::now();
    for (i, c) in channels
        .iter()
        .enumerate()
        .filter(|(_, c)| c["type"] != "page" && !reminders_only(c))
    {
        let i = i.to_string();
        let mut sent = record["sent"][&i]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| entries.contains_key(*id))
            .map(String::from)
            .collect::<BTreeSet<_>>();
        let new = entries
            .keys()
            .filter(|id| !sent.contains(*id))
            .cloned()
            .collect::<Vec<_>>();
        let recent = record["failed"][&i]
            .as_str()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|t| now.timestamp() - t.timestamp() < 300);
        if !new.is_empty() && !recent {
            let title = format!(
                "work-graph: {} agent(s) wait on {} in {}",
                new.len(),
                text(&e.install.config.settings()["human"]),
                text(&e.plan["effort"]["name"])
            );
            let body = new
                .iter()
                .map(|id| entries[id].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            match send(
                c,
                &title,
                &body,
                &publish::url(e)?,
                &format!("wg-agents-{}", signature(&body)),
                deadline
                    .checked_duration_since(Instant::now())
                    .ok_or("no time left")?,
            ) {
                Ok(()) => {
                    sent.extend(new);
                    if let Some(f) = record["failed"].as_object_mut() {
                        f.remove(&i);
                    }
                }
                Err(err) => {
                    record["failed"][&i] = json!(now.format("%Y-%m-%dT%H:%M:%SZ").to_string());
                    eprintln!("warn notify: {}: {err}", text(&c["type"]));
                }
            }
        }
        record["sent"][&i] = json!(sent);
    }
    if entries.is_empty()
        && record["failed"].as_object().is_none_or(|m| m.is_empty())
        && record["sent"]
            .as_object()
            .into_iter()
            .flatten()
            .all(|(_, ids)| ids.as_array().is_none_or(Vec::is_empty))
    {
        state
            .as_object_mut()
            .ok_or("invalid agents state")?
            .remove(&key);
    }
    Ok(())
}
