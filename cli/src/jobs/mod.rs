//! Commands that operate on job worktrees and their test evidence.
use crate::linear::Installation;
use clap::{Parser, Subcommand};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

mod base;
mod evidence;
pub(crate) use evidence::full_suite_valid;
pub(crate) mod launch;
pub(crate) mod lifecycle;
mod verify;

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Job,
}

#[derive(Subcommand)]
enum Job {
    Dispatch {
        dir: PathBuf,
        key: String,
        #[command(flatten)]
        agent: launch::Agent,
        /// The herdr machine that runs the worker (default: agents.worker.machine in plan.json).
        #[arg(long, conflicts_with = "worktree")]
        machine: Option<String>,
        #[arg(long, conflicts_with = "run")]
        worktree: Option<PathBuf>,
        #[arg(long)]
        run: bool,
    },
    Claim {
        dir: PathBuf,
        key: String,
        #[arg(value_parser=["dispatch","review","ci","threads","restack"])]
        job: String,
        #[command(flatten)]
        agent: launch::Agent,
        #[arg(long)]
        send: bool,
        #[arg(long)]
        takeover: bool,
        #[arg(long)]
        work_file: Option<PathBuf>,
        #[arg(long)]
        mail: Option<String>,
        /// Give the worker this job although its machine did not confirm that an earlier job is
        /// closed. The worker can still do that job.
        #[arg(long)]
        unconfirmed: bool,
    },
    Started {
        dir: PathBuf,
        key: String,
        #[arg(required = true)]
        fields: Vec<String>,
    },
    Done {
        dir: PathBuf,
        key: String,
        #[arg(long)]
        dispatch: Option<String>,
        #[arg(long)]
        failed: Option<String>,
        #[arg(long)]
        worktree: Option<PathBuf>,
        #[arg(long, conflicts_with = "dispatch")]
        mail: Option<String>,
    },
    Verify {
        dir: PathBuf,
        key: String,
    },
    Base {
        dir: PathBuf,
        #[arg(long)]
        phase: Option<String>,
    },
    Cleanup {
        dir: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    Evidence {
        dir: PathBuf,
        key: String,
    },
}

pub fn command() -> ExitCode {
    match execute(Args::parse().command) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
pub(crate) fn run_test_command(args: &[&str]) -> Result<u8, String> {
    let args = Args::parse_from(std::iter::once("wg").chain(args.iter().copied()));
    execute(args.command)
}

fn execute(job: Job) -> Result<u8, String> {
    let admit = matches!(
        job,
        Job::Dispatch { .. }
            | Job::Claim { .. }
            | Job::Cleanup { .. }
            | Job::Done { mail: Some(_), .. }
    );
    if admit {
        crate::host::gate();
    }
    let install = Installation::load()?;
    let dir = match &job {
        Job::Dispatch { dir, .. }
        | Job::Claim { dir, .. }
        | Job::Started { dir, .. }
        | Job::Done { dir, .. }
        | Job::Verify { dir, .. }
        | Job::Base { dir, .. }
        | Job::Cleanup { dir, .. }
        | Job::Evidence { dir, .. } => dir,
    };
    let admitted = match &job {
        Job::Dispatch { key, machine, .. } => {
            launch::admit_machine(&install, dir, key, machine.as_deref())?
        }
        _ => None,
    };
    if admit {
        crate::page::refresh_admitted(&install, dir)?;
    } else {
        crate::page::refresh_workflow(&install, dir, false)?;
    }
    let plan = install.config.load_plan(dir).map_err(|e| e.to_string())?;
    let ctx = lifecycle::Context::new(dir, &install, &plan);
    match &job {
        Job::Dispatch {
            key,
            agent,
            machine,
            worktree,
            run,
            ..
        } => launch::dispatch(
            &ctx,
            key,
            agent,
            (machine.as_deref(), admitted.as_deref()),
            worktree.as_deref(),
            *run,
        ),
        Job::Claim {
            key,
            job,
            agent,
            send,
            takeover,
            work_file,
            mail,
            unconfirmed,
            ..
        } => launch::claim(
            &ctx,
            key,
            job,
            agent,
            *send,
            *takeover,
            launch::ClaimInput {
                work: work_file.as_deref(),
                mail: mail.as_deref(),
                unconfirmed: *unconfirmed,
            },
        ),
        Job::Started { key, fields, .. } => lifecycle::started(&ctx, key, fields),
        Job::Done {
            key,
            dispatch,
            failed,
            worktree,
            mail,
            ..
        } => lifecycle::done(
            &ctx,
            key,
            dispatch.as_deref(),
            failed.as_deref(),
            worktree.as_deref(),
            mail.as_deref(),
        ),
        Job::Verify { key, .. } => verify::run(&ctx, key, Path::new(".")),
        Job::Base { phase, .. } => base::run(dir, &install, &plan, phase.as_deref()),
        Job::Evidence { key, .. } => evidence::run(dir, &install, &plan, key),
        Job::Cleanup { dry_run, .. } => {
            if !dry_run {
                let km = crate::state::load_keymap(dir).map_err(|e| e.to_string())?;
                crate::host::check_caller(&km)?;
                match crate::workflow::current_claims(&install, &plan, &km) {
                    Ok(Some(claims)) => {
                        let scope = plan["effort"]["workspace"]
                            .as_str()
                            .or_else(|| install.workspaces().first()?.get("id")?.as_str())
                            .ok_or("missing workspace")?;
                        for claim in claims["claims"].as_array().ok_or("missing claims")? {
                            if claim["mine"] == true {
                                let key = claim["node"].as_str().ok_or("missing claim key")?;
                                if let Err(e) = crate::page::update_claim(
                                    &install,
                                    scope,
                                    &km["collab"],
                                    key,
                                    None,
                                ) {
                                    eprintln!("warn {key}: could not release claim: {e}");
                                }
                            }
                        }
                    }
                    Err(e) => eprintln!("warn cleanup: could not list claims: {e}"),
                    Ok(None) => (),
                }
            }
            let kept = crate::workflow::cleanup_worktrees(dir, &install, &plan, None, *dry_run);
            if kept > 0 {
                println!("{kept} worktree(s) stay: see the warnings");
            }
            Ok(u8::from(kept > 0))
        }
    }
}

fn output(cmd: &mut Command) -> Result<String, String> {
    let r = cmd.output().map_err(|e| e.to_string())?;
    if !r.status.success() {
        return Err(String::from_utf8_lossy(&r.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&r.stdout).trim().to_owned())
}
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    output(Command::new("git").current_dir(dir).args(args))
}
fn list(v: &Value) -> Result<&Vec<Value>, String> {
    v.as_array().ok_or_else(|| "expected an array".to_string())
}
pub(crate) mod worktree;

fn phase_matches(key: &Value, text: &str) -> bool {
    key.as_str() == Some(text) || key.as_number().is_some_and(|n| n.to_string() == text)
}
