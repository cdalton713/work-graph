//! The commands that a coordinator on another machine runs here through SSH. Each one can run
//! again after a lost reply: it reads the state of this machine first and repeats no effect.
use super::mailbox::{
    self, COORDINATOR, JobFiles, Kind, MACHINE_VERSION, Mailbox, Message, PlanCopy, Worker,
    canonical,
};
use crate::{automation::machine, host, jobs::worktree};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, BufRead, Read, Seek, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, String>;

/// The input of `wg host prepare-worker`, one JSON object on stdin.
#[derive(Deserialize, Serialize)]
pub(super) struct Envelope {
    pub protocol: u8,
    /// Ask for the result of the preparation that an earlier call of this command started.
    pub poll: bool,
    /// The seconds until this call answers that the preparation still runs.
    pub wait: u64,
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    /// The commit to start from: `origin/<branch>`.
    pub base: String,
    /// The worker compares its work with the local branch of the base.
    pub local_base: bool,
    /// The stax parent. A branch that stax does not track has none.
    pub parent: Option<String>,
    pub agent: String,
    /// `<host>/<owner>/<repo>` of the coordinator's origin, with no user or token.
    pub origin: String,
    pub setup: bool,
    pub spec: String,
    pub job: WorkerJob,
}

#[derive(Deserialize, Serialize)]
pub(super) struct WorkerJob {
    pub host: String,
    pub effort: PathBuf,
    pub dispatch: String,
    pub plan: PlanCopy,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reply {
    Ready(Receipt),
    Running,
    Failed(String),
}

#[derive(Deserialize, Serialize)]
pub(super) struct Receipt {
    pub path: PathBuf,
    pub head: String,
    pub setup: String,
}

/// What a git error means. The text of git can show a token in the address of origin, so only
/// this reason leaves the machine or goes into its log.
fn reason(error: &str) -> Option<&'static str> {
    const REPOSITORY: &str = "the server does not show the repository";
    [
        ("could not read Username", "it asks for a login"),
        ("could not read Password", "it asks for a login"),
        ("Authentication failed", "the server refused the login"),
        ("Permission denied", "the server refused the SSH key"),
        ("Host key verification failed", "the host key is not known"),
        ("epository not found", REPOSITORY),
        ("' not found", REPOSITORY),
        ("'origin' does not appear", "the clone has no remote origin"),
        ("ould not resolve host", "the server name is not known"),
        ("timed out", "the server did not answer in time"),
        (
            "cannot lock ref",
            "cannot lock ref: another git command runs there or left its lock file",
        ),
    ]
    .iter()
    .find(|(text, _)| error.contains(text))
    .map(|(_, reason)| *reason)
}

/// The coordinator and the worker machine give the same reason and the same repair.
pub(super) fn no_origin_access(error: &str) -> String {
    let reason = reason(error).unwrap_or("git ls-remote origin failed");
    format!(
        "git on that machine cannot read origin in an SSH session: {reason}. Give its clone access that needs no login, for example an SSH key or a read-only deploy key; a login in the macOS keychain does not work there"
    )
}

fn failed(command: &str, dir: &Path, error: &str) -> String {
    let reason = reason(error).unwrap_or("run it there to see the reason");
    format!("`{command}` failed in {}: {reason}", dir.display())
}

/// Run git, and name the command in place of its error text.
fn git(repo: &Path, args: &[&str]) -> Result<String> {
    crate::jobs::git(repo, args)
        .map_err(|error| failed(&format!("git {}", args.join(" ")), repo, &error))
}

/// The identity of the origin, without a user, a token, or a scheme.
pub(super) fn origin(repo: &Path) -> Result<String> {
    // An `insteadOf` rule can turn a shorthand into the full address, or the reverse.
    ["remote get-url origin", "config --get remote.origin.url"]
        .iter()
        .filter_map(|args| git(repo, &args.split(' ').collect::<Vec<_>>()).ok())
        .find_map(|url| identity(&url))
        .ok_or_else(|| {
            format!(
                "{}: origin has no <host>/<owner>/<repo> address",
                repo.display()
            )
        })
}

fn identity(url: &str) -> Option<String> {
    let (host, path) = match url.split_once("://") {
        Some(("file", _)) => return None,
        Some((_, rest)) => rest.split_once('/')?,
        None => url.split_once(':')?,
    };
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let host = host.split_once(':').map_or(host, |(host, _)| host);
    let path = path.split(['?', '#']).next()?.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    (!host.is_empty() && !host.contains('/') && path.contains('/'))
        .then(|| format!("{host}/{path}").to_lowercase())
}

/// Answer within the wait of the envelope. A fetch and a setup can take longer than one SSH call,
/// so a detached process does the work and saves the result in the record.
pub(in crate::host) fn command(work: bool) -> Result<()> {
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    let version = serde_json::from_str::<Value>(&text).map_err(|e| e.to_string())?["protocol"]
        .as_u64()
        .unwrap_or_default();
    if version != u64::from(MACHINE_VERSION) {
        return Err(format!(
            "machine version {version} is not {MACHINE_VERSION}: install the same wg on both machines"
        ));
    }
    let reply = answer(&text, work);
    if work {
        return reply.map(|_| ());
    }
    println!("{}", json!(reply.unwrap_or_else(Reply::Failed)));
    Ok(())
}

fn answer(text: &str, work: bool) -> Result<Reply> {
    let envelope: Envelope = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if !envelope.path.is_absolute() || !envelope.job.effort.is_absolute() {
        return Err("the worktree and effort paths must be absolute".into());
    }
    // One path for the lock, the record, and Git: a link in the configured path or a retry with
    // the path of the receipt must find the same preparation.
    let path = match envelope.path.canonicalize() {
        Ok(path) => path,
        Err(_) => {
            let (Some(parent), Some(name)) = (envelope.path.parent(), envelope.path.file_name())
            else {
                return Err("invalid worktree path".into());
            };
            canonical(parent)?.join(name)
        }
    };
    let record = machine::home()
        .map_err(|e| e.to_string())?
        .join(".local/state/work-graph/prepare")
        .join(format!(
            "{}.json",
            mailbox::stable_id(&["prepare", &path.to_string_lossy()])
        ));
    if work {
        prepare(&envelope, &path, &record)?;
        return Ok(Reply::Running);
    }
    wait(&envelope, text, &record)
}

/// The receipt of a complete preparation. A lost reply gets it again with no new effect.
fn ready(saved: &Value, envelope: &Envelope) -> Option<Receipt> {
    (saved["dispatch"] == envelope.job.dispatch)
        .then(|| serde_json::from_value::<Receipt>(saved["receipt"].clone()).ok())
        .flatten()
        .filter(|receipt| receipt.path.is_dir())
}

/// Start the preparation unless it runs or is complete, and wait for its result.
fn wait(envelope: &Envelope, text: &str, record: &Path) -> Result<Reply> {
    let end = Instant::now() + Duration::from_secs(envelope.wait);
    let mut started = envelope.poll;
    let mut child = None::<std::process::Child>;
    loop {
        let stopped = match &mut child {
            Some(child) => child.try_wait().map_err(|e| e.to_string())?.is_some(),
            None => true,
        };
        let lock = machine::state_lock(record).map_err(|e| e.to_string())?;
        if stopped && lock.try_lock().is_ok() {
            let mut saved = machine::read_state(record).map_err(|e| e.to_string())?;
            if let Some(receipt) = ready(&saved, envelope) {
                return Ok(Reply::Ready(receipt));
            }
            // An error from before this command can be out of date, and one of another version
            // can show text of git.
            if saved["dispatch"] == envelope.job.dispatch
                && let Some(error) = saved["error"].as_str().map(str::to_owned)
            {
                saved["error"] = Value::Null;
                machine::save_state(record, &saved).map_err(|e| e.to_string())?;
                if started && saved["version"] == MACHINE_VERSION {
                    return Err(error);
                }
            }
            let log = record.with_extension("log");
            if child.is_some() {
                return Err(format!(
                    "the preparation stopped with no result: log {}",
                    log.display()
                ));
            }
            drop(lock);
            child = Some(detach(text, &log).map_err(|e| e.to_string())?);
            started = true;
        }
        if Instant::now() >= end {
            return Ok(Reply::Running);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The end of the SSH call must not end this process, so it shares no pipe or process group.
fn detach(text: &str, log: &Path) -> io::Result<std::process::Child> {
    let mut input = tempfile::tempfile()?;
    input.write_all(text.as_bytes())?;
    input.rewind()?;
    let log = fs::File::create(log)?;
    Command::new(std::env::current_exe()?)
        .args(["host", "prepare-worker", "--work"])
        .process_group(0)
        .stdin(Stdio::from(input))
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
}

/// The detached process. It holds the lock of the record until its result is saved.
fn prepare(envelope: &Envelope, path: &Path, record: &Path) -> Result<()> {
    let lock = machine::state_lock(record).map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    let mut saved = machine::read_state(record).map_err(|e| e.to_string())?;
    if ready(&saved, envelope).is_some() {
        return Ok(());
    }
    if saved["dispatch"] != envelope.job.dispatch {
        // A later job of the node uses the accepted worktree again.
        let base = if !envelope.setup && saved["branch"] == envelope.branch {
            saved["base"].take()
        } else {
            Value::Null
        };
        saved = json!({"path":path,"branch":envelope.branch,"dispatch":envelope.job.dispatch,"base":base});
    }
    saved["version"] = json!(MACHINE_VERSION);
    let mut save = |saved: &Value| machine::save_state(record, saved).map_err(|e| e.to_string());
    match run(envelope, path, &mut saved, &mut save) {
        Ok(receipt) => saved["receipt"] = json!(receipt),
        Err(error) => {
            eprintln!("{error}");
            saved["error"] = json!(error);
        }
    }
    save(&saved)
}

/// Each step reads the state of this machine first. The record keeps what the worktree cannot
/// show: the accepted base and the result of the setup.
fn run(
    envelope: &Envelope,
    path: &Path,
    saved: &mut Value,
    save: &mut impl FnMut(&Value) -> Result<()>,
) -> Result<Receipt> {
    let job = &envelope.job;
    let host = host::for_row(&json!({"host":job.host}))
        .filter(|host| host.name() != "orca")
        .ok_or_else(|| format!("unknown worker host {}", job.host))?;
    let repo = canonical(&envelope.repo)?;
    if origin(&repo)? != envelope.origin {
        return Err(format!(
            "{} is a clone of another repository: correct its origin, or `repo` of the machine in `herdr_machines`",
            repo.display()
        ));
    }
    checkout(&repo, envelope, path, saved, save)?;
    let path = canonical(path)?;
    crate::workflow::settings::safe_target(&path, ".wg/").map_err(|e| e.to_string())?;
    if let Some(parent) = &envelope.parent {
        worktree::track(&path, &envelope.branch, parent).map_err(|error| {
            failed(&format!("st branch track --parent {parent}"), &path, &error)
        })?;
    }
    if envelope.setup && !saved["setup"].is_string() {
        let ran = host.setup_worker(&path, &job.dispatch)?;
        saved["setup"] = json!(if ran { "ok" } else { "none" });
        save(saved)?;
    }
    apply_settings(&path, &envelope.agent);
    {
        let mailbox = Mailbox::at(&path);
        let _lock = mailbox.lock()?;
        if !Worker::at(&path)?.is_some_and(|worker| worker.dispatch == job.dispatch) {
            job.plan.save(&path)?;
            Worker {
                version: 1,
                host: job.host.clone(),
                effort: job.effort.clone(),
                node: job.plan.key.clone(),
                dispatch: job.dispatch.clone(),
                job: None,
            }
            .save(&path)?;
        }
        mailbox::write_job_text(&path, &envelope.spec, &job.dispatch)?;
        mailbox.receive(&mailbox::job_message(
            &path,
            &job.dispatch,
            &job.dispatch,
            Kind::Job,
        ))?;
    }
    host.trust_worker(&envelope.agent, &path)?;
    Ok(Receipt {
        head: git(&path, &["rev-parse", "HEAD"])?,
        setup: saved["setup"].as_str().unwrap_or("none").into(),
        path,
    })
}

/// Find the worktree of the branch, or create it from the pushed base. A worktree counts only
/// after its branch was compared with the base that origin has now.
fn checkout(
    repo: &Path,
    envelope: &Envelope,
    path: &Path,
    saved: &mut Value,
    save: &mut impl FnMut(&Value) -> Result<()>,
) -> Result<()> {
    let reference = format!("refs/heads/{}", envelope.branch);
    git(repo, &["check-ref-format", &reference])?;
    let listed = git(repo, &["worktree", "list", "--porcelain", "-z"])?;
    let existing = listed.split("\0\0").find_map(|block| {
        let mut fields = block.split('\0');
        let path = fields.next()?.strip_prefix("worktree ")?;
        fields
            .any(|field| field.strip_prefix("branch ") == Some(&reference))
            .then(|| PathBuf::from(path))
    });
    if let Some(existing) = &existing {
        let existing = canonical(existing)?;
        if existing != path {
            return Err(format!(
                "{} is checked out in {}",
                envelope.branch,
                existing.display()
            ));
        }
        if saved["base"].is_string() {
            return Ok(());
        }
    } else if path.exists() {
        return Err(format!(
            "{} exists and is not the worktree of {}",
            path.display(),
            envelope.branch
        ));
    }
    let base = envelope
        .base
        .strip_prefix("origin/")
        .filter(|base| git(repo, &["check-ref-format", "--branch", base]).is_ok())
        .ok_or_else(|| format!("invalid base {}", envelope.base))?;
    let pushed = format!("refs/heads/{base}");
    let upstream = format!("refs/remotes/origin/{base}");
    // Only this fetch proves the base: a remote-tracking ref can be old or deleted on origin.
    let refspec = format!("+{pushed}:{upstream}");
    if let Err(error) = git(
        repo,
        &[
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "origin",
            &refspec,
        ],
    ) {
        return Err(
            match crate::jobs::git(repo, &["ls-remote", "origin", &pushed]) {
                Ok(found) if found.is_empty() => format!(
                    "origin/{base} is missing: push {base} before you place a node above it on another machine"
                ),
                Ok(_) => error,
                Err(error) => no_origin_access(&error),
            },
        );
    }
    let commit = git(repo, &["rev-parse", "--verify", &upstream])?;
    let branch_exists = git(repo, &["show-ref", "--verify", "--quiet", &reference]).is_ok();
    if branch_exists {
        git(repo, &["merge-base", "--is-ancestor", &commit, &reference])
            .map_err(|_| format!("{} does not contain origin/{base}", envelope.branch))?;
    }
    if let Some(parent) = &envelope.parent {
        local_branch(repo, parent)?;
    }
    if envelope.local_base {
        local_branch(repo, base)?;
        follow_parent(repo, base)?;
    }
    if existing.is_none() {
        let path = path.to_str().ok_or("invalid worktree path")?;
        let mut args = vec!["worktree", "add"];
        if branch_exists {
            args.extend(["--", path, &envelope.branch]);
        } else {
            args.extend(["--no-track", "-b", &envelope.branch, "--", path, &commit]);
        }
        git(repo, &args)?;
        saved["setup"] = Value::Null;
    }
    saved["base"] = json!(commit);
    save(saved)
}

fn local_branch(repo: &Path, branch: &str) -> Result<()> {
    worktree::fetch_shared_parent(repo, branch)
        .map_err(|error| failed(&format!("git fetch origin {branch}:{branch}"), repo, &error))
}

/// The worker compares its work with this local branch, so it must be the pushed one.
fn follow_parent(repo: &Path, parent: &str) -> Result<()> {
    let (local, remote) = (
        format!("refs/heads/{parent}"),
        format!("refs/remotes/origin/{parent}"),
    );
    if git(repo, &["rev-parse", &local])? == git(repo, &["rev-parse", &remote])? {
        return Ok(());
    }
    // Git refuses this for a checked-out branch and for a branch with other commits.
    git(repo, &["fetch", ".", &format!("{remote}:{local}")])
        .map(|_| ())
        .map_err(|error| format!("{parent} differs from origin/{parent}: {error}"))
}

fn apply_settings(path: &Path, agent: &str) {
    let result = crate::state::Config::discover().and_then(|config| {
        let values = &config.settings()["worker_settings"][agent];
        if values.as_object().is_none_or(serde_json::Map::is_empty) {
            return Ok(false);
        }
        crate::workflow::write_agent_settings(path, agent, values, true)
    });
    if let Err(error) = result {
        eprintln!("warning: worker_settings: {error}; the worker starts without them");
    }
}

/// Print one JSON row, and stop on a closed output.
fn row(value: Value) -> Result<()> {
    writeln!(io::stdout(), "{value}").map_err(|e| e.to_string())
}

fn worker(path: &Path) -> Result<Worker> {
    Worker::at(path)?.ok_or_else(|| "the worktree has no worker file".into())
}

/// Print the outbox of each worktree and move nothing. A last row for each worktree has the
/// count, so that a cut reply cannot look like an empty outbox. Mail that cannot be read gives
/// an error in place of the count, because it can be a result.
pub(crate) fn export(worktrees: &[PathBuf]) -> Result<()> {
    for path in worktrees {
        let messages = worker(path).and_then(|worker| {
            let mailbox = Mailbox::at(path);
            let _lock = mailbox.lock()?;
            mailbox.queued(&worker.dispatch, COORDINATOR)
        });
        match messages {
            Ok((messages, problems)) => {
                for message in &messages {
                    row(json!({"worktree":path,"message":message}))?;
                }
                if problems.is_empty() {
                    row(json!({"worktree":path,"count":messages.len()}))?;
                } else {
                    row(json!({"worktree":path,"error":problems.join("; ")}))?;
                }
            }
            Err(error) => row(json!({"worktree":path,"error":error}))?,
        }
    }
    Ok(())
}

/// Move the named messages to `sent/`. A bad pair does not hold the others.
pub(crate) fn ack(pairs: &[String]) -> Result<()> {
    let mut failed = 0;
    for pair in pairs {
        let result = pair
            .rsplit_once(':')
            .ok_or_else(|| "use <worktree>:<id>".to_owned())
            .and_then(|(path, id)| {
                let path = Path::new(path);
                worker(path)?;
                let mailbox = Mailbox::at(path);
                let _lock = mailbox.lock()?;
                mailbox.mark_sent(id)
            });
        if let Err(error) = result {
            eprintln!("{pair}: {error}");
            failed += 1;
        }
    }
    if failed > 0 {
        return Err(format!("{failed} message(s) not acknowledged"));
    }
    Ok(())
}

/// Save each message of stdin by its ID, and print one row for each.
pub(crate) fn import() -> Result<()> {
    for line in io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let input: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        let id = input["message"]["id"].as_str().unwrap_or(CLOSED);
        let mut reply = json!({"worktree":input["worktree"],"id":id});
        match save(&input) {
            Ok(read) if id == CLOSED => reply["read"] = json!(read),
            Ok(_) => (),
            Err(error) => reply["error"] = json!(error),
        }
        row(reply)?;
    }
    Ok(())
}

/// The field of a line that closes jobs, and its confirmation name. It has no message ID.
pub(super) const CLOSED: &str = "closed";

/// Return the jobs of a close line that the worker had already read.
fn save(input: &Value) -> Result<Vec<String>> {
    let path = Path::new(input["worktree"].as_str().ok_or("missing worktree")?);
    if input["message"].is_null() {
        let jobs: BTreeSet<String> =
            serde_json::from_value(input[CLOSED].clone()).map_err(|e| e.to_string())?;
        let worker = worker(path)?;
        if input["dispatch"] != worker.dispatch {
            return Err("the worktree has another worker".into());
        }
        let mailbox = Mailbox::at(path);
        let _lock = mailbox.lock()?;
        return mailbox.close_jobs(&worker.dispatch, &jobs);
    }
    let mut message: Message =
        serde_json::from_value(input["message"].clone()).map_err(|e| e.to_string())?;
    let mailbox = Mailbox::at(path);
    let worker = worker(path)?;
    let _lock = mailbox.lock()?;
    if message.from != COORDINATOR
        || message.to != worker.dispatch
        || message.dispatch != worker.dispatch
    {
        return Err(format!("mail {} is for another worker", message.id));
    }
    // A closed job has its read receipt before it arrives.
    if mailbox.has_received(&message.id)? || message.kind.is_job() && mailbox.was_read(&message)? {
        return Ok(Vec::new());
    }
    // A job names its files before the message can be read.
    if let Some(files) = message
        .body
        .as_object_mut()
        .and_then(|body| body.remove("files"))
    {
        let files: JobFiles = serde_json::from_value(files).map_err(|e| e.to_string())?;
        files.plan.save(path)?;
        mailbox::write_job_text(path, &files.spec, &message.id)?;
    }
    mailbox.receive(&message)?;
    Ok(Vec::new())
}

/// What `wg done` needs from this checkout, for a worker whose coordinator is on another machine.
pub(crate) fn done_receipt(path: &Path, key: &str) -> Result<Option<Value>> {
    let plan = PlanCopy::dir(path);
    if !plan.join(".wg/plan.json").is_file() {
        return Ok(None);
    }
    let evidence = plan.join(".wg/evidence").join(format!("{key}.json"));
    let evidence = match fs::read(&evidence) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Value::Null,
        Err(error) => return Err(error.to_string()),
    };
    Ok(Some(json!({
        "head": git(path, &["rev-parse", "HEAD"])?,
        "clean": git(path, &["status", "--porcelain"])?.is_empty(),
        "evidence": evidence,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_origin_identity_has_no_user_token_or_scheme() {
        for url in [
            "git@example.invalid:Owner/repo.git",
            "https://user:token@example.invalid/owner/repo",
            "https://example.invalid/owner/repo.git/",
            "ssh://git@example.invalid:22/owner/repo.git",
            "https://example.invalid/owner/repo.git?key=token",
        ] {
            assert_eq!(
                identity(url).as_deref(),
                Some("example.invalid/owner/repo"),
                "{url}"
            );
        }
        for url in ["/srv/repo.git", "file:///srv/owner/repo.git", "repo"] {
            assert_eq!(identity(url), None, "{url}");
        }
    }
}
