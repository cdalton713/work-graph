use super::{Lines, line};
use crate::{
    automation::machine,
    skills::{self, Agent},
};
use serde_json::Value;
use std::{process::Command, time::Duration};
use url::Url;

const HOST: &str = "mcp.linear.app";
const URL: &str = "https://mcp.linear.app/mcp";

fn is_linear(address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| url.host_str() == Some(HOST))
}

fn has_linear(agent: Agent) -> Result<bool, Box<dyn std::error::Error>> {
    let args = match agent {
        Agent::Claude => &["mcp", "list"][..],
        Agent::Codex => &["mcp", "list", "--json"][..],
    };
    let output = machine::output(
        Command::new(agent.cli()).args(args),
        Duration::from_secs(30),
    )?;
    match agent {
        Agent::Claude => Ok(output.split_whitespace().any(is_linear)),
        Agent::Codex => {
            let servers: Vec<Value> = serde_json::from_str(&output)?;
            Ok(servers
                .iter()
                .filter_map(|server| server["transport"]["url"].as_str())
                .any(is_linear))
        }
    }
}

fn linear(agent: Agent, fix: bool) -> (String, String) {
    let name = format!("linear mcp ({agent})");
    let (add, sign_in) = match agent {
        Agent::Claude => (
            &[
                "mcp",
                "add",
                "--scope",
                "user",
                "--transport",
                "http",
                "linear",
                URL,
            ][..],
            "sign in when the agent opens Linear",
        ),
        Agent::Codex => (
            &["mcp", "add", "linear", "--url", URL][..],
            "run codex mcp login linear to sign in",
        ),
    };
    let command = format!("{agent} {}", add.join(" "));
    match has_linear(agent) {
        Ok(true) => line("ok", format!("{name}: {HOST}")),
        Ok(false) if fix => {
            match machine::output(Command::new(agent.cli()).args(add), Duration::from_secs(30)) {
                Ok(_) => line("ok", format!("{name}: added; {sign_in}")),
                Err(error) => line(
                    "warn",
                    format!("{name}: add failed ({error}); run {command}"),
                ),
            }
        }
        Ok(false) => line(
            "warn",
            format!("{name}: not set up; run {command}; {sign_in}"),
        ),
        Err(error) => line(
            "warn",
            format!("{name}: check failed ({error}); run {agent} mcp list"),
        ),
    }
}

pub(crate) fn agent_setup(fix: bool) -> Lines {
    let agents = Agent::installed();
    let mut lines = vec![];
    if fix
        && !agents.is_empty()
        && let Err(error) = skills::install()
    {
        lines.push(line(
            "warn",
            format!("skills: {error}; run wg skills --install"),
        ));
    }
    lines.extend(skills::status_for(&agents));
    lines.extend(agents.into_iter().map(|agent| linear(agent, fix)));
    lines
}
