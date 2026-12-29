//! Local worker and coordinator mail commands for hosts without native mail.
use crate::host::{
    self,
    mailbox::{
        self, Effect, EffectState, Job, JobState, Kind, Mailbox, Message, Worker, canonical,
    },
};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Mail {
        #[command(subcommand)]
        verb: Mail,
    },
    Host {
        #[command(subcommand)]
        verb: crate::host::Commands,
    },
}

#[derive(Subcommand)]
enum Mail {
    Read,
    Ask {
        question: String,
    },
    Escalate {
        reason: String,
    },
    Done {
        summary: String,
    },
    Reply {
        dir: PathBuf,
        id: String,
        #[arg(long)]
        body_file: PathBuf,
        #[arg(long)]
        again: bool,
        #[arg(long)]
        mail: Option<String>,
    },
    Send {
        dir: PathBuf,
        key: String,
        #[arg(long)]
        subject: String,
        #[arg(long)]
        body_file: PathBuf,
        /// Send although the machine of the worker did not confirm that an earlier job is
        /// closed. The worker can still do that job.
        #[arg(long)]
        unconfirmed: bool,
    },
    /// Print the mail protocol number.
    Version,
    /// Print the outgoing mail of worker worktrees for a coordinator on another machine.
    Export {
        #[arg(long = "worktree", required = true)]
        worktrees: Vec<PathBuf>,
    },
    /// Mark exported mail as sent.
    Ack {
        #[arg(required = true, value_name = "WORKTREE:ID")]
        mail: Vec<String>,
    },
    /// Save mail from a coordinator on another machine: JSON lines on stdin.
    Import,
}

pub fn command() -> Option<ExitCode> {
    if !env::args_os()
        .nth(1)
        .is_some_and(|v| v == "mail" || v == "host")
    {
        return None;
    }
    let result = match Args::parse().command {
        Command::Mail { verb } => execute(verb),
        Command::Host { verb } => verb.run(),
    };
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    })
}

fn execute(verb: Mail) -> Result<(), String> {
    match verb {
        Mail::Read => worker_command(None),
        Mail::Ask { question } => worker_command(Some((Kind::Question, question))),
        Mail::Escalate { reason } => worker_command(Some((Kind::Escalation, reason))),
        Mail::Done { summary } => worker_command(Some((Kind::WorkerDone, summary))),
        Mail::Reply {
            dir,
            id,
            body_file,
            again,
            mail,
        } => {
            let dir = canonical(&dir)?;
            require_host()?;
            let _lock = crate::jobs::launch::lock_dir(&dir)?;
            let km = coordinator_keymap(&dir)?;
            let msg = Mailbox::at(&dir).received(&id)?;
            let key = node_for(&km, &msg)?.0;
            if mail.as_deref().is_some_and(|mail| mail != id) {
                return Err("--mail must name the question being answered".into());
            }
            let body = fs::read_to_string(body_file).map_err(|e| e.to_string())?;
            let effect = begin(&dir, &km, key, &id, Effect::Reply)?;
            if again || !effect.done {
                reply(&dir, &msg, &body, again, effect.replay)?;
                effect.finish()?;
            } else {
                return Err("question already has a reply; pass --again to send another".into());
            }
            Ok(())
        }
        Mail::Send {
            dir,
            key,
            subject,
            body_file,
            unconfirmed,
        } => {
            let dir = canonical(&dir)?;
            require_host()?;
            let _lock = crate::jobs::launch::lock_dir(&dir)?;
            coordinator_keymap(&dir)?;
            crate::host::send_follow_up(&dir, &key, &subject, &body_file, unconfirmed)
        }
        Mail::Version => {
            println!("{}", mailbox::PROTOCOL_VERSION);
            Ok(())
        }
        Mail::Export { worktrees } => host::prepare::export(&worktrees),
        Mail::Ack { mail } => host::prepare::ack(&mail),
        Mail::Import => host::prepare::import(),
    }
}

fn coordinator_keymap(dir: &Path) -> Result<Value, String> {
    let km = crate::state::load_keymap(dir).map_err(|e| e.to_string())?;
    host::check_caller(&km)?;
    Ok(km)
}

fn require_host() -> Result<(), String> {
    if host::for_caller().name() == "orca" {
        return Err("this effort uses Orca mail".into());
    }
    Ok(())
}

fn locate_worker() -> Result<(PathBuf, Worker), String> {
    let cwd = env::current_dir().map_err(|e| e.to_string())?;
    for dir in cwd.ancestors() {
        if let Some(worker) = Worker::at(dir)? {
            return Ok((dir.to_path_buf(), worker));
        }
    }
    Err(if host::for_caller().name() == "orca" {
        "this effort uses Orca mail"
    } else {
        "no .wg/worker.json above this directory"
    }
    .into())
}

fn worker_command(send: Option<(Kind, String)>) -> Result<(), String> {
    let (dir, _) = locate_worker()?;
    let inbox = Mailbox::at(&dir);
    let worker = {
        let _lock = inbox.lock()?;
        let mut worker = Worker::at(&dir)?.ok_or("worker file was removed")?;
        if let Some((kind, body)) = send {
            send_worker_mail(&dir, &inbox, &worker, kind, &body)?;
        } else {
            read_worker_mail(&dir, &inbox, &mut worker)?;
        }
        worker
    };
    // A local worker can wake an idle coordinator without the sender service.
    host::wake_coordinator_for_mail(&worker);
    Ok(())
}

fn read_worker_mail(dir: &Path, inbox: &Mailbox, worker: &mut Worker) -> Result<(), String> {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for msg in inbox.inbox()? {
        if msg.from != mailbox::COORDINATOR
            || msg.to != worker.dispatch
            || msg.dispatch != worker.dispatch
            || !msg.kind.gets_read_receipt()
            || inbox.was_read(&msg)?
        {
            continue;
        }
        match msg.kind {
            Kind::Job | Kind::FollowUp => {
                let job: Job =
                    serde_json::from_value(msg.body.clone()).map_err(|e| e.to_string())?;
                if job.protocol != mailbox::PROTOCOL_VERSION
                    || job.dispatch != worker.dispatch
                    || job.job != msg.id
                    || job.spec.parent() != Some(dir.join(".wg/specs").as_path())
                {
                    return Err(format!("invalid job payload in mail {}", msg.id));
                }
                worker.job = Some(job.job.clone());
                worker.save(dir)?;
                writeln!(
                    out,
                    "Job {}. Read the spec at {}",
                    job.job,
                    job.spec.display()
                )
                .map_err(|e| e.to_string())?;
                out.flush().map_err(|e| e.to_string())?;
                let id = mailbox::accepted_id(&worker.dispatch, &job.job);
                let mut accepted = Message::new(
                    id,
                    Kind::Accepted,
                    &worker.dispatch,
                    false,
                    json!({"job":job.job}),
                );
                accepted.in_reply_to = Some(msg.id.clone());
                inbox.enqueue(&accepted)?;
            }
            Kind::Reply | Kind::PageReply => {
                writeln!(
                    out,
                    "Reply {}: {}",
                    msg.id,
                    msg.body.as_str().unwrap_or_default()
                )
                .map_err(|e| e.to_string())?;
                out.flush().map_err(|e| e.to_string())?;
            }
            _ => continue,
        }
        inbox.receipt(&msg)?;
    }
    Ok(())
}

fn send_worker_mail(
    dir: &Path,
    inbox: &Mailbox,
    worker: &Worker,
    kind: Kind,
    body: &str,
) -> Result<(), String> {
    let job = worker
        .job
        .as_deref()
        .ok_or("run wg mail read to accept the job first")?;
    if body.trim().is_empty() {
        return Err("mail body is empty".into());
    }
    let id = if kind == Kind::WorkerDone {
        mailbox::stable_id(&["worker_done", &worker.dispatch, job])
    } else {
        mailbox::random_id()
    };
    let mut content = json!({"job":job,"text":body});
    if kind == Kind::WorkerDone
        && let Some(receipt) = host::prepare::done_receipt(dir, &worker.node)?
    {
        content["receipt"] = receipt;
    }
    let message = Message::new(id, kind, &worker.dispatch, false, content);
    if inbox.enqueue(&message)? {
        println!("Queued mail {}", message.id);
    } else {
        println!("Duplicate worker_done for job {job}");
    }
    Ok(())
}

pub(crate) fn node_for<'a>(
    km: &'a Value,
    message: &Message,
) -> Result<(&'a str, &'a Value), String> {
    let caller = host::for_caller().name();
    if caller == "orca" {
        return Err("this effort uses Orca mail".into());
    }
    if message.to != mailbox::COORDINATOR || message.from != message.dispatch {
        return Err(format!(
            "mail {} is not from a worker of this effort",
            message.id
        ));
    }
    message
        .worker_row(km, caller)
        .ok_or_else(|| format!("mail {} names an unknown dispatch", message.id))
}

pub(crate) struct MailEffect {
    pub message: Message,
    pub done: bool,
    pub replay: bool,
    mailbox: Mailbox,
    effect: Effect,
}

impl MailEffect {
    pub(crate) fn finish(&self) -> Result<(), String> {
        let _lock = self.mailbox.lock()?;
        self.mailbox
            .mark(&self.message.id, self.effect, EffectState::Done)
    }

    /// Unbind the mail when this call bound it and the command was refused
    /// before it had any effect.
    pub(crate) fn release(&self) -> Result<(), String> {
        if self.replay || self.done {
            return Ok(());
        }
        let _lock = self.mailbox.lock()?;
        self.mailbox.unmark_acting(&self.message.id, self.effect)
    }
}

// The caller holds the job lock from validation through the effect and finish.
pub(crate) fn begin(
    dir: &Path,
    km: &Value,
    key: &str,
    id: &str,
    effect: Effect,
) -> Result<MailEffect, String> {
    let mailbox = Mailbox::at(dir);
    let _lock = mailbox.lock()?;
    let message = mailbox.received(id)?;
    let (actual, row) = node_for(km, &message)?;
    if key != actual {
        return Err(format!("mail {id} belongs to {actual}, not {key}"));
    }
    let allowed = match effect {
        Effect::Done => message.kind == Kind::WorkerDone,
        Effect::Reply => message.kind == Kind::Question,
        Effect::Move => matches!(message.kind, Kind::Question | Kind::Escalation),
        Effect::Claim => matches!(
            message.kind,
            Kind::Question | Kind::Escalation | Kind::WorkerDone
        ),
    };
    if !allowed {
        return Err(format!(
            "mail {id} has type {:?}, which cannot record {effect:?}",
            message.kind
        ));
    }
    let saved = mailbox.handled()?.remove(id);
    if saved.as_ref().is_some_and(|entry| entry.effect != effect) {
        return Err(format!("mail {id} is already bound to another effect"));
    }
    // Only wg done can settle the result of the current job. Refuse before the mail is bound: a
    // claim that stops later would keep the result, and a restart would repeat the work.
    if effect == Effect::Claim && message.kind == Kind::WorkerDone && saved.is_none() {
        let step = match message.completion(row) {
            JobState::Pending => {
                Some("repeat the claim without this --mail, then run wg done for it")
            }
            JobState::Adopted => Some("run wg done for it before you claim the next job"),
            JobState::Superseded | JobState::Settled => None,
        };
        if let Some(step) = step {
            return Err(format!(
                "mail {id} is the result of the current job of {key}: {step}"
            ));
        }
    }
    let mut done = saved
        .as_ref()
        .is_some_and(|entry| entry.state == EffectState::Done);
    if effect == Effect::Done && !done {
        match message.completion(row) {
            JobState::Adopted
                if saved
                    .as_ref()
                    .is_some_and(|entry| entry.state == EffectState::Stale) =>
            {
                return Err(format!("{key}: mail {id}: {}", JobState::Settled.refusal()));
            }
            JobState::Adopted => (),
            state @ JobState::Pending => {
                return Err(format!("{key}: mail {id}: {}", state.refusal()));
            }
            JobState::Settled
                if saved
                    .as_ref()
                    .is_some_and(|entry| entry.state == EffectState::Acting) =>
            {
                mailbox.mark(id, effect, EffectState::Done)?;
                done = true;
            }
            state @ (JobState::Settled | JobState::Superseded) => {
                if saved
                    .as_ref()
                    .is_none_or(|entry| entry.state != EffectState::Stale)
                {
                    mailbox.mark(id, effect, EffectState::Stale)?;
                }
                return Err(format!("{key}: mail {id}: {}", state.refusal()));
            }
        }
    }
    if saved.is_none() {
        mailbox.mark(id, effect, EffectState::Acting)?;
    }
    Ok(MailEffect {
        message,
        done,
        replay: saved.is_some(),
        mailbox,
        effect,
    })
}

fn reply(
    dir: &Path,
    question: &Message,
    body: &str,
    again: bool,
    replay: bool,
) -> Result<(), String> {
    if body.trim().is_empty() {
        return Err("reply body is empty".into());
    }
    let mailbox = Mailbox::at(dir);
    let _lock = mailbox.lock()?;
    if !again
        && mailbox
            .outgoing()?
            .iter()
            .any(|m| m.kind == Kind::Reply && m.in_reply_to.as_deref() == Some(&question.id))
    {
        return if replay {
            Ok(())
        } else {
            Err("question already has a reply; pass --again to send another".into())
        };
    }
    let mut msg = Message::new(
        mailbox::random_id(),
        Kind::Reply,
        &question.dispatch,
        true,
        json!(body),
    );
    msg.in_reply_to = Some(question.id.clone());
    mailbox.enqueue(&msg)?;
    println!("Queued reply {}", msg.id);
    Ok(())
}
