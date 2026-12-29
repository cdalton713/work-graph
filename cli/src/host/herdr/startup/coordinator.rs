use super::*;
use chrono::Utc;

const NOT_READY: &str = "coordinator started without herdr readiness; wg cannot prompt it";
const PROMPT_NOT_SENT: &str = "coordinator first prompt was not sent";
const STOPPED: &str = "wg stopped the coordinator";
const PROMPT_REFUSALS: [&str; 4] = [
    "agent_not_found",
    "agent_blocked",
    "agent_not_ready",
    "empty_agent_prompt",
];

pub(super) struct Coordinator<'a> {
    target: &'a Target,
    binding: &'a Binding,
    cwd: &'a str,
    record: &'a Path,
}

pub(super) fn records_dir() -> machine::Result<PathBuf> {
    Ok(machine::home()?.join(".local/state/work-graph/herdr-start"))
}

pub(in crate::host::herdr) fn recoverable_launch_ms(
    target: &Target,
    agent: &Value,
    cwd: &str,
) -> Result<Option<i64>> {
    if agent["agent"] != "claude" || !agent["name"].is_null() || !inactive(agent) {
        return Ok(None);
    }
    let Target::Session(session) = target else {
        return Ok(None);
    };
    let name = Herdr.agent_name("coordinator", cwd);
    // The startup lock and launch record are keyed by session, machine and name.
    let key = format!(
        "{:x}",
        Sha256::digest(json!([session, null, name]).to_string())
    );
    let path = records_dir()
        .map_err(Error::unavailable)?
        .join(key)
        .with_extension("json");
    let record = machine::read_state(&path).map_err(Error::unavailable)?;
    let pane = field(agent, "pane_id")?;
    let launch = &record["launch"];
    if launch["recovered"] != false || launch["pane"] != pane {
        return Ok(None);
    }
    let workspace = field(agent, "workspace_id")?;
    let Some((tab, pane)) = find_tab(target, workspace, &name)? else {
        return Ok(None);
    };
    let binding = Binding {
        session: session.clone(),
        machine: None,
        name,
        workspace: Some(workspace.into()),
        tab: Some(tab),
        pane: Some(pane),
        identity: None,
    };
    let coordinator = Coordinator {
        target,
        binding: &binding,
        cwd,
        record: &path,
    };
    if coordinator.launch_group(launch).is_some()
        && coordinator.matches_launch(agent, launch)
        && coordinator.foreground_group()? == launch["group"].as_u64()
    {
        // Older records only identify the launch second. A reservation in
        // that second might belong to the original launch.
        Ok(launch["at_ms"]
            .as_i64()
            .or_else(|| launch["at"].as_i64()?.checked_mul(1000)?.checked_add(999)))
    } else {
        Ok(None)
    }
}

impl<'a> Coordinator<'a> {
    pub(super) fn new(
        target: &'a Target,
        binding: &'a Binding,
        kind: &str,
        cwd: &'a str,
        record: &'a Path,
    ) -> Option<Self> {
        (kind == "claude" && binding.name.starts_with("wgc-")).then_some(Self {
            target,
            binding,
            cwd,
            record,
        })
    }

    fn pane(&self) -> &str {
        self.binding.pane.as_deref().expect("coordinator pane")
    }

    fn read_record(&self) -> Result<Value> {
        let record = machine::read_state(self.record).map_err(Error::unavailable)?;
        if !record.is_object() {
            return Err(Error::unavailable("invalid herdr coordinator state"));
        }
        Ok(record)
    }

    fn matches(&self, agent: &Value) -> bool {
        agent["agent"] == "claude"
            && agent["pane_id"] == self.pane()
            && agent["tab_id"].as_str() == self.binding.tab.as_deref()
            && agent["workspace_id"].as_str() == self.binding.workspace.as_deref()
            && cwd_matches(self.target, &agent["cwd"], Path::new(self.cwd))
    }

    fn launch_group(&self, launch: &Value) -> Option<u64> {
        launch["group"]
            .as_u64()
            .filter(|_| launch["pane"] == self.pane() && launch["cwd"] == self.cwd)
    }

    fn matches_launch(&self, agent: &Value, launch: &Value) -> bool {
        self.matches(agent)
            && agent["name"].is_null()
            && agent["terminal_id"].is_string()
            && agent["terminal_id"] == launch["terminal"]
    }

    fn foreground_group(&self) -> Result<Option<u64>> {
        let info = process_info(self.target, self.pane(), READ_TIMEOUT)?;
        let group = info["foreground_process_group_id"].as_u64();
        if group == info["shell_pid"].as_u64() {
            return Ok(None);
        }
        Ok(group.filter(|group| {
            info["foreground_processes"]
                .as_array()
                .is_some_and(|processes| {
                    processes.iter().any(|process| {
                        process["pid"].as_u64() == Some(*group)
                            && cwd_matches(self.target, &process["cwd"], Path::new(self.cwd))
                    })
                })
        }))
    }

    /// `refused`: herdr refused the request before it started a process.
    pub(super) fn observe_launch(&self, recovered: bool, refused: bool) {
        let recorded = self.record_launch(recovered, refused);
        // A launched process that wg cannot identify must not keep the identity
        // of an earlier one: recovery and doctor then treat it as unknown. A
        // request that started no process keeps the earlier launch.
        let forgotten = if refused || matches!(recorded, Ok(None | Some(true))) {
            Ok(())
        } else {
            self.forget_launch()
        };
        if let Err(error) = recorded.and(forgotten) {
            eprintln!(
                "warn herdr coordinator {}: cannot record launch: {}",
                self.binding.name,
                reason(&error)
            );
        }
    }

    fn forget_launch(&self) -> Result<()> {
        let mut record = self.read_record()?;
        if record
            .as_object_mut()
            .expect("launch state")
            .remove("launch")
            .is_some()
        {
            machine::save_state(self.record, &record).map_err(Error::unavailable)?;
        }
        Ok(())
    }

    /// Record the launched process: `None` when the pane holds no process of
    /// this launch, `Some(false)` when wg cannot identify it.
    fn record_launch(&self, recovered: bool, refused: bool) -> Result<Option<bool>> {
        let Some(agent) = self.occupant()?.filter(|agent| {
            self.matches(agent) && (agent["name"].is_null() || agent["name"] == self.binding.name)
        }) else {
            return Ok(None);
        };
        // A busy reply rejects the request before creating a process. A
        // different occupant won the race with the empty-pane check.
        if !refused
            && let (Ok(terminal), Some(group)) =
                (field(&agent, "terminal_id"), self.foreground_group()?)
        {
            let mut record = self.read_record()?;
            // The replacement inherits the consumed attempt. Another name
            // loss on that process must be reported rather than restarted.
            let now = Utc::now();
            record["launch"] = json!({
                "terminal": terminal, "group": group, "pane": self.pane(),
                "cwd": self.cwd, "at": now.timestamp(), "at_ms": now.timestamp_millis(),
                "recovered": recovered
            });
            machine::save_state(self.record, &record).map_err(Error::unavailable)?;
            return Ok(Some(true));
        }
        Ok(Some(false))
    }

    fn occupant(&self) -> Result<Option<Value>> {
        Ok(self
            .target
            .agent_list()?
            .into_iter()
            .find(|agent| agent["pane_id"] == self.pane()))
    }

    pub(super) fn recover(&self) -> Result<bool> {
        let mut record = self.read_record()?;
        let launch = record["launch"].clone();
        let Some(group) = self.launch_group(&launch) else {
            return Ok(false);
        };
        let matches_launch = |agent: &Value| self.matches_launch(agent, &launch);
        let eligible = |agent: &Value| matches_launch(agent) && inactive(agent);
        let mut interrupted = false;
        for _ in 0..4 {
            let agent = self.occupant()?;
            if agent.as_ref().is_some_and(|agent| !matches_launch(agent)) {
                break;
            }
            if agent.as_ref().is_some_and(eligible) && self.foreground_group()? == Some(group) {
                if !interrupted {
                    if record["launch"]["recovered"] == true {
                        return Err(Error::Refused(format!(
                            "agent step: recovery already attempted for pane {}",
                            self.pane()
                        )));
                    }
                    // Consume recovery before sending input in case the reply
                    // is lost or the sender exits during the stop.
                    record["launch"]["recovered"] = json!(true);
                    machine::save_state(self.record, &record).map_err(Error::unavailable)?;
                }
                if !self.occupant()?.as_ref().is_some_and(eligible) {
                    break;
                }
                self.target
                    .invoke(&["agent", "send-keys", self.pane(), "ctrl+c"])?;
                interrupted = true;
                thread::sleep(CLAUDE_INTERRUPT_DELAY);
                if self.foreground_group()? == Some(group)
                    && self.occupant()?.as_ref().is_some_and(eligible)
                {
                    self.target
                        .invoke(&["agent", "send-keys", self.pane(), "ctrl+c"])?;
                }
            } else if !interrupted {
                return Ok(false);
            }
            if shell(self.target, self.pane(), self.cwd, READ_TIMEOUT)?
                && !pane_has_agent(self.target, self.pane())?
            {
                return Ok(true);
            }
            thread::sleep(Duration::from_secs(2));
        }
        if interrupted {
            return Err(Error::Unconfirmed(
                format!(
                    "agent step: pane {} did not return to its shell",
                    self.pane()
                ),
                Some(self.binding.name.clone()),
            ));
        }
        Ok(false)
    }

    /// A start that launched nothing keeps a recorded problem: the agent that
    /// it found is the one that the problem describes.
    pub(super) fn finish(
        &self,
        result: Result<Value>,
        require_ready: bool,
        launched: bool,
    ) -> Result<Value> {
        let mut result = result.and_then(|binding| {
            let agent = self.target.agent(&self.binding.name)?;
            if agent
                .as_ref()
                .is_some_and(|agent| self.matches(agent) && agent["interactive_ready"] == true)
            {
                Ok(binding)
            } else {
                Err(Error::Unconfirmed(
                    NOT_READY.into(),
                    Some(self.binding.name.clone()),
                ))
            }
        });
        let problem = match &result {
            Ok(_) => None,
            Err(error) => {
                let detail = reason(error);
                let readiness = require_ready || detail == NOT_READY;
                let anonymous = || {
                    self.occupant().is_ok_and(|agent| {
                        agent.is_some_and(|agent| {
                            agent["name"].is_null() && agent["agent"] == "claude"
                        })
                    })
                };
                if !readiness && !detail.starts_with(PROMPT_NOT_SENT) && !anonymous() {
                    return result;
                }
                let detail = if readiness && detail != NOT_READY {
                    format!("{NOT_READY} ({detail})")
                } else {
                    detail.to_owned()
                };
                let problem = format!(
                    "herdr coordinator {} in pane {} ({}): {detail}",
                    self.binding.name,
                    self.pane(),
                    self.cwd
                );
                if readiness {
                    result = Err(Error::Unconfirmed(
                        problem.clone(),
                        Some(self.binding.name.clone()),
                    ));
                }
                Some(problem)
            }
        };
        if problem.is_none() && !launched {
            return result;
        }
        if let Err(error) = self.store_problem(problem.as_deref()) {
            eprintln!(
                "warn herdr coordinator {}: cannot update startup problem: {}",
                self.binding.name,
                reason(&error)
            );
        }
        result
    }

    /// Send the first prompt to the coordinator that this start launched. When
    /// it cannot be sent, stop that coordinator: the next sender pass starts it
    /// again with the prompt, and no prompt is ever sent twice. `terminal` comes
    /// from the launch reply; after a lost reply, the recorded launch gives it.
    pub(super) fn send_first_prompt(&self, prompt: &str, terminal: Option<String>) -> Result<()> {
        let name = &self.binding.name;
        let unsent = |detail: &str| {
            Error::Unconfirmed(format!("{PROMPT_NOT_SENT} ({detail})"), Some(name.clone()))
        };
        let terminal = match terminal {
            Some(terminal) => terminal,
            None => match self.read_record()?["launch"]["terminal"].as_str() {
                Some(terminal) => terminal.to_owned(),
                None => return Err(unsent("wg cannot tell which agent it launched")),
            },
        };
        // Only the launched process gets the prompt or the stop.
        let current =
            || {
                Ok::<_, Error>(self.target.agent(name)?.filter(|agent| {
                    self.matches(agent) && agent["terminal_id"] == terminal.as_str()
                }))
            };
        let Some(agent) = current().map_err(|error| unsent(reason(&error)))? else {
            return Err(unsent("the launched agent is no longer in its pane"));
        };
        let detail = if agent["interactive_ready"] != true {
            NOT_READY.to_owned()
        } else if !ready(&agent) {
            "the agent is not ready for input".to_owned()
        } else {
            match self.target.invoke(&["agent", "prompt", name, prompt]) {
                Ok(_) => return Ok(()),
                // herdr 0.9.5 returns these codes only from checks that run
                // before it writes to the pane.
                Err(Error::Rejected { code, reason })
                    if PROMPT_REFUSALS.contains(&code.as_str()) =>
                {
                    reason
                }
                // Any other failure may follow a partial or full write. A stop and
                // a relaunch could repeat the first turn, so only report it.
                Err(error) => {
                    return Err(unsent(&format!(
                        "delivery is unknown: {}; wg neither stops nor prompts it again",
                        reason(&error)
                    )));
                }
            }
        };
        let stopped = match stop(self.binding.clone()) {
            // Doctor keeps reporting this problem until a later start launches
            // the coordinator again.
            Ok(()) => STOPPED.to_owned(),
            Err(error) => format!("wg could not stop the coordinator: {}", reason(&error)),
        };
        Err(Error::Unconfirmed(
            format!("{PROMPT_NOT_SENT} ({detail}); {stopped}"),
            Some(name.clone()),
        ))
    }

    fn store_problem(&self, problem: Option<&str>) -> Result<()> {
        let mut record = self.read_record()?;
        if record["problem"].as_str() == problem {
            return Ok(());
        }
        if let Some(problem) = problem {
            record["problem"] = json!(problem);
        } else {
            record
                .as_object_mut()
                .expect("launch state")
                .remove("problem");
        }
        machine::save_state(self.record, &record).map_err(Error::unavailable)
    }
}

pub(super) fn reason(error: &Error) -> &str {
    match error {
        Error::Refused(reason)
        | Error::Rejected { reason, .. }
        | Error::Unconfirmed(reason, _)
        | Error::Unavailable(reason) => reason,
    }
}

/// Report each recorded startup problem while it still applies. A problem
/// whose launched process (recorded pane, terminal and foreground process
/// group) no longer runs in a running local session is stale: that
/// coordinator is gone. A problem is reported when wg stopped the coordinator
/// itself, when no launch is recorded, or when herdr cannot be read.
pub(in crate::host::herdr) fn diagnostics() -> machine::Result<crate::diagnostics::Lines> {
    let files = match fs::read_dir(records_dir()?) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut lines = Vec::new();
    for file in files {
        let path = file?.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let record = machine::read_state(&path)?;
        let Some(problem) = record["problem"].as_str() else {
            continue;
        };
        // Records of wg 0.9.6 keep the launch after wg stops the coordinator.
        if problem.contains(STOPPED) || launch_runs(&record["launch"]) != Some(false) {
            lines.push(("FAIL".into(), problem.into()));
        }
    }
    lines.sort();
    Ok(lines)
}

/// Whether the recorded launch still runs; `None` when that is unknown.
fn launch_runs(launch: &Value) -> Option<bool> {
    let (Some(terminal), Some(pane)) = (launch["terminal"].as_str(), launch["pane"].as_str())
    else {
        return None;
    };
    let reply = Target::caller().read(&["session", "list", "--json"]).ok()?;
    for session in array(&reply, "sessions").ok()? {
        // herdr lists a session that it cannot reach as not running.
        if !session["connection_error"].is_null() {
            return None;
        }
        if !session["running"].as_bool()? {
            continue;
        }
        let target = Target::Session(field(session, "name").ok()?.into());
        if target
            .agent_list()
            .ok()?
            .iter()
            .any(|agent| agent["terminal_id"] == terminal && agent["pane_id"] == pane)
        {
            // A later agent in the same shell shares the pane and terminal.
            let Some(group) = launch["group"].as_u64() else {
                return Some(true);
            };
            let info = process_info(&target, pane, READ_TIMEOUT).ok()?;
            return Some(info["foreground_process_group_id"].as_u64()? == group);
        }
    }
    Some(false)
}
