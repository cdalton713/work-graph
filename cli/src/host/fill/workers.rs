use super::{
    mailbox::{self, FIRST_PROMPT, JobState, Kind, Mailbox, Unsettled, Worker, canonical},
    nudge,
};
use crate::{
    host::{self, Context, FollowUp, Host, StartKind, StartRequest},
    jobs::lifecycle::field,
};
use chrono::Utc;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

pub(in crate::host) fn start(
    host: &(impl Host + ?Sized),
    ctx: &Context<'_>,
    key: &str,
    request: &StartRequest<'_>,
) -> Result<u8> {
    let command = match request.kind {
        StartKind::Dispatch => "dispatch",
        StartKind::Claim => "claim",
        StartKind::Review { prefix, .. } => return start_review(host, ctx, request, prefix),
    };
    let row = request.row;
    if (row["fresh_worker"] == true && row["mail_start"].is_null()
        || row["step"] == "restart-agent")
        && restart_if_dead(host, ctx, key, command, row, Some(request.spec))?
    {
        return Ok(0);
    }
    let dir = canonical(Path::new(field(row, "path")?))?;
    let effort = canonical(ctx.dir)?;
    let agent = field(row, "agent")?;
    let saved = row["mail_start"].as_str();
    let dispatch = saved.map_or_else(|| host.agent_name("worker", key), str::to_owned);
    let mut step = row["step"].as_str().unwrap_or_default();

    if saved.is_none() || !matches!(step, "trust" | "setup" | "agent") {
        if saved.is_none() && row["fresh_worker"] == true && row["binding"]["pane"].is_string() {
            host.stop_worker(&row["binding"])
                .into_result()
                .map_err(|e| e.to_string())?;
        }
        ctx.change(key, command, |row| {
            row["mail_start"] = json!(dispatch);
            row["dispatch"] = json!(dispatch);
            row["mail_job"] = json!(dispatch);
            row["step"] = json!("stage");
            Ok(())
        })?;
        let worker = Worker {
            version: 1,
            host: host.name().into(),
            effort: effort.clone(),
            node: key.into(),
            dispatch: dispatch.clone(),
            job: None,
        };
        crate::workflow::settings::safe_target(&dir, ".wg/").map_err(|e| e.to_string())?;
        stage(&dir, &worker, request.spec)?;
        let binding = host.mail_binding(row, &dispatch)?;
        ctx.change(key, command, |row| {
            row["binding"] = binding;
            row["step"] = json!("trust");
            Ok(())
        })?;
        step = "trust";
    }
    if host.name() == "herdr"
        && saved.is_some()
        && step == "agent"
        && recover_start(ctx, key, command, row)?
    {
        return Ok(0);
    }
    if step == "trust" {
        host.trust_worker(agent, &dir)?;
        set_step(ctx, key, command, "setup")?;
        step = "setup";
    }
    if step == "setup" {
        if matches!(request.kind, StartKind::Dispatch) {
            host.setup_worker(&dir, &dispatch)?;
        }
        Mailbox::at(&dir).record_nudge(Utc::now().timestamp())?;
        set_step(ctx, key, command, "agent")?;
    }

    let km = ctx.km()?;
    let row = &km["run"]["nodes"][key];
    let binding = start_agent(host, row["binding"].clone(), row, &dir, request.title)?;
    settle_start(ctx, key, command, &dispatch, Some(binding), None)?;
    Ok(0)
}

fn start_review(
    host: &(impl Host + ?Sized),
    ctx: &Context<'_>,
    request: &StartRequest<'_>,
    prefix: &str,
) -> Result<u8> {
    use crate::jobs::launch::{JobRow, record_review_start};

    let row = request.row;
    if row["step"] != "spec" {
        return Err("reconcile the reviewer start on its original host".into());
    }
    let dispatch = row["mail_start"]
        .as_str()
        .map_or_else(|| host.agent_name("reviewer", ""), str::to_owned);
    let effort = canonical(ctx.dir)?;
    let path = crate::state::files_for_write(&effort)
        .map_err(|e| e.to_string())?
        .join("reviewers")
        .join(&dispatch);
    JobRow::Effort(prefix).change(ctx, "plan-review", |row| {
        row["mail_start"] = json!(dispatch);
        row["start_host"] = json!(host.name());
        Ok(())
    })?;
    std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    stage(
        &path,
        &Worker {
            version: 1,
            host: host.name().into(),
            effort: effort.clone(),
            node: "@reviewer".into(),
            dispatch: dispatch.clone(),
            job: None,
        },
        request.spec,
    )?;
    let binding = host.mail_binding(&json!({"path":effort}), &dispatch)?;
    host.trust_worker(field(row, "agent")?, &path)?;
    start_agent_with_prompt(
        host,
        binding,
        row,
        &path,
        request.title,
        &format!("WG-PLAN-REVIEW\n{FIRST_PROMPT}"),
    )?;
    record_review_start(ctx, prefix, &dispatch)?;
    Ok(0)
}

fn set_step(ctx: &Context<'_>, key: &str, command: &str, step: &str) -> Result<()> {
    ctx.change(key, command, |row| {
        row["step"] = step.into();
        Ok(())
    })
}

pub(in crate::host) fn stage(dir: &Path, worker: &Worker, spec: &Path) -> Result<()> {
    let mailbox = Mailbox::at(dir);
    let _lock = mailbox.lock()?;
    if !Worker::at(dir)?.is_some_and(|w| w.dispatch == worker.dispatch) {
        worker.save(dir)?;
    }
    let job = mailbox::write_job(dir, spec, &worker.dispatch, &worker.dispatch, Kind::Job)?;
    mailbox.receive(&job)
}

pub(in crate::host) fn start_agent(
    host: &(impl Host + ?Sized),
    binding: Value,
    row: &Value,
    dir: &Path,
    title: &str,
) -> Result<Value> {
    start_agent_with_prompt(host, binding, row, dir, title, FIRST_PROMPT)
}

fn start_agent_with_prompt(
    host: &(impl Host + ?Sized),
    mut binding: Value,
    row: &Value,
    dir: &Path,
    title: &str,
    prompt: &str,
) -> Result<Value> {
    configure_start(&mut binding, row, dir, title, prompt)?;
    let result = host
        .start_agent(&binding)
        .into_result()
        .map_err(|e| e.to_string())?;
    if !result.is_object() {
        return Err(format!("{} gave no worker binding", host.name()));
    }
    Ok(result)
}

pub(super) fn configure_start(
    binding: &mut Value,
    row: &Value,
    dir: &Path,
    title: &str,
    prompt: &str,
) -> Result<()> {
    let agent = field(row, "agent")?;
    let mut args = Vec::<String>::new();
    if let Some(model) = row["model"].as_str() {
        args.extend(["--model".into(), model.into()]);
    }
    if let Some(effort) = row["effort"].as_str() {
        if agent == "codex" {
            args.extend(["-c".into(), format!("model_reasoning_effort={effort}")]);
        } else {
            args.extend(["--effort".into(), effort.into()]);
        }
    }
    binding["path"] = json!(dir);
    binding["agent"] = json!(agent);
    binding["title"] = json!(title);
    binding["args"] = json!(args);
    binding["prompt"] = json!(prompt);
    Ok(())
}

fn settle_start(
    ctx: &Context<'_>,
    key: &str,
    command: &str,
    dispatch: &str,
    binding: Option<Value>,
    recovered_job: Option<&str>,
) -> Result<()> {
    ctx.change(key, command, |row| {
        if row["dispatch"] != dispatch {
            return Err("dispatch changed".into());
        }
        if let Some(binding) = binding {
            row["binding"] = binding;
        }
        if let Some(job) = recovered_job {
            row["mail_job"] = json!(job);
            row.as_object_mut().unwrap().remove("restart_spec");
        }
        row["state"] = json!("running");
        row["step"] = json!("receipt");
        row["started_at"] = json!(Utc::now().to_rfc3339());
        row.as_object_mut().unwrap().remove("fresh_worker");
        Ok(())
    })?;
    finish_receipt(ctx, key, command)
}

pub(crate) fn finish_receipt(ctx: &Context<'_>, key: &str, command: &str) -> Result<()> {
    let km = ctx.km()?;
    let row = &km["run"]["nodes"][key];
    let dispatch = field(row, "dispatch")?;
    let id = field(&km["nodes"][key], "id")?;
    let path = field(row, "path")?;
    let job = field(row, "job")?;
    let marker_id = row["mail_claim"]
        .as_str()
        .or(mailbox::current_job(row).map(|job| job.id))
        .ok_or("the run row names no job")?;
    ctx.mail_comment(
        id,
        &format!("Claimed: dispatch {dispatch}, worktree {path}, job {job}"),
        marker_id,
    )?;
    // Before the last step, so that a retry of the receipt also repeats this.
    if let Some(mail) = row["mail_claim"].as_str() {
        Mailbox::at(ctx.dir).finish_claim(mail)?;
    }
    set_step(ctx, key, command, "receipt-done")?;
    ctx.refresh_card(key);
    println!("started {key} dispatch={dispatch} job={job}");
    Ok(())
}

pub(in crate::host) fn follow_up(
    host: &(impl Host + ?Sized),
    ctx: &Context<'_>,
    key: &str,
    request: &FollowUp<'_>,
) -> Result<u8> {
    if restart_if_dead(host, ctx, key, "claim", request.row, Some(request.spec))? {
        return Ok(0);
    }
    queue_follow_up(host, ctx, key, request.dispatch, request.spec)?;
    settle_start(ctx, key, "claim", request.dispatch, None, None)?;
    Ok(0)
}

pub(crate) fn resume_herdr_worker(
    ctx: &Context<'_>,
    key: &str,
    command: &str,
    row: &Value,
) -> Result<bool> {
    let pending = mailbox::current_job(row).is_some_and(|job| job.state == JobState::Pending);
    if row["host"] != "herdr" || !(row["state"] == "running" || pending) {
        return Ok(false);
    }
    // The first job of a worker has no earlier agent to replace: the start repeats itself.
    if pending && row["mail_pending"].is_null() {
        let Some(done) = unsettled(ctx, row)? else {
            return Ok(false);
        };
        if command == "dispatch" {
            ctx.lease(&ctx.km()?, key)?;
        }
        return record_finished(ctx, key, command, row, &done);
    }
    let recovered = restart_if_dead(host::for_caller(), ctx, key, command, row, None)?;
    if !recovered && command == "dispatch" && row["step"] == "receipt" {
        ctx.lease(&ctx.km()?, key)?;
        finish_receipt(ctx, key, command)?;
        return Ok(true);
    }
    Ok(recovered)
}

/// The result of the current job that `wg done` has not settled.
fn unsettled(ctx: &Context<'_>, row: &Value) -> Result<Option<Unsettled>> {
    mailbox::unsettled_completion(ctx.dir, row)
}

/// A finished job never starts again. Record what an interrupted command left open, so that
/// `wg done` can settle the result. False: nothing is open.
fn record_finished(
    ctx: &Context<'_>,
    key: &str,
    command: &str,
    row: &Value,
    done: &Unsettled,
) -> Result<bool> {
    if done.pending {
        let binding = if matches!(row["step"].as_str(), Some("agent" | "restart-agent")) {
            host::herdr_worker_restarted(row, &done.job, true).unwrap_or_else(|error| {
                eprintln!("warn {key}: the pane of the finished job is not verified: {error}");
                None
            })
        } else {
            None
        };
        let dispatch = field(row, "dispatch")?;
        settle_start(ctx, key, command, dispatch, binding, Some(&done.job))?;
    } else if row["step"] == "receipt" {
        finish_receipt(ctx, key, command)?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

/// Adopt the first job of a worker when an interrupted start left its agent running, or when
/// that agent finished the job.
fn recover_start(ctx: &Context<'_>, key: &str, command: &str, row: &Value) -> Result<bool> {
    let finished = || -> Result<bool> {
        unsettled(ctx, row)?.map_or(Ok(false), |done| {
            record_finished(ctx, key, command, row, &done)
        })
    };
    if finished()? {
        return Ok(true);
    }
    let live = host::herdr_worker_restarted(row, field(row, "dispatch")?, false)?;
    // The worker can finish between the first check and its exit.
    if finished()? {
        return Ok(true);
    }
    let Some(binding) = live else {
        return Ok(false);
    };
    settle_start(
        ctx,
        key,
        command,
        field(row, "dispatch")?,
        Some(binding),
        None,
    )?;
    Ok(true)
}

fn restart_if_dead(
    host: &(impl Host + ?Sized),
    ctx: &Context<'_>,
    key: &str,
    command: &str,
    row: &Value,
    spec: Option<&Path>,
) -> Result<bool> {
    if host.name() != "herdr" || !row["binding"].is_object() {
        return Ok(false);
    }
    let retry = row["step"] == "restart-agent";
    let current = || {
        mailbox::current_job(row)
            .map(|job| job.id)
            .ok_or("the run row names no job")
    };
    let dispatch = field(row, "dispatch")?;
    let lease = || match (command, spec) {
        ("dispatch", None) => ctx.lease(&ctx.km()?, key),
        _ => Ok(()),
    };
    if let Some(done) = unsettled(ctx, row)? {
        lease()?;
        if record_finished(ctx, key, command, row, &done)? {
            return Ok(true);
        }
    }
    let restarted = if retry {
        host::herdr_worker_restarted(row, current()?, false)?
    } else if host::herdr_worker_live(row)? {
        return Ok(false);
    } else {
        None
    };
    let effort = canonical(ctx.dir)?;
    let dir = canonical(Path::new(field(row, "path")?))?;
    crate::workflow::settings::safe_target(&dir, ".wg/").map_err(|error| error.to_string())?;
    let inbox = Mailbox::at(&dir);
    let reserve = || -> Result<(String, PathBuf)> {
        // A starting row without a reservation still names the job before this one.
        let replay = mailbox::current_job(row)
            .filter(|job| job.state == JobState::Pending || row["state"] == "running")
            .map(|job| job.id);
        // Keep unread mail idempotent. Reissue read mail under a new job ID so
        // the replacement can read it and a late result cannot settle it.
        let id = match replay {
            Some(id) if !inbox.sent_or_queued(&format!("r-{id}"))? => id.to_owned(),
            _ => mailbox::random_id(),
        };
        let source = match spec {
            Some(path) => path.to_path_buf(),
            None => {
                let job = replay.ok_or("no saved job to restart")?;
                let saved = dir.join(".wg/specs").join(format!("{job}.md"));
                if saved.is_file() {
                    saved
                } else {
                    let kind = field(row, "job")?;
                    crate::state::files(&effort)
                        .join("specs")
                        .join(format!("{key}-{kind}.md"))
                }
            }
        };
        if !source.is_file() {
            return Err(format!(
                "the saved job spec is missing: {}",
                source.display()
            ));
        }
        ctx.change(key, command, |row| {
            row["state"] = json!("starting");
            row["step"] = json!("restart-agent");
            row["mail_pending"] = json!(id);
            row["restart_spec"] = json!(source);
            Ok(())
        })?;
        Ok((id, source))
    };
    lease()?;
    // The worker can finish between the first check and its exit. It writes its result under
    // this lock, so none can arrive between the second check and the new job ID.
    let lock = inbox.lock()?;
    if let Some(done) = unsettled(ctx, row)? {
        drop(lock);
        return if record_finished(ctx, key, command, row, &done)? {
            Ok(true)
        } else {
            Err(format!(
                "the worker of {key} sent worker_done --mail {} before it exited: run wg next, then wg done for it",
                done.id
            ))
        };
    }
    let (id, spec) = if retry {
        (current()?.to_owned(), field(row, "restart_spec")?.into())
    } else {
        reserve()?
    };
    bound_worker(host, &dir, &effort, key, dispatch)?;
    let message = mailbox::write_job(&dir, &spec, &id, dispatch, Kind::Job)?;
    inbox.receive(&message)?;
    inbox.record_nudge(Utc::now().timestamp())?;
    drop(lock);
    if let Some(binding) = restarted {
        settle_start(ctx, key, command, dispatch, Some(binding), Some(&id))?;
        return Ok(true);
    }
    let entry = &ctx.km()?["nodes"][key];
    let title = format!(
        "{}: {}",
        field(entry, "identifier")?,
        field(ctx.node(key)?, "title")?
    );
    let mut binding = row["binding"].clone();
    binding["restart_job"] = json!(id);
    let binding = start_agent(host, binding, row, &dir, &title)?;
    settle_start(ctx, key, command, dispatch, Some(binding), Some(&id))?;
    Ok(true)
}

fn bound_worker(
    host: &(impl Host + ?Sized),
    dir: &Path,
    effort: &Path,
    key: &str,
    dispatch: &str,
) -> Result<()> {
    let worker = Worker::at(dir)?.ok_or("the worktree has no worker file")?;
    if worker.dispatch != dispatch
        || worker.host != host.name()
        || worker.node != key
        || worker.effort != effort
    {
        return Err("the worker file does not match the run row".into());
    }
    Ok(())
}

fn queue_follow_up(
    host: &(impl Host + ?Sized),
    ctx: &Context<'_>,
    key: &str,
    dispatch: &str,
    spec: &Path,
) -> Result<String> {
    let effort = canonical(ctx.dir)?;
    let km = ctx.km()?;
    let row = &km["run"]["nodes"][key];
    let dir = canonical(Path::new(field(row, "path")?))?;
    let reserved = mailbox::current_job(row).filter(|job| job.state == JobState::Pending);
    let id = if let Some(job) = reserved {
        job.id.to_owned()
    } else {
        let id = mailbox::random_id();
        // Reserve the ID before the outbox write. A retry uses it even when the
        // sender already moved the file to sent/ before the row was updated.
        ctx.change(key, "claim", |row| {
            row["mail_pending"] = json!(id);
            Ok(())
        })?;
        id
    };
    let coordinator = Mailbox::at(&effort);
    {
        let _lock = coordinator.lock()?;
        bound_worker(host, &dir, &effort, key, dispatch)?;
        let message = mailbox::write_job(&dir, spec, &id, dispatch, Kind::FollowUp)?;
        coordinator.enqueue(&message)?;
    }
    ctx.change(key, "claim", |row| {
        row["mail_job"] = json!(id);
        Ok(())
    })?;
    Ok(id)
}

pub(crate) fn send_follow_up(dir: &Path, key: &str, subject: &str, body: &Path) -> Result<()> {
    let install = crate::linear::Installation::load()?;
    let plan = install.config.load_plan(dir).map_err(|e| e.to_string())?;
    let ctx = Context {
        dir,
        install: &install,
        plan: &plan,
    };
    ctx.node(key)?;
    let km = ctx.km()?;
    let row = &km["run"]["nodes"][key];
    let host = host::for_caller();
    if row["host"] != host.name() {
        return Err(format!("{key}: no worker of this host"));
    }
    let dispatch = field(row, "dispatch")?;
    let pending = row["step"] == "mail-send" && row["state"] == "starting";
    if !pending
        && matches!(
            row["state"].as_str(),
            Some("creating" | "starting" | "running")
        )
    {
        return Err(format!(
            "{key}: settle the current job before sending a follow-up"
        ));
    }
    let body = std::fs::read_to_string(body).map_err(|e| e.to_string())?;
    if body.trim().is_empty() || subject.trim().is_empty() {
        return Err("follow-up subject and body are required".into());
    }
    let mut spec = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    use std::io::Write;
    writeln!(spec, "# {subject}\n\n{body}").map_err(|e| e.to_string())?;
    if !pending {
        ctx.change(key, "claim", |r| {
            r["step"] = json!("mail-send");
            r["state"] = json!("starting");
            for field in ["mail_start", "mail_pending"] {
                r.as_object_mut().unwrap().remove(field);
            }
            Ok(())
        })?;
    }
    let id = queue_follow_up(host, &ctx, key, dispatch, spec.path())?;
    ctx.change(key, "claim", |row| {
        row["state"] = json!("running");
        row.as_object_mut().unwrap().remove("step");
        Ok(())
    })?;
    println!("Queued follow-up {id}");
    Ok(())
}

pub(crate) fn watch_mail(host: &dyn Host, effort: &Path, km: &Value) -> Result<()> {
    let effort = canonical(effort)?;
    mailbox::deliver_pending(&effort, km, host.name())?;
    let now = Utc::now().timestamp();
    for (store, _, row) in host::rows(km) {
        if store == host.name()
            && let (Some(path), Some(dispatch)) = (row["path"].as_str(), row["dispatch"].as_str())
            && row["binding"].is_object()
        {
            nudge::nudge(
                host,
                &effort,
                nudge::Target::Worker(Path::new(path), dispatch),
                &row["binding"],
                now,
            )?;
        }
    }
    Ok(())
}

pub(crate) fn wake_coordinator_for_mail(worker: &Worker) {
    let effort = &worker.effort;
    if !effort.join(".wg/keymap.json").is_file() {
        return;
    }
    let result = (|| -> Result<()> {
        let km = crate::state::load_keymap(effort).map_err(|e| e.to_string())?;
        mailbox::deliver_pending(effort, &km, &worker.host)?;
        let host = host::for_row(&json!({"host":worker.host})).ok_or("unknown worker host")?;
        if let Some(binding) = host
            .mail_coordinator(effort)
            .into_result()
            .map_err(|e| e.to_string())?
        {
            nudge::nudge(
                host,
                effort,
                nudge::Target::Coordinator,
                &binding,
                Utc::now().timestamp(),
            )?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        eprintln!("warn mail: {error}");
    }
}
