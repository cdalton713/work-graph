use super::*;
use chrono::Utc;

const NOT_READY: &str = "coordinator started without herdr readiness; wg cannot prompt it";
const LAUNCH_MAX_AGE: i64 = 10 * 60;

pub(super) struct Coordinator<'a> {
    target: &'a Target,
    binding: &'a Binding,
    cwd: &'a str,
    record: &'a Path,
}

pub(super) fn records_dir() -> machine::Result<PathBuf> {
    Ok(machine::home()?.join(".local/state/work-graph/herdr-start"))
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
            && agent["cwd"] == self.cwd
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
                        process["pid"].as_u64() == Some(*group) && process["cwd"] == self.cwd
                    })
                })
        }))
    }

    pub(super) fn record_launch(&self, agent: &Value) -> Result<()> {
        if !self.binding.matches(agent) || !self.matches(agent) {
            return Ok(());
        }
        if let (Ok(terminal), Some(group)) = (field(agent, "terminal_id"), self.foreground_group()?)
        {
            let mut record = self.read_record()?;
            record["launch"] = json!({
                "terminal": terminal, "group": group, "pane": self.pane(),
                "cwd": self.cwd, "at": Utc::now().timestamp()
            });
            machine::save_state(self.record, &record).map_err(Error::unavailable)?;
        }
        Ok(())
    }

    fn occupant(&self) -> Result<Option<Value>> {
        Ok(self
            .target
            .agent_list()?
            .into_iter()
            .find(|agent| agent["pane_id"] == self.pane()))
    }

    pub(super) fn recover(&self) -> Result<bool> {
        let record = self.read_record()?;
        let launch = &record["launch"];
        let Some(group) = launch["group"].as_u64().filter(|_| {
            launch["pane"] == self.pane()
                && launch["cwd"] == self.cwd
                && launch["at"].as_i64().is_some_and(|at| {
                    (0..LAUNCH_MAX_AGE).contains(&Utc::now().timestamp().saturating_sub(at))
                })
        }) else {
            return Ok(false);
        };
        let matches_launch = |agent: &Value| {
            self.matches(agent)
                && agent["name"].is_null()
                && agent["terminal_id"].is_string()
                && agent["terminal_id"] == launch["terminal"]
        };
        let mut interrupted = false;
        for _ in 0..4 {
            let agent = self.occupant()?;
            if agent.as_ref().is_some_and(|agent| !matches_launch(agent)) {
                break;
            }
            if agent.is_some()
                && self.foreground_group()? == Some(group)
                && self.occupant()?.as_ref().is_some_and(matches_launch)
            {
                self.target
                    .invoke(&["agent", "send-keys", self.pane(), "ctrl+c"])?;
                interrupted = true;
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

    pub(super) fn finish(&self, result: Result<Value>, require_ready: bool) -> Result<Value> {
        let result = result.and_then(|binding| {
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
        let mut record = self.read_record()?;
        if result.is_ok() {
            if record["problem"].is_string() {
                record
                    .as_object_mut()
                    .expect("launch state")
                    .remove("problem");
                machine::save_state(self.record, &record).map_err(Error::unavailable)?;
            }
        } else if require_ready
            || matches!(&result, Err(Error::Unconfirmed(reason, _)) if reason == NOT_READY)
        {
            let problem = format!(
                "herdr coordinator {} in pane {} ({}): {NOT_READY}",
                self.binding.name,
                self.pane(),
                self.cwd
            );
            record["problem"] = json!(problem);
            machine::save_state(self.record, &record).map_err(Error::unavailable)?;
            return Err(Error::Unconfirmed(problem, Some(self.binding.name.clone())));
        }
        result
    }
}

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
        if let Some(problem) = record["problem"].as_str() {
            lines.push(("FAIL".into(), problem.into()));
        }
    }
    lines.sort();
    Ok(lines)
}
