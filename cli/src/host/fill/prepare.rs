//! The commands that a coordinator on another machine runs here through SSH. Each one can run
//! again after a lost reply: it reads the state of this machine first and repeats no effect.
use super::mailbox::{
    self, COORDINATOR, JobFiles, Kind, Mailbox, Message, PROTOCOL_VERSION, PlanCopy, Worker,
    canonical,
};
use crate::{
    automation::machine,
    host,
    jobs::{git, worktree},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, String>;

/// The input of `wg host prepare-worker`, one JSON object on stdin.
#[derive(Deserialize, Serialize)]
pub(super) struct Envelope {
    pub protocol: u8,
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    /// The commit to start from: `origin/<branch>`.
    pub base: String,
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
pub(super) struct Receipt {
    pub path: PathBuf,
    pub head: String,
    pub setup: String,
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
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    (!host.is_empty() && !host.contains('/') && path.contains('/'))
        .then(|| format!("{host}/{path}").to_lowercase())
}

pub(in crate::host) fn command() -> Result<()> {
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    let version = serde_json::from_str::<Value>(&text).map_err(|e| e.to_string())?["protocol"]
        .as_u64()
        .unwrap_or_default();
    if version != u64::from(PROTOCOL_VERSION) {
        return Err(format!(
            "mail protocol {version} is not {PROTOCOL_VERSION}: install the same wg on both machines"
        ));
    }
    let envelope: Envelope = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let receipt = run(&envelope)?;
    println!("{}", json!(receipt));
    Ok(())
}

fn run(envelope: &Envelope) -> Result<Receipt> {
    let job = &envelope.job;
    let host = host::for_row(&json!({"host":job.host}))
        .filter(|host| host.name() != "orca")
        .ok_or_else(|| format!("unknown worker host {}", job.host))?;
    if !envelope.path.is_absolute() || !job.effort.is_absolute() {
        return Err("the worktree and effort paths must be absolute".into());
    }
    let repo = canonical(&envelope.repo)?;
    let identity = origin(&repo)?;
    if identity != envelope.origin {
        return Err(format!(
            "{} is a clone of {identity}, not of {}",
            repo.display(),
            envelope.origin
        ));
    }
    // The setup result is the only step that the worktree itself cannot show.
    let record = machine::home()
        .map_err(|e| e.to_string())?
        .join(".local/state/work-graph/prepare")
        .join(format!(
            "{}.json",
            mailbox::stable_id(&["prepare", &envelope.path.to_string_lossy()])
        ));
    let lock = machine::state_lock(&record).map_err(|e| e.to_string())?;
    lock.try_lock().map_err(|_| {
        "an earlier preparation of this worktree still runs: run the same command later".to_owned()
    })?;
    let path = checkout(&repo, envelope)?;
    crate::workflow::settings::safe_target(&path, ".wg/").map_err(|e| e.to_string())?;
    if let Some(parent) = &envelope.parent {
        worktree::track(&path, &envelope.branch, parent)?;
    }
    let mut saved = machine::read_state(&record).map_err(|e| e.to_string())?;
    if saved["dispatch"] != job.dispatch || saved["path"] != json!(path) {
        saved = json!({"path":path,"branch":envelope.branch,"dispatch":job.dispatch});
    }
    if envelope.setup && !saved["setup"].is_string() {
        let ran = host.setup_worker(&path, &job.dispatch)?;
        saved["setup"] = json!(if ran { "ok" } else { "none" });
        machine::save_state(&record, &saved).map_err(|e| e.to_string())?;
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

/// Find the worktree of the branch, or create it from the pushed base.
fn checkout(repo: &Path, envelope: &Envelope) -> Result<PathBuf> {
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
    if let Some(existing) = existing {
        let path = canonical(&existing)?;
        if envelope.path.canonicalize().ok().as_ref() != Some(&path) {
            return Err(format!(
                "{} is checked out in {}",
                envelope.branch,
                path.display()
            ));
        }
        return Ok(path);
    }
    if envelope.path.exists() {
        return Err(format!(
            "{} exists and is not the worktree of {}",
            envelope.path.display(),
            envelope.branch
        ));
    }
    let base = envelope
        .base
        .strip_prefix("origin/")
        .filter(|base| git(repo, &["check-ref-format", "--branch", base]).is_ok())
        .ok_or_else(|| format!("invalid base {}", envelope.base))?;
    git(repo, &["fetch", "--no-recurse-submodules", "origin"])?;
    let upstream = format!("refs/remotes/origin/{base}");
    git(repo, &["show-ref", "--verify", "--quiet", &upstream]).map_err(|_| {
        format!(
            "origin/{base} is missing: push {base} before you place a node above it on another machine"
        )
    })?;
    if let Some(parent) = &envelope.parent {
        worktree::fetch_shared_parent(repo, parent)?;
        if parent == base {
            follow_parent(repo, parent)?;
        }
    }
    let path = envelope.path.to_str().ok_or("invalid worktree path")?;
    let mut args = vec!["worktree", "add"];
    if git(repo, &["show-ref", "--verify", "--quiet", &reference]).is_ok() {
        args.extend(["--", path, &envelope.branch]);
    } else {
        args.extend(["--no-track", "-b", &envelope.branch, "--", path, &upstream]);
    }
    git(repo, &args)?;
    let path = canonical(&envelope.path)?;
    git(&path, &["merge-base", "--is-ancestor", &upstream, "HEAD"])
        .map_err(|_| format!("{} does not contain origin/{base}", envelope.branch))?;
    Ok(path)
}

/// The worker compares its work with the local parent branch, so that branch must be the pushed one.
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
/// count, so that a cut reply cannot look like an empty outbox.
pub(crate) fn export(worktrees: &[PathBuf]) -> Result<()> {
    for path in worktrees {
        let messages = worker(path).and_then(|worker| {
            let mailbox = Mailbox::at(path);
            let _lock = mailbox.lock()?;
            mailbox.queued(&worker.dispatch, COORDINATOR)
        });
        match messages {
            Ok(messages) => {
                for message in &messages {
                    row(json!({"worktree":path,"message":message}))?;
                }
                row(json!({"worktree":path,"count":messages.len()}))?;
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
        let mut reply = json!({"worktree":input["worktree"],"id":input["message"]["id"]});
        if let Err(error) = save(&input) {
            reply["error"] = json!(error);
        }
        row(reply)?;
    }
    Ok(())
}

fn save(input: &Value) -> Result<()> {
    let path = Path::new(input["worktree"].as_str().ok_or("missing worktree")?);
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
    if mailbox.has_received(&message.id)? {
        return Ok(());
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
    mailbox.receive(&message)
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
