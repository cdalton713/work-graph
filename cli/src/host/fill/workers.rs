use super::{
    mailbox::{self, FIRST_PROMPT, JobState, Kind, Mailbox, Unsettled, Worker, canonical},
    nudge, remote,
};
use crate::{
    host::{self, Context, FollowUp, Host, StartKind, StartRequest, WorkerState},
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
    if host.name() == "herdr"
        && row["mail_start"].is_string()
        && row["step"] == "agent"
        && recover_start(ctx, key, command, row)?
    {
        return Ok(0);
    }
    if let Some(machine) = remote::of(ctx, row)? {
        return start_remote(host, ctx, key, command, request, &machine);
    }
    let dir = canonical(Path::new(field(row, "path")?))?;
    let effort = canonical(ctx.dir)?;
    let agent = field(row, "agent")?;
    let saved = row["mail_start"].as_str();
    let dispatch = saved.map_or_else(|| host.agent_name("worker", key), str::to_owned);
    let mut step = row["step"].as_str().unwrap_or_default();
    let mut reserved = row.clone();
    let next = |reserved: &Value, step: &str| {
        ctx.change_reserved(key, command, reserved, |row| row["step"] = json!(step))
    };

    if saved.is_none() || !matches!(step, "trust" | "setup" | "agent") {
        reserved = reserve_start(host, ctx, key, command, row, &dispatch, "stage")?;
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
        reserved = ctx.change_reserved(key, command, &reserved, |row| {
            row["binding"] = binding;
            row["step"] = json!("trust");
        })?;
        step = "trust";
    }
    if step == "trust" {
        host.trust_worker(agent, &dir)?;
        reserved = next(&reserved, "setup")?;
        step = "setup";
    }
    if step == "setup" {
        if matches!(request.kind, StartKind::Dispatch) {
            host.setup_worker(&dir, &dispatch)?;
        }
        Mailbox::at(&dir).record_nudge(Utc::now().timestamp())?;
        reserved = next(&reserved, "agent")?;
    }

    let binding = reserved["binding"].clone();
    let binding = start_agent(host, binding, &reserved, &dir, request.title)?;
    settle_start(ctx, key, command, &reserved, Some(binding), None)?;
    Ok(0)
}

/// Stop the worker of a run row. This is an error until the worker certainly ended.
pub(crate) fn stop_worker(host: &(impl Host + ?Sized), row: &Value) -> Result<()> {
    match host.worker_binding(row)? {
        Some(binding) => host
            .stop_worker(&binding)
            .into_result()
            .map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

/// Stop the worker that this start replaces, and save the ID of the new one before any effect.
fn reserve_start(
    host: &(impl Host + ?Sized),
    ctx: &Context<'_>,
    key: &str,
    command: &str,
    row: &Value,
    dispatch: &str,
    step: &str,
) -> Result<Value> {
    if row["mail_start"].is_null()
        && row["fresh_worker"] == true
        && row["binding"]["agent_name"].is_string()
    {
        stop_worker(host, row).map_err(|error| format!("{key}: {error}"))?;
    }
    ctx.change_reserved(key, command, row, |row| {
        row["mail_start"] = json!(dispatch);
        row["dispatch"] = json!(dispatch);
        row["mail_job"] = json!(dispatch);
        row["step"] = json!(step);
    })
}

/// Start a worker on another machine. One command there does the checkout, setup, trust, and
/// mail steps, and it can run again after a lost reply. Then herdr opens the agent there.
fn start_remote(
    host: &(impl Host + ?Sized),
    ctx: &Context<'_>,
    key: &str,
    command: &str,
    request: &StartRequest<'_>,
    machine: &crate::state::HerdrMachine,
) -> Result<u8> {
    let saved = request.row["mail_start"].as_str();
    let dispatch = saved.map_or_else(|| host.agent_name("worker", key), str::to_owned);
    let step = saved.and(request.row["step"].as_str());
    let mut row = request.row.clone();
    if !matches!(step, Some("workspace" | "agent")) {
        // An update can come after the admission. Nothing stops or starts with another version.
        ctx.unlocked(key, &row, || remote::check_version(machine, false))?
            .map_err(|failure| format!("machine {}: {failure}", machine.label))?;
        Mailbox::at(&canonical(ctx.dir)?).save_spec(&dispatch, request.spec)?;
        row = reserve_start(host, ctx, key, command, &row, &dispatch, "prepare")?;
        let setup = matches!(request.kind, StartKind::Dispatch);
        let receipt = remote::prepare(ctx, key, machine, &row, request.spec, host.name(), setup)?;
        // The other machine resolved the links in its path.
        row = ctx.change_reserved(key, command, &row, |row| {
            row["path"] = json!(receipt.path);
            row["step"] = json!("workspace");
        })?;
    }
    if step != Some("agent") {
        let binding = host.mail_binding(&row, &dispatch)?;
        remote::record_nudge(&canonical(ctx.dir)?, &dispatch)?;
        row = ctx.change_reserved(key, command, &row, |row| {
            row["binding"] = binding;
            row["step"] = json!("agent");
        })?;
    }
    let mut binding = row["binding"].clone();
    binding["ssh_alias"] = json!(machine.ssh);
    let path = Path::new(field(&row, "path")?);
    let binding = start_agent(host, binding, &row, path, request.title)?;
    settle_start(ctx, key, command, &row, Some(binding), None)?;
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
    reserved: &Value,
    binding: Option<Value>,
    recovered_job: Option<&str>,
) -> Result<()> {
    ctx.change_reserved(key, command, reserved, |row| {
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
    })?;
    finish_receipt(ctx, key, command)
}

pub(crate) fn finish_receipt(ctx: &Context<'_>, key: &str, command: &str) -> Result<()> {
    let km = ctx.km()?;
    let row = &km["run"]["nodes"][key];
    let dispatch = field(row, "dispatch")?;
    let id = field(&km["nodes"][key], "id")?;
    let path = match remote::label(row) {
        Some(machine) => format!("{machine}:{}", field(row, "path")?),
        None => field(row, "path")?.to_owned(),
    };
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
    let reserved = queue_follow_up(host, ctx, key, request.row, request.spec)?;
    settle_start(ctx, key, "claim", &reserved, None, None)?;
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
        // Before this step, no agent exists that can finish the job.
        if row["step"] != "agent" {
            return Ok(false);
        }
        let Some(done) = unsettled(ctx, key, row)? else {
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

/// The result of the current job that `wg done` has not settled. It can wait in the outbox on
/// another machine: without the answer of that machine, no decision is safe.
fn unsettled(ctx: &Context<'_>, key: &str, row: &Value) -> Result<Option<Unsettled>> {
    let found = mailbox::unsettled_completion(ctx.dir, row)?;
    if found.is_none()
        && let Some(machine) = remote::of(ctx, row)?
        && let Some(route) = remote::Route::new(&canonical(ctx.dir)?, row)
    {
        let failures = ctx
            .unlocked(key, row, || remote::exchange(&machine, &[route]))?
            .map_err(|failure| format!("machine {}: {failure}", machine.label))?;
        if let Some(failure) = failures.into_values().next() {
            return Err(format!("machine {}: {failure}", machine.label));
        }
        return mailbox::unsettled_completion(ctx.dir, row);
    }
    Ok(found)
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
        settle_start(ctx, key, command, row, binding, Some(&done.job))?;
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
        unsettled(ctx, key, row)?.map_or(Ok(false), |done| {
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
    host::herdr_worker_first_prompt(&binding, FIRST_PROMPT)?;
    settle_start(ctx, key, command, row, Some(binding), None)?;
    Ok(true)
}

/// Whether the worker goes on. A row of an older release gets the identity of its worker.
fn worker_live(ctx: &Context<'_>, key: &str, command: &str, row: &Value) -> Result<bool> {
    match host::herdr_worker_state(row)? {
        WorkerState::Running(identity) => {
            if let Some(identity) = identity {
                ctx.change_reserved(key, command, row, |row| {
                    row["binding"]["identity"] = identity;
                })?;
            }
            Ok(true)
        }
        WorkerState::Unknown(reason) => Err(format!("{key}: {reason}")),
        WorkerState::Exited => Ok(false),
    }
}

/// Call this before a claim changes the row: the agent kind there can identify a worker of an
/// older release only until then.
pub(crate) fn check_older_worker(ctx: &Context<'_>, key: &str, row: &Value) -> Result<()> {
    if row["host"] == "herdr"
        && row["binding"]["agent_name"].is_string()
        && row["binding"]["identity"].is_null()
    {
        worker_live(ctx, key, "claim", row)?;
    }
    Ok(())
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
    let effort = canonical(ctx.dir)?;
    let machine = remote::of(ctx, row)?;
    let lease = || match (command, spec) {
        ("dispatch", None) => ctx.lease(&ctx.km()?, key),
        _ => Ok(()),
    };
    if let Some(done) = unsettled(ctx, key, row)? {
        lease()?;
        if record_finished(ctx, key, command, row, &done)? {
            return Ok(true);
        }
    }
    let restarted = if retry {
        host::herdr_worker_restarted(row, current()?, false)?
    } else if worker_live(ctx, key, command, row)? {
        return Ok(false);
    } else {
        None
    };
    let dir = Path::new(field(row, "path")?);
    let dir = match &machine {
        Some(_) => dir.to_path_buf(),
        None => canonical(dir)?,
    };
    if machine.is_none() {
        crate::workflow::settings::safe_target(&dir, ".wg/").map_err(|error| error.to_string())?;
    }
    let inbox = Mailbox::at(&dir);
    let coordinator = Mailbox::at(&effort);
    let was_read = |id: &str| {
        let receipt = format!("r-{id}");
        match &machine {
            Some(_) => coordinator.has_received(&receipt),
            None => inbox.sent_or_queued(&receipt),
        }
    };
    let reserve = || -> Result<(String, PathBuf, Value)> {
        // A starting row without a reservation still names the job before this one.
        let replay = mailbox::current_job(row)
            .filter(|job| job.state == JobState::Pending || row["state"] == "running")
            .map(|job| job.id);
        // Keep unread mail idempotent. Reissue read mail under a new job ID so
        // the replacement can read it and a late result cannot settle it.
        let id = match replay {
            Some(id) if !was_read(id)? => id.to_owned(),
            _ => mailbox::random_id(),
        };
        let source = match spec {
            Some(path) => path.to_path_buf(),
            None => {
                let job = replay.ok_or("no saved job to restart")?;
                // Only the spec that was saved with the ID of the job is certain.
                match coordinator.spec(job)? {
                    Some(saved) => saved,
                    // The worktree of a local worker also has it by that ID.
                    None if machine.is_none() => dir.join(".wg/specs").join(format!("{job}.md")),
                    None => return Err(format!("the saved job spec is missing: job {job}")),
                }
            }
        };
        let source = coordinator.save_spec(&id, &source)?;
        let reserved = ctx.change_reserved(key, command, row, |row| {
            row["state"] = json!("starting");
            row["step"] = json!("restart-agent");
            row["mail_pending"] = json!(id);
            row["restart_spec"] = json!(source);
        })?;
        Ok((id, source, reserved))
    };
    lease()?;
    // The worker can finish between the first check and its exit. It writes its result under
    // this lock, so none can arrive between the second check and the new job ID. The mailbox of
    // another machine has no lock here: a result that arrives after the check is superseded.
    let lock = machine.is_none().then(|| inbox.lock()).transpose()?;
    if let Some(done) = unsettled(ctx, key, row)? {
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
    let (id, spec, reserved) = if retry {
        let spec = field(row, "restart_spec")?.into();
        (current()?.to_owned(), spec, row.clone())
    } else {
        reserve()?
    };
    if let Some(machine) = &machine {
        let message = remote::job(ctx, key, row, &spec, &id, Kind::Job)?;
        let path = field(row, "path")?;
        ctx.unlocked(key, &reserved, || remote::deliver(machine, path, &message))??;
        remote::record_nudge(&effort, dispatch)?;
    } else {
        bound_worker(host, &dir, &effort, key, dispatch)?;
        let message = mailbox::write_job(&dir, &spec, &id, dispatch, Kind::Job)?;
        inbox.receive(&message)?;
        inbox.record_nudge(Utc::now().timestamp())?;
    }
    drop(lock);
    if let Some(binding) = restarted {
        host::herdr_worker_first_prompt(&binding, FIRST_PROMPT)?;
        settle_start(ctx, key, command, &reserved, Some(binding), Some(&id))?;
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
    if let Some(machine) = &machine {
        binding["ssh_alias"] = json!(machine.ssh);
    }
    let binding = start_agent(host, binding, row, &dir, &title)?;
    settle_start(ctx, key, command, &reserved, Some(binding), Some(&id))?;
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

/// Reserve the job and put it in the outbox. Return the row, which names the job.
fn queue_follow_up(
    host: &(impl Host + ?Sized),
    ctx: &Context<'_>,
    key: &str,
    row: &Value,
    spec: &Path,
) -> Result<Value> {
    let effort = canonical(ctx.dir)?;
    let dispatch = field(row, "dispatch")?;
    let mut saved = row.clone();
    let coordinator = Mailbox::at(&effort);
    let reserved = mailbox::current_job(row).filter(|job| job.state == JobState::Pending);
    let id = if let Some(job) = reserved {
        job.id.to_owned()
    } else {
        let id = mailbox::random_id();
        coordinator.save_spec(&id, spec)?;
        // Reserve the ID before the outbox write. A retry uses it even when the
        // sender already moved the file to sent/ before the row was updated.
        saved = ctx.change_reserved(key, "claim", row, |row| row["mail_pending"] = json!(id))?;
        id
    };
    let spec = &coordinator.save_spec(&id, spec)?;
    if remote::label(row).is_some() {
        // The sender imports it on the machine, with the files that the job needs there.
        let message = remote::job(ctx, key, row, spec, &id, Kind::FollowUp)?;
        let _lock = coordinator.lock()?;
        coordinator.enqueue(&message)?;
    } else {
        let dir = canonical(Path::new(field(row, "path")?))?;
        let _lock = coordinator.lock()?;
        bound_worker(host, &dir, &effort, key, dispatch)?;
        let message = mailbox::write_job(&dir, spec, &id, dispatch, Kind::FollowUp)?;
        coordinator.enqueue(&message)?;
    }
    ctx.change_reserved(key, "claim", &saved, |row| row["mail_job"] = json!(id))
}

pub(crate) fn send_follow_up(
    dir: &Path,
    key: &str,
    subject: &str,
    body: &Path,
    unconfirmed: bool,
) -> Result<()> {
    let install = crate::linear::Installation::load()?;
    let plan = install.config.load_plan(dir).map_err(|e| e.to_string())?;
    let ctx = Context::new(dir, &install, &plan);
    ctx.node(key)?;
    let stored = ctx.stored()?;
    let selected = host::selected_row(&stored, key);
    let (store, row) = selected;
    let host = host::for_caller();
    if store != host.name() {
        return Err(format!("{key}: no worker of this host"));
    }
    field(row, "dispatch")?;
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
        remote::check_new_work(&ctx, key, selected, unconfirmed)?;
        ctx.change(key, "claim", |r| {
            r["step"] = json!("mail-send");
            r["state"] = json!("starting");
            for field in ["mail_start", "mail_pending"] {
                r.as_object_mut().unwrap().remove(field);
            }
            Ok(())
        })?;
    }
    let row = &ctx.km()?["run"]["nodes"][key];
    let row = queue_follow_up(host, &ctx, key, row, spec.path())?;
    ctx.change(key, "claim", |row| {
        row["state"] = json!("running");
        row.as_object_mut().unwrap().remove("step");
        Ok(())
    })?;
    println!("Queued follow-up {}", field(&row, "mail_job")?);
    Ok(())
}

pub(crate) fn watch_mail(host: &dyn Host, effort: &Path, km: &Value) -> Result<()> {
    let effort = canonical(effort)?;
    mailbox::deliver_pending(&effort, km, host.name())?;
    let now = Utc::now().timestamp();
    for (store, _, row) in host::rows(km) {
        if store == host.name()
            && remote::placed(store, row).is_none()
            && let Some(path) = row["path"].as_str()
            && row["dispatch"].is_string()
            && row["binding"].is_object()
        {
            nudge::nudge(
                host,
                &effort,
                nudge::Target::Worker(Path::new(path), row),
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
                nudge::Target::Coordinator(&binding),
                Utc::now().timestamp(),
            )?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        eprintln!("warn mail: {error}");
    }
}
