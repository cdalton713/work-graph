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
    address.eq_ignore_ascii_case(HOST)
        || Url::parse(address).is_ok_and(|url| url.host_str() == Some(HOST))
}

fn contains_linear(value: &Value) -> bool {
    match value {
        Value::String(text) => text.split_whitespace().any(|token| {
            let token = token.trim_matches(['\'', '"']);
            is_linear(token)
                || token
                    .split_once('=')
                    .is_some_and(|(_, address)| is_linear(address.trim_matches(['\'', '"'])))
        }),
        Value::Array(values) => values.iter().any(contains_linear),
        Value::Object(fields) => fields.values().any(contains_linear),
        _ => false,
    }
}

fn codex_linear() -> Result<(&'static str, String), Box<dyn std::error::Error>> {
    let output = machine::output(
        Command::new("codex").args(["mcp", "list", "--json"]),
        Duration::from_secs(30),
    )?;
    let servers: Vec<Value> = serde_json::from_str(&output)?;
    let mut disabled = None;
    for server in servers.iter().filter(|server| contains_linear(server)) {
        if server["enabled"] != false {
            return Ok(("ok", HOST.into()));
        }
        disabled = Some(server["name"].as_str().unwrap_or("the Linear server"));
    }
    let detail = if let Some(name) = disabled {
        format!("{name} is disabled; set enabled = true for this server in the Codex configuration")
    } else if servers.iter().any(|server| server["name"] == "linear") {
        format!(
            "the name linear is already in use; edit the existing entry to use {URL} or choose a different name"
        )
    } else {
        // Codex starts OAuth during add. The user runs it in their terminal.
        format!(
            "not set up; run codex mcp add linear --url {URL}; if sign-in is still needed, run codex mcp login linear"
        )
    };
    Ok(("warn", detail))
}

fn claude_linear(fix: bool) -> Result<(&'static str, String), Box<dyn std::error::Error>> {
    let timeout = Duration::from_secs(30);
    let output = machine::output(Command::new("claude").args(["mcp", "list"]), timeout)?;
    if output.split_whitespace().any(is_linear) {
        return Ok(("ok", HOST.into()));
    }
    let add = [
        "mcp",
        "add",
        "--scope",
        "user",
        "--transport",
        "http",
        "linear",
        URL,
    ];
    let command = format!("claude {}", add.join(" "));
    let sign_in = "sign in when the agent opens Linear";
    Ok(if fix {
        match machine::output(Command::new("claude").args(add), timeout) {
            Ok(_) => ("ok", format!("added; {sign_in}")),
            Err(error) => ("warn", format!("add failed ({error}); run {command}")),
        }
    } else {
        ("warn", format!("not set up; run {command}; {sign_in}"))
    })
}

fn linear(agent: Agent, fix: bool) -> (String, String) {
    let checked = match agent {
        Agent::Claude => claude_linear(fix),
        Agent::Codex => codex_linear(),
    };
    let (level, detail) = checked.unwrap_or_else(|error| {
        (
            "warn",
            format!("check failed ({error}); run {agent} mcp list"),
        )
    });
    line(level, format!("linear mcp ({agent}): {detail}"))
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
