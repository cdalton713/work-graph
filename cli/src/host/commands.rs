use super::mailbox::canonical;
use super::{AGENT_KINDS, for_caller, for_row, rows};
use clap::Subcommand;
use serde_json::json;
use std::{fs, path::PathBuf};

#[derive(Subcommand)]
pub(crate) enum Commands {
    /// List recorded workers and their host bindings.
    Workers { dir: PathBuf },
    /// Stop the agent of a recorded worker.
    Stop { dir: PathBuf, key: String },
    /// Trust a local worktree for an agent.
    Trust {
        #[arg(long, value_parser = AGENT_KINDS)]
        agent: String,
        #[arg(long)]
        path: PathBuf,
    },
    /// Prepare a worker worktree for a coordinator on another machine: one JSON object on stdin.
    PrepareWorker {
        /// Do the work. The command starts this process itself.
        #[arg(long, hide = true)]
        work: bool,
    },
    /// Start a reviewer in a new tab of the plan workspace.
    StartReviewer {
        dir: PathBuf,
        #[arg(long)]
        spec_file: PathBuf,
        #[arg(long, value_parser = AGENT_KINDS)]
        agent: String,
    },
}

impl Commands {
    pub(crate) fn run(self) -> Result<(), String> {
        match self {
            Self::Workers { dir } => {
                let km = crate::state::load_keymap(&dir).map_err(|e| e.to_string())?;
                for (host, key, row) in rows(&km).filter(|(host, _, _)| *host != "orca") {
                    println!("{key} {host} {}", row["binding"]);
                }
                Ok(())
            }
            Self::Stop { dir, key } => {
                let _lock = crate::jobs::launch::lock_dir(&dir)?;
                let km = crate::state::load_keymap(&dir).map_err(|e| e.to_string())?;
                let (host, row) = super::selected_row(&km, &key);
                if host == "orca" {
                    return Err(format!("{key}: use the Orca worker controls"));
                }
                let agent_host = for_row(&json!({"host":host})).ok_or("unknown worker host")?;
                agent_host
                    .stop_worker(&row["binding"])
                    .into_result()
                    .map_err(|e| e.to_string())
            }
            Self::Trust { agent, path } => {
                let args = super::fill::trust::arguments(&agent, &canonical(&path)?, None)?;
                if !args.is_empty() {
                    println!("{}", json!(args));
                }
                Ok(())
            }
            Self::PrepareWorker { work } => super::prepare::command(work),
            Self::StartReviewer {
                dir,
                spec_file,
                agent,
            } => {
                use super::fill::{mailbox::Worker, workers};
                let host = for_caller();
                if host.name() == "orca" {
                    return Err("use the Orca reviewer controls".into());
                }
                let effort = canonical(&dir)?;
                let dispatch = host.agent_name("reviewer", "");
                let path = crate::state::files_for_write(&effort)
                    .map_err(|e| e.to_string())?
                    .join("reviewers")
                    .join(&dispatch);
                fs::create_dir_all(&path).map_err(|e| e.to_string())?;
                let worker = Worker {
                    version: 1,
                    host: host.name().into(),
                    effort: effort.clone(),
                    node: "@reviewer".into(),
                    dispatch: dispatch.clone(),
                    job: None,
                };
                workers::stage(&path, &worker, &spec_file)?;
                let binding = host.mail_binding(&json!({"path":effort}), &dispatch)?;
                host.trust_worker(&agent, &path)?;
                let binding = workers::start_agent(
                    host,
                    binding,
                    &json!({"agent":agent}),
                    &path,
                    "Reviewer",
                )?;
                crate::automation::machine::save_state(
                    &path.join(".wg/agent-binding.json"),
                    &binding,
                )
                .map_err(|e| e.to_string())?;
                if let Some(session) = binding["herdr_session"].as_str() {
                    super::presence::record_session(session, Some(&effort))
                        .map_err(|e| e.to_string())?;
                }
                println!("{binding}");
                Ok(())
            }
        }
    }
}
