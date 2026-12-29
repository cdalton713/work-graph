use crate::automation::machine::{save_state, state_lock};
use chrono::Utc;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

pub(crate) const COORDINATOR: &str = "coordinator";
/// `wg mail version` prints this number. Two machines exchange mail only when it is the same.
pub(crate) const PROTOCOL_VERSION: u8 = 1;
pub(super) const PROTOCOL: &str =
    include_str!("../../../../skills/work-graph/references/worker-protocol.md");
pub(super) const FIRST_PROMPT: &str = "wg: new job (work-graph worker protocol). Run wg mail read.";

type Result<T> = std::result::Result<T, String>;

pub(crate) fn canonical(dir: &Path) -> Result<PathBuf> {
    dir.canonicalize()
        .map_err(|e| format!("{}: {e}", dir.display()))
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Job,
    Accepted,
    Question,
    Escalation,
    WorkerDone,
    Reply,
    FollowUp,
    PageReply,
    Read,
}

impl Kind {
    /// A message that starts work.
    pub(crate) fn is_job(self) -> bool {
        matches!(self, Self::Job | Self::FollowUp)
    }

    pub(crate) fn gets_read_receipt(self) -> bool {
        matches!(
            self,
            Self::Job
                | Self::FollowUp
                | Self::Reply
                | Self::PageReply
                | Self::Question
                | Self::Escalation
        )
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Message {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub from: String,
    pub to: String,
    pub dispatch: String,
    pub in_reply_to: Option<String>,
    pub created_at: String,
    pub body: Value,
}

impl Message {
    pub(crate) fn new(
        id: String,
        kind: Kind,
        dispatch: &str,
        to_worker: bool,
        body: Value,
    ) -> Self {
        let (from, to) = if to_worker {
            (COORDINATOR, dispatch)
        } else {
            (dispatch, COORDINATOR)
        };
        Self {
            id,
            kind,
            from: from.into(),
            to: to.into(),
            dispatch: dispatch.into(),
            in_reply_to: None,
            created_at: Utc::now().to_rfc3339(),
            body,
        }
    }

    pub(crate) fn worker_row<'a>(&self, km: &'a Value, host: &str) -> Option<(&'a str, &'a Value)> {
        if self.to != COORDINATOR || self.from != self.dispatch {
            return None;
        }
        super::super::rows(km)
            .find(|(name, _, row)| *name == host && row["dispatch"] == self.dispatch)
            .map(|(_, key, row)| (key, row))
    }

    /// Whether the worker still needs this message. A job that is settled, replaced or already
    /// answered starts no work. Other mail always goes to the worker.
    fn wanted(&self, row: &Value, answered: Option<&str>) -> bool {
        !self.kind.is_job() || job_state(row, &self.id).is_open() && answered != Some(&self.id)
    }

    /// The state of the job that this result is from.
    pub(crate) fn completion(&self, row: &Value) -> JobState {
        self.body["job"]
            .as_str()
            .map_or(JobState::Superseded, |job| job_state(row, job))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobState {
    /// The start of the job is not recorded. A resume adopts the job, and then `wg done`
    /// can settle it.
    Pending,
    /// The run row names the job as current.
    Adopted,
    /// A later job replaced this one.
    Superseded,
    /// `wg done` settled the job.
    Settled,
}

impl JobState {
    /// Only an open job can start, go to a worker, or wake it.
    pub(crate) fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Adopted)
    }

    /// Why `wg done` cannot settle a job in this state.
    pub(crate) fn refusal(self) -> &'static str {
        match self {
            Self::Pending => {
                "the start of this job is not recorded; run the same wg claim --send again or wg dispatch --run, then wg done"
            }
            Self::Adopted => "the job is current",
            Self::Superseded => "from an earlier job",
            Self::Settled => "job already settled",
        }
    }
}

pub(crate) struct CurrentJob<'a> {
    pub id: &'a str,
    pub state: JobState,
}

/// The one job of a run row whose result counts. Only this function chooses between the job
/// fields of the row. From the reservation of a job until its start is recorded, only that
/// job counts. The first job of a worker is reserved in `mail_job` with the worker's name.
pub(crate) fn current_job(row: &Value) -> Option<CurrentJob<'_>> {
    let starting = row["state"] == "starting";
    if starting && let Some(id) = row["mail_pending"].as_str() {
        return Some(CurrentJob {
            id,
            state: JobState::Pending,
        });
    }
    let id = row["mail_job"].as_str()?;
    let state = if row["mail_settled"] == id {
        JobState::Settled
    } else if starting && row["mail_start"] == id {
        JobState::Pending
    } else {
        JobState::Adopted
    };
    Some(CurrentJob { id, state })
}

pub(crate) fn job_state(row: &Value, job: &str) -> JobState {
    match current_job(row) {
        Some(current) if current.id == job => current.state,
        _ if row["mail_job"] == job && row["mail_settled"] == job => JobState::Settled,
        _ => JobState::Superseded,
    }
}

/// Record that the given job of the row is settled.
pub(crate) fn settle(row: &mut Value, job: &str) {
    row["mail_job"] = json!(job);
    row["mail_settled"] = json!(job);
}

/// A `worker_done` that `wg done` has not settled.
pub(crate) struct Unsettled {
    pub id: String,
    pub job: String,
    /// The start of its job is not recorded.
    pub pending: bool,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Worker {
    pub version: u8,
    pub host: String,
    pub effort: PathBuf,
    pub node: String,
    pub dispatch: String,
    pub job: Option<String>,
}

impl Worker {
    pub(crate) fn at(dir: &Path) -> Result<Option<Self>> {
        let worker: Option<Self> = read(&dir.join(".wg/worker.json"))?;
        if let Some(w) = &worker
            && (w.version != 1
                || w.host == "orca"
                || !w.effort.is_absolute()
                || !valid_id(&w.dispatch)
                || w.job.as_deref().is_some_and(|id| !valid_id(id)))
        {
            return Err(format!("invalid worker file in {}", dir.display()));
        }
        Ok(worker)
    }

    pub(crate) fn save(&self, dir: &Path) -> Result<()> {
        save(&dir.join(".wg/worker.json"), self)
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Job {
    pub protocol: u8,
    pub job: String,
    pub dispatch: String,
    pub spec: PathBuf,
}

/// The files that a job needs on a machine without the plan worktree. They travel in the body of
/// the job message, and the import writes them before it saves the message.
#[derive(Deserialize, Serialize)]
pub(crate) struct JobFiles {
    pub spec: String,
    pub plan: PlanCopy,
}

/// The plan and run row of one node, for the `wg` commands of its worker's push checks.
#[derive(Deserialize, Serialize)]
pub(crate) struct PlanCopy {
    pub key: String,
    pub plan: Value,
    pub keymap: Value,
    pub dispatch_spec: Option<String>,
}

impl PlanCopy {
    /// The plan directory of a worker worktree on another machine. It is inside `.wg`, so that
    /// Git ignores it and `wg` does not change `.gitignore` for it.
    pub(crate) fn dir(worktree: &Path) -> PathBuf {
        worktree.join(".wg/plan")
    }

    pub(super) fn save(&self, worktree: &Path) -> Result<()> {
        if Path::new(&self.key)
            .file_name()
            .and_then(|name| name.to_str())
            != Some(&*self.key)
        {
            return Err(format!("invalid key {}", self.key));
        }
        let folder = Self::dir(worktree).join(".wg");
        save(&folder.join("plan.json"), &self.plan)?;
        save(&folder.join("keymap.json"), &self.keymap)?;
        if let Some(spec) = &self.dispatch_spec {
            crate::jobs::launch::write_spec(
                &folder.join("specs").join(format!("{}.md", self.key)),
                spec,
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Effect {
    Done,
    Move,
    Claim,
    Reply,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EffectState {
    Acting,
    Done,
    Stale,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Handled {
    pub effect: Effect,
    pub state: EffectState,
}

pub(crate) fn random_id() -> String {
    format!("{:012x}", fastrand::u64(0..1 << 48))
}

pub(crate) fn stable_id(parts: &[&str]) -> String {
    let digest = Sha256::digest(serde_json::to_vec(parts).expect("string slice serializes"));
    format!("{digest:x}")[..12].to_owned()
}

fn valid_id(id: &str) -> bool {
    let id = id.strip_prefix("r-").unwrap_or(id);
    let id = id.strip_prefix("wg-").unwrap_or(id);
    id.len() == 12
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let data = serde_json::to_value(value).map_err(|e| e.to_string())?;
    save_state(path, &data).map_err(|e| format!("{}: {e}", path.display()))
}

pub(crate) struct Mailbox(PathBuf);

impl Mailbox {
    pub(crate) fn at(worktree: &Path) -> Self {
        Self(worktree.join(".wg/mail"))
    }

    pub(crate) fn lock(&self) -> Result<fs::File> {
        let lock = state_lock(&self.0.join("mail")).map_err(|e| e.to_string())?;
        lock.lock().map_err(|e| e.to_string())?;
        Ok(lock)
    }

    fn file(&self, folder: &str, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            return Err(format!("invalid mail id {id}"));
        }
        Ok(self.0.join(folder).join(format!("{id}.json")))
    }

    fn has(&self, folder: &str, id: &str) -> Result<bool> {
        self.file(folder, id)?
            .try_exists()
            .map_err(|e| e.to_string())
    }

    /// Whether the message is in the inbox. For a worker on another machine, its read
    /// receipt in the coordinator inbox shows that it read a job.
    pub(crate) fn has_received(&self, id: &str) -> Result<bool> {
        self.has("in", id)
    }

    /// The outgoing messages from one sender to one recipient, oldest first, and what this
    /// outbox could not read. With a problem, the list is not complete.
    pub(super) fn queued(&self, from: &str, to: &str) -> Result<(Vec<Message>, Vec<String>)> {
        let (mut messages, problems) = self.scan("out")?;
        messages.retain(|message| message.from == from && message.to == to);
        Ok((messages, problems))
    }

    /// Split the queued mail for one worker: what it needs, and jobs that it must not get.
    pub(super) fn for_worker(
        &self,
        row: &Value,
        messages: Vec<Message>,
    ) -> Result<(Vec<Message>, Vec<Message>)> {
        let answered = self.unsettled_done(row)?.map(|done| done.job);
        Ok(messages
            .into_iter()
            .partition(|message| message.wanted(row, answered.as_deref())))
    }

    /// The exact spec of one job, saved before its ID is reserved in the run row.
    fn spec_file(&self, job: &str) -> Result<PathBuf> {
        if !valid_id(job) {
            return Err(format!("invalid job id {job}"));
        }
        Ok(self.0.join("specs").join(format!("{job}.md")))
    }

    pub(super) fn save_spec(&self, job: &str, source: &Path) -> Result<PathBuf> {
        let path = self.spec_file(job)?;
        if !path.try_exists().map_err(|e| e.to_string())? {
            let body = fs::read_to_string(source)
                .map_err(|e| format!("the saved job spec is missing: {}: {e}", source.display()))?;
            crate::jobs::launch::write_spec(&path, body.strip_suffix('\n').unwrap_or(&body))?;
        }
        Ok(path)
    }

    pub(super) fn spec(&self, job: &str) -> Result<Option<PathBuf>> {
        Ok(Some(self.spec_file(job)?).filter(|path| path.is_file()))
    }

    /// The closed jobs of a worker on another machine that it can still find unread there.
    pub(super) fn closing(&self, row: &Value) -> Result<BTreeSet<String>> {
        let mut jobs: BTreeSet<_> = self
            .outgoing()?
            .into_iter()
            .filter(|message| message.to == row["dispatch"] && message.kind.is_job())
            .map(|message| message.id)
            .chain(row["mail_settled"].as_str().map(str::to_owned))
            .filter(|job| !job_state(row, job).is_open())
            .collect();
        let mut unread = BTreeSet::new();
        while let Some(job) = jobs.pop_first() {
            if !self.has_received(&format!("r-{job}"))? {
                unread.insert(job);
            }
        }
        Ok(unread)
    }

    /// The machine of the worker confirmed that these jobs are closed there.
    pub(super) fn record_closed(&self, worker: &str, jobs: &BTreeSet<String>) -> Result<()> {
        for job in jobs {
            let mut receipt =
                Message::new(format!("r-{job}"), Kind::Read, worker, false, Value::Null);
            receipt.in_reply_to = Some(job.clone());
            self.receive(&receipt)?;
            if self.has("out", job)? {
                self.mark_sent(job)?;
            }
            self.import_answered(job)?;
        }
        Ok(())
    }

    /// Close the named jobs of a worker on this machine, and no other job. The read receipt is
    /// the mark, so a job that arrives later stays closed too.
    pub(super) fn close_jobs(&self, worker: &str, jobs: &BTreeSet<String>) -> Result<()> {
        for job in jobs {
            self.receipt(&Message::new(
                job.clone(),
                Kind::FollowUp,
                worker,
                true,
                Value::Null,
            ))?;
        }
        Ok(())
    }

    /// The import of this job starts now, and its answer can get lost.
    pub(super) fn import_starts(&self, job: &str) -> Result<()> {
        save(&self.file("unconfirmed", job)?, &Value::Null)
    }

    /// The machine of the worker answered: it has the job, or it refused it.
    pub(super) fn import_answered(&self, job: &str) -> Result<()> {
        match fs::remove_file(self.file("unconfirmed", job)?) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.to_string()),
            _ => Ok(()),
        }
    }

    /// The open job of a row that its worker on another machine may or may not have. The job
    /// lock of the effort keeps this answer true, because each import of a job starts under it.
    pub(super) fn unconfirmed<'a>(&self, row: &'a Value) -> Result<Option<&'a str>> {
        match current_job(row) {
            Some(job) if job.state.is_open() && self.has("unconfirmed", job.id)? => {
                Ok(Some(job.id))
            }
            _ => Ok(None),
        }
    }

    /// Move a delivered message out of the outbox. A repeated call has no effect.
    pub(super) fn mark_sent(&self, id: &str) -> Result<()> {
        if !self.has("out", id)? {
            return if self.has("sent", id)? {
                Ok(())
            } else {
                Err(format!("mail {id} is not in the outbox"))
            };
        }
        fs::create_dir_all(self.0.join("sent")).map_err(|e| e.to_string())?;
        fs::rename(self.file("out", id)?, self.file("sent", id)?).map_err(|e| e.to_string())
    }

    /// Whether the worker of a row on another machine has delivered mail with no read receipt.
    /// A start saves its job on that machine directly, so only the row names every job.
    pub(super) fn unread_by(&self, row: &Value) -> Result<bool> {
        if let Some(job) = current_job(row).filter(|job| job.state == JobState::Adopted)
            && row["state"] == "running"
            && !self.has("out", job.id)?
            && !self.has_received(&format!("r-{}", job.id))?
            && self.unsettled_done(row)?.is_none()
        {
            return Ok(true);
        }
        for message in self.messages("sent")? {
            if message.to == row["dispatch"]
                && message.kind.gets_read_receipt()
                && !message.kind.is_job()
                && !self.has_received(&format!("r-{}", message.id))?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The time of the last nudge of a worker on another machine.
    pub(super) fn remote_nudged_at(&self, dispatch: &str) -> Result<Option<i64>> {
        read(&self.0.join(format!("nudged_at-{dispatch}.json")))
    }

    pub(super) fn record_remote_nudge(&self, dispatch: &str, at: i64) -> Result<()> {
        save(&self.0.join(format!("nudged_at-{dispatch}.json")), &at)
    }

    /// The readable messages of a folder. A bad file does not hold the others.
    fn messages(&self, folder: &str) -> Result<Vec<Message>> {
        let (messages, problems) = self.scan(folder)?;
        for problem in problems {
            eprintln!("warn mail: {problem}");
        }
        Ok(messages)
    }

    /// Every message of a folder. A file that cannot be read can hold a result, so it is an
    /// error here and never looks like an empty folder.
    fn complete(&self, folder: &str) -> Result<Vec<Message>> {
        let (messages, problems) = self.scan(folder)?;
        if problems.is_empty() {
            Ok(messages)
        } else {
            Err(problems.join("; "))
        }
    }

    fn scan(&self, folder: &str) -> Result<(Vec<Message>, Vec<String>)> {
        let dir = self.0.join(folder);
        let files = match fs::read_dir(&dir) {
            Ok(files) => files,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        };
        let mut messages = Vec::new();
        let mut problems = Vec::new();
        for file in files {
            let path = match file {
                Ok(entry) => entry.path(),
                Err(error) => {
                    problems.push(format!("{}: {error}", dir.display()));
                    continue;
                }
            };
            if path.extension().is_none_or(|suffix| suffix != "json") {
                continue;
            }
            match read::<Message>(&path) {
                Ok(Some(message))
                    if self
                        .file(folder, &message.id)
                        .is_ok_and(|file| file == path) =>
                {
                    messages.push(message)
                }
                Ok(Some(_)) => problems.push(format!(
                    "{}: mail id does not match the file name",
                    path.display()
                )),
                Ok(None) => (),
                Err(error) => problems.push(error),
            }
        }
        messages.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
        Ok((messages, problems))
    }

    pub(crate) fn inbox(&self) -> Result<Vec<Message>> {
        self.messages("in")
    }

    /// Classify terminal completions under the coordinator mailbox lock.
    pub(crate) fn coordinator_inbox(
        &self,
        km: &Value,
        host: &str,
    ) -> Result<(Vec<Message>, BTreeMap<String, Handled>)> {
        let messages = self.inbox()?;
        let mut handled = self.handled()?;
        let mut changed = false;
        for message in messages.iter().filter(|m| m.kind == Kind::WorkerDone) {
            let entry = handled.get(&message.id);
            if entry.is_some_and(|entry| {
                entry.effect != Effect::Done || entry.state != EffectState::Acting
            }) {
                continue;
            }
            let row = message
                .worker_row(km, host)
                .map_or(&Value::Null, |(_, row)| row);
            let state = match message.completion(row) {
                JobState::Settled if entry.is_some() => EffectState::Done,
                JobState::Settled | JobState::Superseded => EffectState::Stale,
                _ => continue,
            };
            handled.insert(
                message.id.clone(),
                Handled {
                    effect: Effect::Done,
                    state,
                },
            );
            changed = true;
        }
        if changed {
            save(&self.0.join("handled.json"), &handled)?;
        }
        Ok((messages, handled))
    }

    pub(crate) fn received(&self, id: &str) -> Result<Message> {
        let message: Message = read(&self.file("in", id)?)?
            .ok_or_else(|| format!("mail {id} is missing from the inbox"))?;
        if message.id != id {
            return Err(format!("mail {id} has a different id in its body"));
        }
        Ok(message)
    }

    pub(crate) fn outgoing(&self) -> Result<Vec<Message>> {
        let mut messages = self.messages("out")?;
        messages.extend(self.messages("sent")?);
        Ok(messages)
    }

    pub(crate) fn sent_or_queued(&self, id: &str) -> Result<bool> {
        Ok(self.has("out", id)? || self.has("sent", id)?)
    }

    pub(crate) fn enqueue(&self, message: &Message) -> Result<bool> {
        if self.sent_or_queued(&message.id)? {
            return Ok(false);
        }
        save(&self.file("out", &message.id)?, message)?;
        Ok(true)
    }

    pub(crate) fn receive(&self, message: &Message) -> Result<()> {
        if !self.has_received(&message.id)?
            && !self.has("sent", &message.id)?
            && !self.handled()?.contains_key(&message.id)
        {
            save(&self.file("in", &message.id)?, message)?;
        }
        Ok(())
    }

    fn deliver(&self, from: &str, receive: impl Fn(&Message) -> Result<bool>) -> Result<()> {
        for message in self.messages("out")? {
            if message.from != from {
                return Err(format!("mail {} is in the wrong outbox", message.id));
            }
            if !receive(&message)? {
                continue;
            }
            self.mark_sent(&message.id)?;
        }
        Ok(())
    }

    /// The `worker_done` from the row's worker for its pending or adopted job that
    /// `wg done` has not settled yet. A restart first would make it stale.
    fn unsettled_done(&self, row: &Value) -> Result<Option<Unsettled>> {
        let handled = self.handled()?;
        Ok(current_done(self.complete("in")?, row, |id| {
            handled.get(id).is_none_or(|entry| {
                entry.effect == Effect::Done && entry.state == EffectState::Acting
            })
        }))
    }

    pub(crate) fn handled(&self) -> Result<BTreeMap<String, Handled>> {
        Ok(read(&self.0.join("handled.json"))?.unwrap_or_default())
    }

    /// Remove an effect that is still acting, so that another command can bind the mail.
    pub(crate) fn unmark_acting(&self, id: &str, effect: Effect) -> Result<()> {
        let mut handled = self.handled()?;
        if handled
            .get(id)
            .is_some_and(|entry| entry.effect == effect && entry.state == EffectState::Acting)
        {
            handled.remove(id);
            save(&self.0.join("handled.json"), &handled)?;
        }
        Ok(())
    }

    pub(crate) fn mark(&self, id: &str, effect: Effect, state: EffectState) -> Result<()> {
        let mut handled = self.handled()?;
        handled.insert(id.into(), Handled { effect, state });
        save(&self.0.join("handled.json"), &handled)
    }

    /// Finish the claim that a message prompted, if that claim is still acting.
    pub(super) fn finish_claim(&self, id: &str) -> Result<()> {
        let _lock = self.lock()?;
        if self.handled()?.get(id).is_some_and(|entry| {
            entry.effect == Effect::Claim && entry.state == EffectState::Acting
        }) {
            self.mark(id, Effect::Claim, EffectState::Done)?;
        }
        Ok(())
    }

    pub(crate) fn receipt(&self, message: &Message) -> Result<()> {
        let mut receipt = Message::new(
            format!("r-{}", message.id),
            Kind::Read,
            &message.dispatch,
            message.to == COORDINATOR,
            Value::Null,
        );
        receipt.in_reply_to = Some(message.id.clone());
        self.enqueue(&receipt)?;
        Ok(())
    }

    pub(crate) fn was_read(&self, message: &Message) -> Result<bool> {
        self.sent_or_queued(&format!("r-{}", message.id))
    }

    pub(super) fn nudged_at(&self) -> Result<Option<i64>> {
        read(&self.0.join("nudged_at.json"))
    }

    pub(in crate::host) fn record_nudge(&self, at: i64) -> Result<()> {
        save(&self.0.join("nudged_at.json"), &at)
    }

    /// Keep unread replies. Their receipts can be collected after the reply has been read and aged out.
    pub(in crate::host) fn prune_page_replies(&self, now: chrono::DateTime<Utc>) -> Result<()> {
        let _lock = self.lock()?;
        for message in self.inbox()? {
            if message.kind != Kind::PageReply
                || !chrono::DateTime::parse_from_rfc3339(&message.created_at)
                    .is_ok_and(|at| now - at.with_timezone(&Utc) >= chrono::Duration::days(1))
                || !self.was_read(&message)?
            {
                continue;
            }
            fs::remove_file(self.file("in", &message.id)?).map_err(|e| e.to_string())?;
            // An outgoing receipt may still need delivery. Leave it to the regular mail pass.
            let receipt = self.file("sent", &format!("r-{}", message.id))?;
            if receipt.is_file() {
                fs::remove_file(receipt).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
}

/// The run row of one worker, or null.
pub(super) fn worker_row<'a>(km: &'a Value, host: &str, dispatch: &str) -> &'a Value {
    super::super::rows(km)
        .find(|(store, _, row)| *store == host && row["dispatch"] == dispatch)
        .map_or(&Value::Null, |(_, _, row)| row)
}

pub(crate) fn deliver_pending(effort: &Path, km: &Value, host: &str) -> Result<()> {
    let coordinator = Mailbox::at(effort);
    let _lock = coordinator.lock()?;
    let mut workers = BTreeMap::new();
    for (store, node, row) in super::super::rows(km) {
        if store == host
            && super::remote::placed(store, row).is_none()
            && let (Some(dispatch), Some(path)) = (row["dispatch"].as_str(), row["path"].as_str())
            && Path::new(path).is_dir()
            && let Some(worker) = Worker::at(Path::new(path))?
            && worker.dispatch == dispatch
            && worker.node == node
            && worker.host == host
            && worker.effort == effort
        {
            workers.insert(dispatch, Path::new(path));
        }
    }
    coordinator.deliver(COORDINATOR, |message| {
        let Some(path) = workers
            .get(message.to.as_str())
            .filter(|_| message.to == message.dispatch)
        else {
            return Ok(false);
        };
        // The row reserves a job before its message is queued, so a row that is read now
        // names every job of the outbox.
        if message.kind.is_job() {
            let km = crate::state::load_keymap(effort).map_err(|e| e.to_string())?;
            let row = worker_row(&km, host, &message.dispatch);
            let answered = coordinator.unsettled_done(row)?.map(|done| done.job);
            if !message.wanted(row, answered.as_deref()) {
                return Ok(true);
            }
        }
        let worker = Mailbox::at(path);
        let _worker_lock = worker.lock()?;
        worker.receive(message)?;
        Ok(true)
    })?;
    for (dispatch, path) in workers {
        let worker = Mailbox::at(path);
        let _worker_lock = worker.lock()?;
        // A job can close between its delivery and the read.
        let km = crate::state::load_keymap(effort).map_err(|e| e.to_string())?;
        if let Some(current) = current_job(worker_row(&km, host, dispatch)) {
            for message in worker.inbox()? {
                if message.to == dispatch
                    && message.kind.is_job()
                    && !(current.state.is_open() && current.id == message.id)
                {
                    worker.receipt(&message)?;
                }
            }
        }
        worker.deliver(dispatch, |message| {
            if message.to != COORDINATOR || message.dispatch != dispatch {
                return Ok(false);
            }
            coordinator.receive(message)?;
            Ok(true)
        })?;
    }
    Ok(())
}

/// Save the spec of a job in the worktree and build the message that names it.
pub(super) fn write_job(
    dir: &Path,
    source: &Path,
    id: &str,
    dispatch: &str,
    kind: Kind,
) -> Result<Message> {
    // A retry can run after its source file is gone.
    if !dir.join(".wg/specs").join(format!("{id}.md")).is_file() {
        let body = fs::read_to_string(source).map_err(|e| e.to_string())?;
        write_job_text(dir, &body, id)?;
    }
    Ok(job_message(dir, id, dispatch, kind))
}

pub(super) fn write_job_text(dir: &Path, body: &str, id: &str) -> Result<()> {
    if !valid_id(id) {
        return Err(format!("invalid job id {id}"));
    }
    let folder = dir.join(".wg/specs");
    let spec = folder.join(format!("{id}.md"));
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    if !spec.try_exists().map_err(|e| e.to_string())? {
        let body = body
            .strip_prefix(PROTOCOL)
            .and_then(|body| body.strip_prefix("\n\n"))
            .unwrap_or(body);
        let file = tempfile::NamedTempFile::new_in(&folder).map_err(|e| e.to_string())?;
        fs::write(file.path(), format!("{PROTOCOL}\n\n{body}")).map_err(|e| e.to_string())?;
        file.as_file().sync_all().map_err(|e| e.to_string())?;
        file.persist_noclobber(&spec).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(super) fn job_message(dir: &Path, id: &str, dispatch: &str, kind: Kind) -> Message {
    Message::new(
        id.into(),
        kind,
        dispatch,
        true,
        json!(Job {
            protocol: PROTOCOL_VERSION,
            job: id.into(),
            dispatch: dispatch.into(),
            spec: dir.join(".wg/specs").join(format!("{id}.md")),
        }),
    )
}

/// The `worker_done` for the row's pending or adopted job that the worker has
/// queued or the coordinator has not settled with `wg done`.
pub(crate) fn unsettled_completion(effort: &Path, row: &Value) -> Result<Option<Unsettled>> {
    // Delivery copies the message to the coordinator inbox before it moves it
    // out of the worker outbox, so this order cannot miss a moving message.
    // The outbox on another machine reaches the coordinator inbox by the mail exchange only.
    let queued = match row["path"].as_str() {
        Some(path) if super::remote::label(row).is_none() => {
            current_done(Mailbox::at(Path::new(path)).complete("out")?, row, |_| true)
        }
        _ => None,
    };
    match queued {
        Some(done) => Ok(Some(done)),
        None => Mailbox::at(effort).unsettled_done(row),
    }
}

fn current_done(
    messages: Vec<Message>,
    row: &Value,
    unsettled: impl Fn(&str) -> bool,
) -> Option<Unsettled> {
    messages.into_iter().find_map(|message| {
        if message.kind != Kind::WorkerDone
            || message.from != row["dispatch"]
            || !unsettled(&message.id)
        {
            return None;
        }
        let pending = match message.completion(row) {
            JobState::Pending => true,
            JobState::Adopted => false,
            JobState::Superseded | JobState::Settled => return None,
        };
        Some(Unsettled {
            job: message.body["job"].as_str()?.into(),
            id: message.id,
            pending,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_current_worker_done_before_wg_done_is_unsettled() {
        let effort = tempfile::tempdir().unwrap();
        let mailbox = Mailbox::at(effort.path());
        let dispatch = "wg-0123456789ab";
        let done = |id: &str, from: &str, kind, job: &str| {
            Message::new(id.into(), kind, from, false, json!({"job":job}))
        };
        let row = json!({"state":"running","dispatch":dispatch,"mail_job":"bbbbbbbbbbbb"});
        assert!(mailbox.unsettled_done(&row).unwrap().is_none());
        for message in [
            done("dddddddddddd", dispatch, Kind::WorkerDone, "aaaaaaaaaaaa"),
            done("eeeeeeeeeeee", dispatch, Kind::Question, "bbbbbbbbbbbb"),
            done(
                "ffffffffffff",
                "wg-ba9876543210",
                Kind::WorkerDone,
                "bbbbbbbbbbbb",
            ),
        ] {
            mailbox.receive(&message).unwrap();
        }
        assert!(mailbox.unsettled_done(&row).unwrap().is_none());
        let id = "cccccccccccc";
        let current = done(id, dispatch, Kind::WorkerDone, "bbbbbbbbbbbb");
        mailbox.receive(&current).unwrap();
        for (handled, unsettled) in [
            (None, true),
            (Some((Effect::Done, EffectState::Acting)), true),
            (Some((Effect::Claim, EffectState::Acting)), false),
            (Some((Effect::Done, EffectState::Done)), false),
            (Some((Effect::Done, EffectState::Stale)), false),
        ] {
            if let Some((effect, state)) = handled {
                mailbox.mark(id, effect, state).unwrap();
            }
            assert_eq!(
                mailbox.unsettled_done(&row).unwrap().is_some(),
                unsettled,
                "{handled:?}"
            );
        }

        let worker = tempfile::tempdir().unwrap();
        let mut row = row;
        row["path"] = json!(worker.path());
        assert!(unsettled_completion(effort.path(), &row).unwrap().is_none());
        Mailbox::at(worker.path()).enqueue(&current).unwrap();
        assert_eq!(
            unsettled_completion(effort.path(), &row)
                .unwrap()
                .map(|done| done.id)
                .as_deref(),
            Some(id)
        );
    }

    #[test]
    fn a_completion_can_arrive_before_the_follow_up_is_recorded() {
        let effort = tempfile::tempdir().unwrap();
        let mailbox = Mailbox::at(effort.path());
        let dispatch = "wg-0123456789ab";
        let old_job = "aaaaaaaaaaaa";
        let next_job = "bbbbbbbbbbbb";
        let id = "cccccccccccc";
        mailbox
            .receive(&Message::new(
                id.into(),
                Kind::WorkerDone,
                dispatch,
                false,
                json!({"job":next_job}),
            ))
            .unwrap();
        let mut km = json!({"run":{"hosted":{"herdr":{"nodes":{"task":{
            "dispatch":dispatch,"state":"starting","mail_job":old_job,"mail_settled":old_job,"mail_pending":next_job,
        }}}}}});
        assert!(
            !mailbox
                .coordinator_inbox(&km, "herdr")
                .unwrap()
                .1
                .contains_key(id)
        );
        let row = &mut km["run"]["hosted"]["herdr"]["nodes"]["task"];
        row["state"] = json!("running");
        row["mail_job"] = json!(next_job);
        assert!(
            !mailbox
                .coordinator_inbox(&km, "herdr")
                .unwrap()
                .1
                .contains_key(id)
        );
    }

    #[test]
    fn two_drivers_deliver_each_message_once_even_after_a_copy_was_interrupted() {
        let root = tempfile::tempdir().unwrap();
        let effort = root.path().join("core");
        let path = root.path().join("worker");
        let dispatch = "wg-0123456789ab";
        Worker {
            version: 1,
            host: "herdr".into(),
            node: "task".into(),
            effort: effort.clone(),
            dispatch: dispatch.into(),
            job: Some(dispatch.into()),
        }
        .save(&path)
        .unwrap();
        let km = json!({"run":{"hosted":{"herdr":{"nodes":{"task":{"path": path,"dispatch": dispatch}}}}}});
        let worker = Mailbox::at(&path);
        let coordinator = Mailbox::at(&effort);
        for i in 1..=8 {
            let question = Message::new(
                format!("{i:012x}"),
                Kind::Question,
                dispatch,
                false,
                json!(i),
            );
            worker.enqueue(&question).unwrap();
            if i == 1 {
                coordinator.receive(&question).unwrap();
            }
        }
        std::thread::scope(|scope| {
            let first = scope.spawn(|| deliver_pending(&effort, &km, "herdr"));
            let second = scope.spawn(|| deliver_pending(&effort, &km, "herdr"));
            first.join().unwrap().unwrap();
            second.join().unwrap().unwrap();
        });
        assert_eq!(coordinator.inbox().unwrap().len(), 8);
        assert_eq!(worker.messages("sent").unwrap().len(), 8);
        assert!(worker.messages("out").unwrap().is_empty());
    }
}
