use super::lifecycle::{Context, field, held, receipt, record};
use super::*;
use crate::host::{
    DispatchCommands, FollowUp, LaneCommands, StartKind, StartRequest, WorkerCommand, for_caller,
    remote,
};
use crate::state::{check_agent, merge_agent};
use serde_json::json;
use std::{fs, io::Write};

#[derive(clap::Args)]
pub(super) struct Agent {
    #[arg(long,value_parser=crate::host::AGENT_KINDS)]
    agent: Option<String>,
    #[arg(long)]
    model: Option<String>,
    #[arg(long)]
    effort: Option<String>,
}
impl Agent {
    /// The settings of a worker: the flags, then the run row of a node that has one, else the plan and the config.
    /// Only the result is checked, so a flag can replace a bad value of a lower level.
    fn settings(&self, ctx: &Context, row: &Value) -> Result<Value, String> {
        const FIELDS: [&str; 3] = ["agent", "model", "effort"];
        let present = |source: &Value| -> Value {
            FIELDS
                .iter()
                .filter_map(|f| source.get(*f).map(|v| (f.to_string(), v.clone())))
                .collect::<serde_json::Map<_, _>>()
                .into()
        };
        let mut settings = json!({"agent":"codex"});
        let mut flags = json!({"agent":self.agent,"model":self.model,"effort":self.effort});
        flags.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        let sources = if row["dispatch"].is_string() || row["agent"].is_string() {
            vec![present(row), flags]
        } else {
            vec![
                present(&ctx.install.config.settings()["agents"]["worker"]),
                present(&ctx.plan["effort"]["agents"]["worker"]),
                flags,
            ]
        };
        for source in sources {
            merge_agent(&mut settings, &source).map_err(|e| e.to_string())?;
        }
        check_agent("worker", &settings).map_err(|e| e.to_string())?;
        if !settings["agent"]
            .as_str()
            .is_some_and(|agent| crate::host::AGENT_KINDS.contains(&agent))
        {
            return Err("agents.worker.agent: must be claude or codex".into());
        }
        Ok(settings)
    }
}
/// The machine of a new worker: the flag, then the node, then the plan.
fn placement<'a>(ctx: &'a Context, node: &'a Value, flag: Option<&'a str>) -> Option<&'a str> {
    flag.or_else(|| node["agents"]["worker"]["machine"].as_str())
        .or_else(|| ctx.plan["effort"]["agents"]["worker"]["machine"].as_str())
}
fn caller(flag: &str, cmd: &str) -> Result<(), String> {
    if ["ORCA_AGENT_SESSION_ID", "ORCA_TERMINAL_HANDLE"]
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|s| !s.is_empty()))
    {
        Ok(())
    } else {
        Err(format!(
            "{flag} needs an Orca terminal (ORCA_AGENT_SESSION_ID or ORCA_TERMINAL_HANDLE is not set): run wg {cmd} without {flag} to print the commands"
        ))
    }
}
fn claim_label(ctx: &Context, issue: &Value, agent: &str) -> Result<(), String> {
    let name = format!("agent:{agent}");
    if let Some(label) = held(issue)?.first() {
        return Err(format!("{} holds the claim", field(label, "name")?));
    }
    let mut after = Value::Null;
    let mut team_id = None;
    loop {
        let r=ctx.request("query($names:[String!],$after:String){issueLabels(first:100,after:$after,filter:{name:{in:$names}}){nodes{id name team{id}} pageInfo{hasNextPage endCursor}}}",json!({"names":[name],"after":after}))?;
        let page = &r["issueLabels"];
        for l in list(&page["nodes"])? {
            if l["name"] != name {
                continue;
            }
            if l["team"].is_null() {
                return ctx.labels(
                    field(issue, "id")?,
                    json!({"addedLabelIds":[field(l,"id")?]}),
                );
            }
            if l["team"]["id"] == issue["team"]["id"] {
                team_id = Some(field(l, "id")?.to_owned());
            }
        }
        if page["pageInfo"]["hasNextPage"] != true {
            break;
        }
        let next = field(&page["pageInfo"], "endCursor")?;
        if after == next {
            return Err("invalid label cursor".into());
        }
        after = next.into();
    }
    ctx.labels(field(issue,"id")?,json!({"addedLabelIds":[team_id.ok_or_else(||format!("label {name} not found (wg preflight)"))?]}))
}
/// `Context::unlocked` releases this lock during a call to another machine.
pub(super) fn job_lock(ctx: &Context) -> Result<std::rc::Rc<fs::File>, String> {
    let lock = std::rc::Rc::new(lock_dir(ctx.dir)?);
    *ctx.job_lock.borrow_mut() = std::rc::Rc::downgrade(&lock);
    Ok(lock)
}

pub(crate) fn lock_dir(dir: &Path) -> Result<fs::File, String> {
    let dir = open_specs(dir)?;
    dir.lock().map_err(|e| e.to_string())?;
    Ok(dir)
}

/// The same lock, or None while another command has it.
pub(crate) fn try_lock_dir(dir: &Path) -> Result<Option<fs::File>, String> {
    let dir = open_specs(dir)?;
    match dir.try_lock() {
        Ok(()) => Ok(Some(dir)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => Err(error.to_string()),
    }
}

fn open_specs(dir: &Path) -> Result<fs::File, String> {
    // PlanLock protects each keymap write. Serialize launches on the distinct spec directory.
    let specs = crate::state::files_for_write(dir)
        .map_err(|e| e.to_string())?
        .join("specs");
    fs::create_dir_all(&specs).map_err(|e| e.to_string())?;
    fs::File::open(specs).map_err(|e| e.to_string())
}
fn print_started(k: &str, row: &Value, job: &str) {
    if job == "dispatch" {
        println!(
            "started {k} dispatch={} worktree={}",
            row["dispatch"].as_str().unwrap_or("-"),
            row["path"].as_str().unwrap_or("-")
        );
    } else {
        println!(
            "started {k} dispatch={} job={job}",
            row["dispatch"].as_str().unwrap_or("-")
        );
    }
}
fn pending(k: &str, row: &Value, step: &str) -> Result<(), String> {
    if row["step"] == step && !row["retry_request"].is_string() {
        return Err(format!(
            "{k}: an earlier {step} stopped with no known outcome from Orca, so a worker may run. Look for it (orca orchestration worker-list --json); record it with wg started"
        ));
    }
    Ok(())
}
fn apply_worker_settings(ctx: &Context, row: &Value) {
    // The other machine applies its own settings when it prepares the worktree.
    if remote::label(row).is_some() {
        return;
    }
    let Some(agent) = row["agent"].as_str() else {
        return;
    };
    let values = &ctx.install.config.settings()["worker_settings"][agent];
    if values
        .as_object()
        .is_none_or(|settings| settings.is_empty())
    {
        return;
    }
    let path = match row["path"].as_str() {
        Some(path) => Ok(PathBuf::from(path)),
        None => field(row, "worktree").and_then(worktree::path_for_id),
    };
    let result = path.and_then(|path| {
        if !path.is_dir() {
            return Err(format!("no local worktree at {}", path.display()));
        }
        crate::workflow::write_agent_settings(&path, agent, values, true).map_err(|e| e.to_string())
    });
    if let Err(error) = result {
        eprintln!("warning: worker_settings: {error}; the worker starts without them");
    }
}
// Keep these checks in sync with StartRequest::new, which validates printed commands.
pub(crate) fn start_args(row: &Value, spec: &Path, title: &str) -> Result<Vec<String>, String> {
    let location = if let Some(id) = row["worktree"].as_str() {
        format!("id:{id}")
    } else if let Some(path) = row["path"].as_str() {
        format!("path:{path}")
    } else {
        "id:<child-id>".into()
    };
    let mut args = [
        "orchestration",
        "worker-start",
        "--spec-file",
        spec.to_str().ok_or("invalid spec path")?,
        "--task-title",
        title,
        "--worktree",
        &location,
        "--agent",
        field(row, "agent")?,
        "--environment",
        "local",
    ]
    .map(str::to_owned)
    .to_vec();
    for f in ["model", "effort"] {
        if let Some(v) = row[f].as_str() {
            args.extend([format!("--{f}"), v.into()]);
        }
    }
    Ok(args)
}

#[derive(Clone, Copy)]
pub(crate) enum JobRow<'a> {
    Node(&'a str),
    Effort(&'a str),
}
impl<'a> From<&'a str> for JobRow<'a> {
    fn from(key: &'a str) -> Self {
        Self::Node(key)
    }
}
impl JobRow<'_> {
    pub(crate) fn read(self, effort: &Value) -> Value {
        let Self::Effort(prefix) = self else {
            return Value::Null;
        };
        Value::Object(
            effort
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(key, value)| {
                    Some((key.strip_prefix(prefix)?.to_owned(), value.clone()))
                })
                .collect(),
        )
    }

    pub(crate) fn change(
        self,
        ctx: &Context,
        cmd: &str,
        edit: impl FnOnce(&mut Value) -> Result<(), String>,
    ) -> Result<(), String> {
        match self {
            Self::Node(key) => ctx.change(key, cmd, edit),
            Self::Effort(prefix) => ctx.save(cmd, |km| {
                let effort = &mut km["run"]["effort"];
                let mut row = self.read(effort);
                edit(&mut row)?;
                let fields = effort.as_object_mut().ok_or("invalid effort row")?;
                fields.retain(|key, _| !key.starts_with(prefix));
                fields.extend(
                    row.as_object()
                        .unwrap()
                        .iter()
                        .map(|(key, value)| (format!("{prefix}{key}"), value.clone())),
                );
                Ok(())
            }),
        }
    }
}

fn refused_start(ctx: &Context, target: JobRow<'_>, cmd: &str, step: &str) -> Result<(), String> {
    target.change(ctx, cmd, |r| {
        if step == "start" {
            r["step"] = "spec".into();
        } else {
            r.as_object_mut().unwrap().remove("step");
        }
        r.as_object_mut().unwrap().remove("retry_request");
        Ok(())
    })
}

pub(crate) fn launch<'a>(
    ctx: &Context,
    target: impl Into<JobRow<'a>>,
    cmd: &str,
    step: &str,
    row: &Value,
    mut args: Vec<String>,
) -> Result<u8, String> {
    let target = target.into();
    let k = match target {
        JobRow::Node(key) => key,
        JobRow::Effort(_) => "@effort",
    };
    let replay = row["retry_request"].as_str();
    pending(k, row, step)?;
    target.change(ctx, cmd, |r| {
        r["step"] = step.into();
        Ok(())
    })?;
    args.push("--json".into());
    if let Some(id) = replay {
        args.extend(["--retry-request".into(), id.into()]);
    }
    let result = match worktree::orca().args(args).output() {
        Ok(result) => result,
        Err(e) => {
            if replay.is_none() {
                refused_start(ctx, target, cmd, step)?;
            }
            println!("FAIL {step}: orca did not run: {e}");
            return Ok(1);
        }
    };
    let answer: Value = serde_json::from_slice(&result.stdout).unwrap_or(Value::Null);
    if !result.status.success() || answer["ok"] == false || !answer["result"].is_object() {
        let err = &answer["error"];
        if let Some(id) = err["data"]["recovery"]["orchestrationRequestId"].as_str() {
            target.change(ctx, cmd, |r| {
                r["retry_request"] = id.into();
                Ok(())
            })?;
        } else if !result.status.success()
            && replay.is_none()
            && answer["ok"] == false
            && err["code"].as_str().is_some_and(|c| !c.is_empty())
        {
            refused_start(ctx, target, cmd, step)?;
        }
        println!(
            "FAIL {step}: {}",
            err["message"]
                .as_str()
                .unwrap_or("Orca gave no confirmed result")
        );
        return Ok(1);
    }
    let r = &answer["result"];
    let dispatch = r["dispatchId"]
        .as_str()
        .or_else(|| {
            if step == "send" && row["fresh_worker"] != true {
                row["dispatch"].as_str()
            } else {
                None
            }
        })
        .ok_or("Orca gave no dispatchId")?;
    let fields = json!({"dispatch":dispatch,"task":r["taskId"].as_str().or(row["task"].as_str()),"run_id":r["runId"],"worktree":r["workspace"]});
    if let JobRow::Effort(prefix) = target {
        record_review_start(ctx, prefix, dispatch)?;
        return Ok(0);
    }
    match record(ctx, k, cmd, &fields) {
        Ok(row) => {
            print_started(k, &row, field(&row, "job")?);
            Ok(0)
        }
        Err(e) => {
            println!("FAIL receipt: {e}");
            eprintln!(
                "worker dispatch {dispatch}; record with wg started if its receipt was not saved"
            );
            Ok(1)
        }
    }
}
pub(crate) fn record_review_start(
    ctx: &Context,
    prefix: &str,
    dispatch: &str,
) -> Result<(), String> {
    ctx.save("plan-review", |km| {
        let row = &mut km["run"]["effort"];
        if !matches!(
            row[format!("{prefix}step")].as_str(),
            Some("start" | "spec")
        ) {
            return Err("no reviewer start awaits a receipt".into());
        }
        row[format!("{prefix}dispatch")] = dispatch.into();
        row[format!("{prefix}state")] = "running".into();
        row[format!("{prefix}step")] = "receipt".into();
        row[format!("{prefix}started_at")] = chrono::Utc::now().to_rfc3339().into();
        let fields = row.as_object_mut().unwrap();
        for key in ["retry_request", "mail_start", "start_host"] {
            fields.remove(&format!("{prefix}{key}"));
        }
        let attempt = row[format!("{prefix}attempt")].as_str().unwrap_or_default();
        let count = match attempt {
            "retry" => Some("reviewer_retries"),
            "fallback" => Some("reviewer_fallbacks"),
            _ => None,
        };
        for key in std::iter::once("reviewer_jobs").chain(count) {
            row[key] = row[key]
                .as_u64()
                .unwrap_or_default()
                .saturating_add(1)
                .into();
        }
        Ok(())
    })?;
    println!("started @effort dispatch={dispatch}");
    Ok(())
}
fn with_dispatch_lease(
    ctx: &Context,
    km: &Value,
    key: &str,
    acquire: bool,
    dispatch: impl FnOnce() -> Result<u8, String>,
) -> Result<u8, String> {
    if !acquire || !km["collab"].is_object() {
        return dispatch();
    }
    let scope = ctx.scope()?;
    let collab = &km["collab"];
    let result =
        match crate::page::acquire_claim(ctx.install, scope, collab, key, "dispatch", false) {
            Ok(_) => dispatch(),
            Err(crate::page::PageError::Unavailable(error)) => Err(error),
            Err(crate::page::PageError::Failed(error)) => return Err(error),
        };
    // Another command that took over the job during this one also uses the claim.
    if !matches!(result, Ok(0)) && !ctx.job_changed.get() {
        match crate::page::update_claim(ctx.install, scope, collab, key, None) {
            Ok(()) => eprintln!("released {key}: dispatch did not complete"),
            Err(error) => eprintln!("warn {key}: could not release claim: {error}"),
        }
    }
    result
}

/// Check the machine of a new herdr placement before the first write of the command, and without
/// a lock. Even a regular read of the plan can add `.gitignore`, so this only looks at the files.
/// The row of an earlier start names its machine already.
pub(super) fn admit_machine(
    install: &crate::linear::Installation,
    dir: &Path,
    k: &str,
    flag: Option<&str>,
) -> Result<Option<String>, String> {
    if for_caller().name() != "herdr" {
        return Ok(None);
    }
    let (Ok(plan), Ok(km)) = (
        crate::state::peek(dir, "plan.json"),
        crate::state::peek(dir, "keymap.json"),
    ) else {
        return Ok(None);
    };
    let ctx = Context::new(dir, install, &plan);
    let Ok(node) = ctx.node(k) else {
        return Ok(None);
    };
    match placement(&ctx, node, flag) {
        Some(machine) if crate::host::selected_row(&km, k).1["state"].is_null() => {
            remote::admit(&ctx, for_caller(), machine)?;
            Ok(Some(machine.to_owned()))
        }
        _ => Ok(None),
    }
}

pub(super) fn dispatch(
    ctx: &Context,
    k: &str,
    agent: &Agent,
    (machine, admitted): (Option<&str>, Option<&str>),
    path: Option<&Path>,
    run: bool,
) -> Result<u8, String> {
    let hosted = for_caller().name() != "orca";
    if run
        && !hosted
        && let Err(e) = caller("--run", "dispatch")
    {
        eprintln!("{e}");
        return Ok(1);
    }
    if let Err(problem) = ctx.node(k) {
        crate::workflow::snapshot(ctx.install, ctx.plan, &ctx.admitted_keymap()?)?;
        return Err(problem);
    }
    let _lock = job_lock(ctx)?;
    let stored = ctx.admitted_keymap()?;
    let id = field(&stored["nodes"][k], "id")?;
    let (snap, design) = crate::workflow::dispatch_snapshot(ctx.install, ctx.plan, &stored, id)?;
    let km = crate::host::view(&stored);
    let node = ctx.node(k)?;
    if !matches!(node["kind"].as_str(), Some("task" | "spike")) || node["role"] == "integration" {
        return Err(format!("{k}: only a task or a spike gets a worker"));
    }
    let entry = &km["nodes"][k];
    let issue = snap.live.get(id).ok_or("issue not found")?;
    let row = &km["run"]["nodes"][k];
    if run && crate::host::resume_herdr_worker(ctx, k, "dispatch", row)? {
        return Ok(0);
    }
    let mine =
        row["job"] == "dispatch" && matches!(row["state"].as_str(), Some("creating" | "starting"));
    if hosted && run && row["job"] == "dispatch" && row["state"] == "running" {
        if row["step"] == "receipt" {
            crate::host::finish_receipt(ctx, k, "dispatch")?;
        }
        return Ok(0);
    }
    if run && row["job"] == "dispatch" && row["state"] == "running" && row["step"] == "receipt" {
        ctx.lease(&km, k)?;
        print_started(k, &receipt(ctx, k, "dispatch")?, "dispatch");
        return Ok(0);
    }
    if mine
        && !run
        && row["step"] == "start"
        && let Err(e) = pending(k, row, "start")
    {
        eprintln!("{e}");
        return Ok(1);
    }
    if !run && row["retry_request"].is_string() {
        return Err(format!(
            "{k}: a worker-start request has no known result; retry --run"
        ));
    }
    let n = worktree::names(ctx, node, &km, &snap)?;
    if path.is_some() && !mine {
        return Err(format!("{k}: run wg dispatch first"));
    }
    let machine = if mine {
        let placed = remote::label(row);
        if machine.is_some() && machine != placed {
            return Err(format!(
                "{k}: this dispatch started on {}",
                placed.unwrap_or("this computer")
            ));
        }
        placed
    } else {
        placement(ctx, node, machine)
    };
    if !mine {
        let status = snap.statuses.get(k).map(String::as_str);
        if row["state"].is_string()
            || row["branch"].is_string()
            || node["pr"].is_string()
            || node["branch"].is_string()
            || !matches!(status, Some("Todo" | "Ready"))
            || !held(issue)?.is_empty()
        {
            println!("FAIL {k}: node already claimed, started, or not ready");
            return Ok(1);
        }
        if !km["run"]["effort"]["wave"]
            .as_str()
            .unwrap_or("")
            .split(',')
            .any(|w| w == k)
        {
            println!("FAIL {k}: not in the wave");
            return Ok(1);
        }
        for edge in list(&ctx.plan["edges"])?.iter().filter(|e| e["from"] == k) {
            let b = field(edge, "to")?;
            let blocker = ctx.node(b)?;
            let complete = km["run"]["nodes"][b]["code_done_head"].is_string()
                || km["collab"].is_object()
                    && km["nodes"][b]["pr"].is_string()
                    && km["nodes"][b]["branch"].is_string();
            if !crate::local::satisfied(
                blocker,
                node,
                snap.statuses.get(b).map_or("?", String::as_str),
                complete,
            ) {
                println!("FAIL {k}: open blocker {b}");
                return Ok(1);
            }
            if worktree::below(ctx.plan, node) == Some(blocker)
                && matches!(
                    snap.statuses.get(b).map(String::as_str),
                    Some("Ready to Merge" | "In Review")
                )
                && let Some(pr) = km["run"]["nodes"][b]["pr"].as_str()
                && verify::gh(ctx.dir, &["pr", "view", pr, "--json", "headRefOid"])?["headRefOid"]
                    != km["run"]["nodes"][b]["code_done_head"]
            {
                println!("FAIL {k}: {b} has a push that is not code done");
                return Ok(1);
            }
        }
    }
    if !design.is_object() {
        return Err("missing dispatch issue design".into());
    }
    if let Err(error) = crate::workflow::plan_review::dispatch_gate(ctx, &km, k, entry, &design) {
        if error.starts_with("FAIL ") {
            println!("{error}");
            return Ok(1);
        }
        return Err(error);
    }
    if path.is_some() {
        ctx.lease(&km, k)?;
    }
    if !mine && machine != admitted {
        // Another host refuses each machine.
        if for_caller().name() != "herdr"
            && let Some(machine) = machine
        {
            remote::admit(ctx, for_caller(), machine)?;
        }
        return Err(format!("{k}: the plan changed: run wg dispatch again"));
    }
    // Before the claim: a refused worker setting must not change who holds the node.
    let settings = if mine {
        Value::Null
    } else {
        agent.settings(ctx, &Value::Null)?
    };
    with_dispatch_lease(ctx, &km, k, path.is_none(), || {
        if mine
            && run
            && let Err(e) = pending(k, row, "start")
        {
            eprintln!("{e}");
            return Ok(1);
        }
        if !mine {
            ctx.change_on(k, "dispatch", Some(for_caller().name()), |r| {
                let fields = json!({"state":"creating","job":"dispatch","step":"claim",
                                "branch":n.branch,"parent":n.parent,"lower":n.lower,"place":n.place});
                let map = r.as_object_mut().ok_or("invalid run row")?;
                map.extend(fields.as_object().unwrap().clone());
                map.extend(settings.as_object().unwrap().clone());
                if let Some(machine) = machine {
                    map.insert("machine".into(), json!(machine));
                }
                Ok(())
            })?;
        }
        let row = ctx.km()?["run"]["nodes"][k].clone();
        if path.is_some() && matches!(row["step"].as_str(), Some("claim" | "status")) {
            return Err("the claim is not complete; run dispatch again".into());
        }
        let label = format!("agent:{}", field(&row, "agent")?);
        let labels = held(issue)?;
        if !labels.iter().any(|l| l["name"] == label) {
            let agent = field(&row, "agent")?;
            claim_label(ctx, issue, agent)?;
            ctx.claim_event("dispatch", k, None, Some(&format!("agent:{agent}")));
        }
        if snap.statuses.get(k).map(String::as_str) != Some("In Progress") {
            ctx.transition("dispatch", k, "In Progress")?;
        }
        if (!mine || matches!(row["step"].as_str(), Some("claim" | "status")))
            && let Err(error) = ctx.start_project(&km)
        {
            eprintln!("project status not updated ({error})");
        }
        ctx.refresh_card(k);
        if !run && path.is_none() {
            ctx.change(k, "dispatch", |r| {
                r.as_object_mut().unwrap().remove("step");
                Ok(())
            })?;
            let lane_branch;
            let lane_base;
            let prefix = (node["kind"] != "spike")
                .then(|| field(ctx.install.config.settings(), "branch_prefix"))
                .transpose();
            let lane = if let Ok(Some(prefix)) = prefix
                && !n.in_core
            {
                lane_branch = format!("{}{}", prefix, n.stack);
                lane_base = if n.lower.starts_with("origin/") {
                    n.lower.clone()
                } else {
                    format!("origin/{}", n.target)
                };
                Some(LaneCommands {
                    name: &n.stack,
                    display: &n.stack_display,
                    branch: &lane_branch,
                    base: &lane_base,
                })
            } else {
                None
            };
            print!(
                "{}",
                for_caller().printed_dispatch(&DispatchCommands {
                    dir: ctx.dir,
                    key: k,
                    branch: &n.branch,
                    lower: &n.lower,
                    lane,
                    child: prefix.is_ok().then_some(n.child.as_str()),
                    display: &n.display,
                    stax_parent: n.track.then_some(n.parent.as_str()),
                })
            );
            prefix?;
            return Ok(0);
        }
        let retry = row["retry_request"].is_string() || hosted && row["mail_start"].is_string();
        if !retry {
            if let Some(path) = path {
                worktree::check(ctx, path, &n)?;
                if !worktree::tracked(path, &n) {
                    return Err("incorrect stax parent".into());
                }
                let path = path.canonicalize().map_err(|e| e.to_string())?;
                ctx.change(k, "dispatch", |r| {
                    r["path"] = json!(path);
                    Ok(())
                })?;
            } else if let Some(machine) = machine {
                let path = remote::worktree(ctx, machine, &n.child)?;
                ctx.change(k, "dispatch", |r| {
                    r["path"] = json!(path);
                    Ok(())
                })?;
            } else {
                // The branch below can be on another computer: a colleague's, or a herdr machine.
                if let Some(below) = worktree::below(ctx.plan, node)
                    && let Some(b) = below["key"].as_str()
                    && (km["collab"].is_object()
                        && km["nodes"][b]["branch"] == n.lower
                        && !km["run"]["nodes"][b]["branch"].is_string()
                        || remote::label(&km["run"]["nodes"][b]).is_some()
                            && km["run"]["nodes"][b]["branch"] == n.lower)
                {
                    worktree::fetch_shared_parent(ctx.dir, &n.lower)?;
                }
                if hosted {
                    worktree::prepare_hosted(ctx, k, &n)?;
                } else {
                    worktree::prepare(ctx, k, &n)?;
                }
            }
            ctx.change(k, "dispatch", |r| {
                r["state"] = "starting".into();
                r["step"] = "spec".into();
                Ok(())
            })?;
        }
        let row = ctx.km()?["run"]["nodes"][k].clone();
        if !retry {
            apply_worker_settings(ctx, &row);
        }
        let spec = spec(ctx, k, entry, issue, &row, None, (!retry, Some(&design)))?;
        let title = format!("{}: {}", field(entry, "identifier")?, field(node, "title")?);
        let host = for_caller();
        let request = StartRequest::new(&row, &spec, &title, StartKind::Dispatch)?;
        if !run {
            print!(
                "{}",
                host.printed_follow_up(ctx.dir, k, &WorkerCommand::Start(request))
            );
            return Ok(0);
        }
        host.start_worker(ctx, k, &request)
    })
}

pub(crate) fn quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:/@".contains(&c))
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\"'\"'"))
    }
}
fn spec(
    ctx: &Context,
    k: &str,
    entry: &Value,
    issue: &Value,
    row: &Value,
    follow: Option<(&str, &str, &str, bool)>,
    (write, design): (bool, Option<&Value>),
) -> Result<PathBuf, String> {
    let dir = ctx.dir.canonicalize().map_err(|e| e.to_string())?;
    let folder = crate::state::files(&dir).join("specs");
    let first_path = folder.join(format!("{k}.md"));
    let path = follow.map_or_else(
        || first_path.clone(),
        |(job, ..)| folder.join(format!("{k}-{job}.md")),
    );
    if !write {
        if !path.is_file() {
            return Err("the spec of the pending request is missing".into());
        }
        return Ok(path);
    }
    let sections = include_str!("../../../skills/work-graph/references/worker-spec.md");
    let section = |name: &str| -> Result<&str, String> {
        sections
            .split_once(&format!("\n## {name}\n"))
            .map(|(_, tail)| tail.split("\n## ").next().unwrap().trim())
            .ok_or_else(|| format!("missing spec template {name}"))
    };
    let node = ctx.node(k)?;
    let ident = field(entry, "identifier")?;
    let kind = match node["role"].as_str() {
        Some("sync") => "submit sync",
        Some("hotfix") => "submit hotfix",
        _ => "submit lane",
    };
    let lower = field(row, "lower")?;
    let lint = ctx.plan["effort"].get("lint").or_else(|| {
        if ctx.plan["effort"]["test"].is_null() {
            ctx.install.config.settings()["test_runner"].get("lint")
        } else {
            None
        }
    });
    let lint = lint
        .and_then(Value::as_array)
        .map(|args| {
            args.iter()
                .filter_map(Value::as_str)
                .map(|s| quote(&s.replace("{lower}", lower)))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|s| !s.is_empty())
        .map(|s| format!("run `{s}`, then "))
        .unwrap_or_default();
    // On another machine the plan directory is a copy that comes with each job.
    let (plan_dir, worker_spec) = match (remote::label(row), row["path"].as_str()) {
        (Some(_), Some(path)) => {
            let copy = crate::host::mailbox::PlanCopy::dir(Path::new(path));
            let spec = copy.join(".wg/specs").join(format!("{k}.md"));
            (copy, spec)
        }
        _ => (dir.clone(), first_path.clone()),
    };
    let values = json!({"identifier":ident,"url":issue["url"].as_str().unwrap_or("no URL"),"key":k,"path":row["path"].as_str().unwrap_or("-"),"branch":row["branch"],"parent":row["parent"],"lower":lower,"pr":row["pr"].as_str().unwrap_or("-"),"wg":"wg","plan_dir":quote(&plan_dir.to_string_lossy()),"project":ctx.plan["effort"]["name"],"skill":"work-graph","lint":lint,"dispatch_spec":quote(&worker_spec.to_string_lossy()),"job":follow.map(|f|f.0),"restack":follow.map(|f|f.2).unwrap_or("")});
    let placeholders = regex::Regex::new(r"\{([a-z_]+)\}").unwrap();
    let render = |s: &str| {
        placeholders
            .replace_all(s, |c: &regex::Captures<'_>| {
                values[&c[1]].as_str().unwrap_or("").to_owned()
            })
            .into_owned()
    };
    let hosted = for_caller().name() != "orca";
    let render_protocol = |s: String| {
        if !hosted {
            return s;
        }
        s.replace(
            "`orca orchestration ask` first",
            "ask with your worker protocol first",
        )
        .replace("Use this form for an Orca ask", "Use this form for an ask")
        .replace(
            "Add `--files-modified` with the PR diff files.",
            "Include the PR diff files.",
        )
        .replace("`--outcome succeeded`", "Report success")
        .replace("`--outcome failed`", "report failure")
    };
    let mut task = render_protocol(render(
        &section(if node["kind"] == "spike" {
            "spike"
        } else {
            "task"
        })?
        .replace("{submit}", section(kind)?),
    ));
    if remote::label(row).is_some() {
        // This worker cannot change the run rows of the coordinator.
        task = task.replace(
            &render("comment what you need, run `{wg} move {plan_dir} {key} \"Needs <human>\"`, and send an `escalation`"),
            "comment what you need, and send an `escalation`; the coordinator moves the issue",
        );
    }
    if hosted {
        task = format!("Ask and finish with the commands of your worker protocol.\n\n{task}");
    }
    if follow.is_none() || follow.is_some_and(|f| f.3) {
        let fetched;
        let design = if let Some(design) = design {
            design
        } else {
            fetched = ctx.request(
                "query($id:String!){issue(id:$id){description}}",
                json!({"id":entry["id"]}),
            )?["issue"]
                .take();
            &fetched
        };
        let description = design["description"].as_str().unwrap_or("");
        let description = crate::workflow::plan_review::clean_description(description);
        let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
        let mut body = format!(
            "Written by `wg dispatch` at {now}: a copy of Linear issue `{ident}` and of the node `{k}` of plan.json. The issue stays the record.\n\n{task}\n\n## Design\n\n{}\n\n## Node card",
            if description.trim().is_empty() {
                "The issue has no description."
            } else {
                description.trim()
            }
        );
        if let Some(a) = node["acceptance"].as_str() {
            body.push_str(&format!("\n\n**Acceptance**\n\n{a}"));
        }
        let mut files = Vec::new();
        for f in ["owns", "shares"] {
            for v in node[f].as_array().into_iter().flatten() {
                files.push(format!(
                    "- {f} `{}`{}",
                    v.as_str().ok_or("invalid file pattern")?,
                    if f == "shares" {
                        " (additive only)"
                    } else {
                        ""
                    }
                ));
            }
        }
        if !files.is_empty() {
            body.push_str(&format!("\n\n**Files**\n\n{}", files.join("\n")));
        }
        if let Some(r) = ctx.plan["effort"]["rules"].as_str() {
            body.push_str(&format!("\n\n## Repository rules\n\n{r}"));
        }
        write_spec(&first_path, &body)?;
    }
    if let Some((_, work, _, fresh)) = follow {
        // A herdr follow-up can become the first job of a replacement process.
        let fresh = fresh || row["host"] == "herdr";
        let mut body = if fresh {
            format!("{task}\n\n")
        } else {
            String::new()
        };
        body.push_str(&render_protocol(render(section("job")?)));
        if !work.is_empty() {
            body.push_str("\n\n");
            body.push_str(work);
        }
        write_spec(&path, &body)?;
    }
    Ok(path)
}
pub(crate) fn write_spec(path: &Path, body: &str) -> Result<(), String> {
    let parent = path.parent().ok_or("missing spec directory")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    writeln!(file, "{body}").map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
/// Identify the last parent commit in the child's history, including after the parent was rewritten.
fn old_parent_tip(
    dir: &Path,
    row: &Value,
    target: &str,
    below_row: &Value,
) -> Result<String, String> {
    let mut branch = field(row, "branch")?;
    let parent = field(row, "parent")?;
    let pushed;
    if remote::label(row).is_some() {
        // The branch is in a clone on another machine, so use its pushed commits.
        pushed = verify::fetch(dir, branch)?;
        branch = &pushed;
    }
    let metadata = worktree::metadata(dir, branch);
    if let Some(revision) = metadata["parentBranchRevision"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        let ancestor = |tip: &str| {
            Command::new("git")
                .current_dir(dir)
                .args(["merge-base", "--is-ancestor", "--", revision, tip])
                .output()
                .map(|output| output.status.code())
                .map_err(|e| e.to_string())
        };
        if ancestor(branch)? == Some(0) && ancestor(target)? == Some(1) {
            return Ok(revision.to_owned());
        }
    }
    git(dir, &["merge-base", "--", branch, parent]).or_else(|_| {
        let last = field(below_row, "code_done_head")
            .map_err(|_| format!("no old tip of the merged parent {parent}"))?;
        git(dir, &["merge-base", "--", branch, last])
    })
}

// A newly acquired lease belongs to this attempt until it issues a worker command.
// A renewal may belong to a worker which is already running.
struct ClaimReservation<'a> {
    ctx: &'a Context<'a>,
    collab: &'a Value,
    key: &'a str,
    release: bool,
}
// A claim that stops before it changes the issue or the run row unbinds the
// mail that it bound, so that `wg done --mail` can still use it. A run row that
// records the mail keeps it, even when its write reported an error.
struct ClaimMail<'a> {
    effect: Option<&'a crate::local::mail::MailEffect>,
    ctx: &'a Context<'a>,
    key: &'a str,
}
impl Drop for ClaimMail<'_> {
    fn drop(&mut self) {
        if let Some(effect) = self.effect
            && !self.ctx.km().is_ok_and(|km| {
                km["run"]["nodes"][self.key]["mail_claim"] == effect.message.id.as_str()
            })
            && let Err(error) = effect.release()
        {
            eprintln!(
                "warn mail {}: could not release it: {error}",
                effect.message.id
            );
        }
    }
}

impl Drop for ClaimReservation<'_> {
    fn drop(&mut self) {
        if self.release
            && let Err(error) = self.ctx.scope().and_then(|scope| {
                crate::page::update_claim(self.ctx.install, scope, self.collab, self.key, None)
            })
        {
            eprintln!("warn {}: could not release claim: {error}", self.key);
        }
    }
}

pub(super) struct ClaimInput<'a> {
    pub work: Option<&'a Path>,
    pub mail: Option<&'a str>,
}

/// Finish the start and the receipt of the job of a hosted claim.
fn recover_claim(ctx: &Context, k: &str, row: &Value) -> Result<(), String> {
    if !crate::host::resume_herdr_worker(ctx, k, "claim", row)? && row["step"] == "receipt" {
        crate::host::finish_receipt(ctx, k, "claim")?;
    }
    Ok(())
}

pub(super) fn claim(
    ctx: &Context,
    k: &str,
    job: &str,
    agent: &Agent,
    send: bool,
    takeover: bool,
    input: ClaimInput<'_>,
) -> Result<u8, String> {
    let hosted = for_caller().name() != "orca";
    if send && input.work.is_none() {
        return Err("wg claim --send needs --work-file <file> with the work of the job".into());
    }
    if send
        && !hosted
        && let Err(e) = caller("--send", "claim")
    {
        eprintln!("{e}");
        return Ok(1);
    }
    let work = input
        .work
        .map(fs::read_to_string)
        .transpose()
        .map_err(|e| e.to_string())?
        .map(|s| s.trim().to_owned());
    if work.as_deref() == Some("") {
        return Err("empty work file".into());
    }
    let _lock = job_lock(ctx)?;
    let stored = ctx.admitted_keymap()?;
    let (host, row) = crate::host::selected_row(&stored, k);
    if row.is_object() && host != for_caller().name() {
        return Err(format!("{k}: claim this worker from {host}"));
    }
    let effect = input
        .mail
        .map(|id| {
            crate::local::mail::begin(ctx.dir, &stored, k, id, crate::host::mailbox::Effect::Claim)
        })
        .transpose()?;
    if effect.as_ref().is_some_and(|effect| effect.done) {
        // The claim is complete. A later restart or receipt of its job can still be open.
        let km = crate::host::view(&stored);
        let row = &km["run"]["nodes"][k];
        if row["mail_claim"].as_str() == input.mail
            && matches!(row["step"].as_str(), Some("restart-agent" | "receipt"))
            && matches!(row["state"].as_str(), Some("starting" | "running"))
        {
            ctx.lease(&km, k)?;
            recover_claim(ctx, k, row)?;
        }
        return Ok(0);
    }
    let mut claim_mail = ClaimMail {
        effect: effect.as_ref(),
        ctx,
        key: k,
    };
    let km = crate::host::view(&stored);
    let row = &km["run"]["nodes"][k];
    // Before the claim call: a refusal here must not change who holds the node.
    let node = ctx.node(k)?;
    if node["kind"] != "task" {
        return Err(format!("{k}: wg claim is for a task"));
    }
    if !matches!(row["state"].as_str(), Some("starting" | "running")) {
        remote::check_delivery(ctx, k, row, false)?;
    }
    let settings = agent.settings(ctx, row)?;
    if !takeover {
        ctx.lease(&km, k)?;
    }
    let action = if km["collab"].is_object() {
        crate::page::acquire_claim(ctx.install, ctx.scope()?, &km["collab"], k, job, takeover)?
    } else if takeover {
        return Err("--takeover needs a collaborative effort".into());
    } else {
        String::new()
    };
    let mut reservation = ClaimReservation {
        ctx,
        collab: &km["collab"],
        key: k,
        release: matches!(action.as_str(), "claimed" | "taken_over"),
    };
    let snap = crate::workflow::snapshot(ctx.install, ctx.plan, &km)?;
    let entry = &km["nodes"][k];
    let id = field(entry, "id")?;
    let mut issue = snap.live.get(id).cloned().ok_or("issue not found")?;
    let same = send
        && row["job"] == job
        && ["agent", "model", "effort"]
            .iter()
            .all(|f| row[*f] == settings[*f]);
    if hosted
        && row["state"] == "running"
        && same
        && matches!(row["step"].as_str(), Some("receipt" | "receipt-done"))
        && (input.mail.is_none() || row["mail_claim"].as_str() == input.mail)
    {
        reservation.release = false;
        claim_mail.effect = None;
        recover_claim(ctx, k, &km["run"]["nodes"][k])?;
        if let Some(effect) = &effect {
            effect.finish()?;
        }
        return Ok(0);
    }
    if !hosted && same && row["state"] == "running" && row["step"] == "receipt" {
        reservation.release = false;
        claim_mail.effect = None;
        print_started(k, &receipt(ctx, k, "claim")?, job);
        return Ok(0);
    }
    let resume = row["state"] == "starting"
        && (same
            || hosted
                && input.mail.is_some()
                && row["mail_claim"].as_str() == input.mail
                && row["job"] == job);
    if resume && row["step"] == "send" {
        reservation.release = false;
        claim_mail.effect = None;
    }
    if resume && let Err(e) = pending(k, row, "send") {
        eprintln!("{e}");
        return Ok(1);
    }
    let pr = row["pr"].as_str();
    let worker = field(&settings, "agent")?;
    if !resume
        && matches!(
            row["state"].as_str(),
            Some("creating" | "starting" | "running")
        )
    {
        println!("FAIL {k}: a job is live");
        return Ok(1);
    }
    for f in ["branch", "parent", "lower"] {
        if field(row, f).is_err() {
            println!("FAIL {k}: missing run field {f}");
            return Ok(1);
        }
    }
    if (job == "dispatch") != pr.is_none() {
        println!("FAIL {k}: job does not match PR state");
        return Ok(1);
    }
    if job == "restack"
        && km["run"]["nodes"]
            .as_object()
            .into_iter()
            .flatten()
            .any(|(key, r)| {
                key != k
                    && r["job"] == "restack"
                    && matches!(
                        r["state"].as_str(),
                        Some("creating" | "starting" | "running")
                    )
            })
    {
        println!("FAIL one restack job at a time");
        return Ok(1);
    }
    let fresh = row["dispatch"].is_null()
        || if resume {
            row["fresh_worker"] == true
        } else {
            ["agent", "model", "effort"]
                .iter()
                .any(|f| row[*f] != settings[*f] && (*f != "agent" || !row["agent"].is_null()))
        };
    if send && fresh && row["worktree"].is_null() && row["path"].is_null() {
        println!("FAIL {k}: no worktree in the run row for a new worker");
        return Ok(1);
    }
    let mut restack = String::new();
    let mut new_lower = None;
    if job == "restack" {
        let n = worktree::names(ctx, node, &km, &snap)?;
        let target = n.target.as_str();
        let kind = match node["role"].as_str() {
            Some("sync") => "sync",
            Some("hotfix") => "hotfix",
            _ if crate::local::integration_target(target) => "integration",
            _ if git(ctx.dir, &["cat-file", "-p", "refs/stax/trunk"]).as_deref() == Ok(target) => {
                "trunk"
            }
            _ => "frozen",
        };
        let pin = if kind == "sync" || kind == "hotfix" && !crate::local::integration_target(target)
        {
            field(ctx.install.config.settings(), "release_branch")?
        } else {
            target
        };
        let remote = format!("origin/{pin}");
        let sha = if kind == "frozen" {
            base::refresh(ctx.dir, target)?;
            let local = git(ctx.dir, &["rev-parse", target])?;
            if git(ctx.dir, &["rev-parse", &remote])? != local {
                return Err(format!(
                    "{target} and {remote} differ after the base refresh"
                ));
            }
            local
        } else {
            git(
                ctx.dir,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "origin",
                    &format!("+refs/heads/{pin}:refs/remotes/origin/{pin}"),
                ],
            )?;
            git(ctx.dir, &["rev-parse", &remote])?
        };
        let bottom = base::bottom(node, target);
        let below = worktree::below(ctx.plan, node).and_then(|node| node["key"].as_str());
        let merged_parent = below.filter(|key| {
            snap.statuses
                .get(*key)
                .is_some_and(|s| matches!(s.as_str(), "Merged" | "Done"))
                && row["parent"] != bottom
        });
        restack = format!(
            "target {pin} at {sha}; base: {kind}; parent merged: {}",
            if merged_parent.is_some() { "yes" } else { "no" }
        );
        if let Some(below) = merged_parent {
            let old = old_parent_tip(
                ctx.dir,
                row,
                &format!("origin/{pin}"),
                &km["run"]["nodes"][below],
            )?;
            restack.push_str(&format!("; refresh: git rebase --onto origin/{pin} {old}, then st branch reparent --parent {pin}"));
            new_lower = Some(format!("origin/{bottom}"));
        }
    }
    if action == "taken_over" {
        let labels = held(&issue)?;
        if !labels.is_empty() {
            let removed = ctx.labels(
                id,
                json!({"removedLabelIds":labels.iter().map(|l|&l["id"]).collect::<Vec<_>>()}),
            );
            // Release the mail only when the issue still has each label that
            // the takeover tried to remove.
            let unchanged = removed.is_err()
                && crate::workflow::snapshot(ctx.install, ctx.plan, &km)
                    .ok()
                    .and_then(|mut snap| snap.live.remove(id))
                    .is_some_and(|issue| {
                        held(&issue).is_ok_and(|now| {
                            labels
                                .iter()
                                .all(|old| now.iter().any(|label| label["id"] == old["id"]))
                        })
                    });
            if !unchanged {
                claim_mail.effect = None;
            }
            removed?;
            ctx.claim_event("claim", k, Some(field(labels[0], "name")?), None);
            issue = crate::workflow::snapshot(ctx.install, ctx.plan, &km)?
                .live
                .remove(id)
                .ok_or("issue not found")?;
        }
    }
    let labels = held(&issue)?;
    if !resume && !labels.is_empty() {
        eprintln!("{} holds the claim", field(labels[0], "name")?);
        return Ok(1);
    }
    if !send && !resume && !hosted {
        claim_mail.effect = None;
        claim_label(ctx, &issue, worker)?;
        ctx.claim_event("claim", k, None, Some(&format!("agent:{worker}")));
    }
    if !resume {
        ctx.change(k, "claim", |r| {
            for f in [
                "agent",
                "model",
                "effort",
                "started_at",
                "fresh_worker",
                "retry_request",
                "step",
            ] {
                r.as_object_mut().unwrap().remove(f);
            }
            if job == "review" {
                r.as_object_mut().unwrap().remove("review_patch");
                r.as_object_mut().unwrap().remove("review_dispatch");
            }
            if let Some(lower) = new_lower {
                r["lower"] = lower.into();
            }
            r["state"] = "starting".into();
            r["job"] = job.into();
            r["step"] = "claim".into();
            r.as_object_mut()
                .unwrap()
                .extend(settings.as_object().unwrap().clone());
            if fresh && r["dispatch"].is_string() {
                r["fresh_worker"] = true.into();
            }
            if hosted {
                for field in ["mail_start", "mail_pending", "mail_claim"] {
                    r.as_object_mut().unwrap().remove(field);
                }
                if let Some(id) = input.mail {
                    r["mail_claim"] = json!(id);
                }
            }
            Ok(())
        })?;
    }
    claim_mail.effect = None;
    if (send || hosted)
        && !labels
            .iter()
            .any(|l| l["name"] == format!("agent:{worker}"))
    {
        claim_label(ctx, &issue, worker)?;
        ctx.claim_event("claim", k, None, Some(&format!("agent:{worker}")));
    }
    let row = ctx.km()?["run"]["nodes"][k].clone();
    let spec = spec(
        ctx,
        k,
        entry,
        &issue,
        &row,
        Some((job, work.as_deref().unwrap_or(""), &restack, fresh)),
        (!row["retry_request"].is_string(), None),
    )?;
    let title = format!("{}: {}", field(entry, "identifier")?, field(node, "title")?);
    let subject;
    let command = if fresh {
        if !row["retry_request"].is_string() {
            apply_worker_settings(ctx, &row);
        }
        WorkerCommand::Start(StartRequest::new(&row, &spec, &title, StartKind::Claim)?)
    } else {
        subject = format!(
            "{job}: {}",
            pr.map(|p| format!("#{p}"))
                .unwrap_or_else(|| row["branch"].as_str().unwrap_or("-").to_owned())
        );
        WorkerCommand::FollowUp(FollowUp {
            row: &row,
            dispatch: field(&row, "dispatch")?,
            spec: &spec,
            subject: &subject,
            orca_args: |request| {
                vec![
                    "orchestration".into(),
                    "send".into(),
                    "--to".into(),
                    format!("dispatch:{}", request.dispatch),
                    "--subject".into(),
                    request.subject.into(),
                    "--body-file".into(),
                    request.spec.to_string_lossy().into_owned(),
                ]
            },
        })
    };
    println!(
        "claimed {} agent:{worker} for job {job}",
        field(entry, "identifier")?
    );
    if !restack.is_empty() {
        println!("{restack}");
    }
    ctx.refresh_card(k);
    let host = for_caller();
    if !send {
        print!("{}", host.printed_follow_up(ctx.dir, k, &command));
        reservation.release = false;
        claim_mail.effect = None;
        if let Some(effect) = &effect {
            effect.finish()?;
        }
        return Ok(0);
    }
    let newly_acquired = reservation.release;
    reservation.release = false;
    claim_mail.effect = None;
    let result = match command {
        WorkerCommand::Start(request) => host.start_worker(ctx, k, &request),
        WorkerCommand::FollowUp(request) => host.follow_up(ctx, k, &request),
    };
    // Keep the claim for a confirmed worker, a pending receipt, or an uncertain send.
    // A confirmed refusal clears the send step and can release this attempt's lease.
    if newly_acquired && matches!(result, Ok(1)) && ctx.km()?["run"]["nodes"][k]["step"].is_null() {
        reservation.release = true;
    }
    if matches!(result, Ok(0))
        && let Some(effect) = &effect
    {
        effect.finish()?;
    }
    result
}
