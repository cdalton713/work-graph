//! Live issue state for workflow commands.
use crate::linear::{Client, Installation, LinearHttp, SystemTiming};
mod command;
pub use command::command;
#[cfg(test)]
pub(crate) use command::run_test_command;
pub(crate) use command::{archive, display, ordered};

use serde_json::{Value, json};
use std::collections::BTreeMap;

pub struct Snapshot {
    pub live: BTreeMap<String, Value>,
    pub statuses: BTreeMap<String, String>,
}

pub(crate) fn status(issue: &Value, human: &str) -> Result<String, String> {
    let state = &issue["state"];
    let kind = state["type"].as_str().ok_or("missing issue state type")?;
    // A canceled or duplicate issue is closed for good: a wait label left on it asks for nothing.
    if matches!(kind, "canceled" | "duplicate") {
        return Ok("Canceled".into());
    }
    let labels = issue["labels"]["nodes"]
        .as_array()
        .ok_or("missing issue labels")?;
    let has = |name: &str| labels.iter().any(|label| label["name"] == name);
    let lower = human.to_lowercase();
    let slug = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if has(&format!("needs-{slug}")) {
        return Ok(format!("Needs {human}"));
    }
    let name = match kind {
        "completed" => "Done",
        _ => match state["name"].as_str().ok_or("missing issue state name")? {
            "Ready for Deploy" => "Merged",
            "External QA" | "In Review" if has("ready-to-merge") => "Ready to Merge",
            "External QA" => "In Review",
            "In Dev" => "In Progress",
            "Ready for Eng" => "Todo",
            name => name,
        },
    };
    Ok(name.to_owned())
}

const ISSUE_ROWS: &str = "issues(first:25,includeArchived:true,filter:{id:{in:$ids}}){nodes{id identifier url sortOrder title team{id} project{id} projectMilestone{id} state{name type} archivedAt labels(first:100){nodes{id name}} relations(first:50,includeArchived:true){nodes{id type relatedIssue{id}} pageInfo{hasNextPage endCursor}}}}";
const DISPATCH_DESIGN: &str =
    "issue(id:$id){description project{labels(first:50){nodes{name parent{name}}}}}";

pub fn snapshot(
    installation: &Installation,
    plan: &Value,
    keymap: &Value,
) -> Result<Snapshot, String> {
    snapshot_using(installation, keymap, || client(installation, plan))
}

pub(crate) fn snapshot_using(
    installation: &Installation,
    keymap: &Value,
    connect: impl FnOnce() -> Result<Linear, String>,
) -> Result<Snapshot, String> {
    read_snapshot(installation, keymap, None, connect).map(|(snapshot, _)| snapshot)
}

pub(crate) fn dispatch_snapshot(
    installation: &Installation,
    plan: &Value,
    keymap: &Value,
    issue_id: &str,
) -> Result<(Snapshot, Value), String> {
    read_snapshot(installation, keymap, Some(issue_id), || {
        client(installation, plan)
    })
}

fn read_snapshot(
    installation: &Installation,
    keymap: &Value,
    design_for: Option<&str>,
    connect: impl FnOnce() -> Result<Linear, String>,
) -> Result<(Snapshot, Value), String> {
    let nodes = keymap["nodes"]
        .as_object()
        .filter(|m| !m.is_empty())
        .ok_or("keymap.json has no nodes; run wg load --apply first")?;
    let mut client = connect()?;
    let ids = nodes
        .values()
        .map(|node| node["id"].as_str().ok_or("missing issue id"))
        .collect::<Result<Vec<_>, _>>()?;
    let mut live = BTreeMap::new();
    let mut design = Value::Null;
    let issues = format!("query($ids:[ID!]){{{ISSUE_ROWS}}}");
    for (index, chunk) in ids.chunks(25).enumerate() {
        let answer = if let Some(id) = design_for.filter(|_| index == 0) {
            let query = format!("query($ids:[ID!],$id:String!){{{ISSUE_ROWS} {DISPATCH_DESIGN}}}");
            let mut answer = client.request(&query, json!({"ids":chunk,"id":id}))?;
            design = answer["issue"].take();
            answer
        } else {
            client.request(&issues, json!({"ids":chunk}))?
        };
        for issue in answer["issues"]["nodes"]
            .as_array()
            .ok_or("invalid issues response")?
        {
            let id = issue["id"].as_str().ok_or("missing issue id")?;
            live.insert(id.to_owned(), issue.clone());
        }
    }
    let human = installation.config.settings()["human"]
        .as_str()
        .ok_or("missing human name")?;
    let mut statuses = BTreeMap::new();
    for (key, node) in nodes {
        if let Some(issue) = node["id"].as_str().and_then(|id| live.get(id)) {
            statuses.insert(key.clone(), status(issue, human)?);
        }
    }
    Ok((Snapshot { live, statuses }, design))
}

pub fn current_claims(
    installation: &Installation,
    plan: &Value,
    keymap: &Value,
) -> Result<Option<Value>, String> {
    if !shared(keymap) {
        return Ok(None);
    };
    let scope = workspace(installation, plan)?;
    crate::page::project_claims(installation, scope, &keymap["collab"]).map(Some)
}

fn workspace<'a>(installation: &'a Installation, plan: &'a Value) -> Result<&'a str, String> {
    plan["effort"]["workspace"]
        .as_str()
        .or_else(|| installation.workspaces().first()?.get("id")?.as_str())
        .ok_or_else(|| "missing workspace".into())
}

/// Whether the project labels of the plan's workspace belong to the team.
fn team_labels(installation: &Installation, plan: &Value) -> Result<bool, String> {
    let scope = workspace(installation, plan)?;
    Ok(installation
        .workspaces()
        .iter()
        .find(|w| w["id"] == scope)
        .is_none_or(|w| w["team_labels"] != false))
}

pub(crate) type Linear = Client<'static, Value, LinearHttp, SystemTiming>;

pub(crate) fn client(installation: &Installation, plan: &Value) -> Result<Linear, String> {
    Client::connect(
        workspace(installation, plan)?,
        installation,
        installation,
        &LinearHttp,
        &SystemTiming,
    )
}

pub(crate) mod cleanup;
pub use cleanup::cleanup_worktrees;

mod hold;
mod load;

mod transition;

pub(crate) mod settings;
pub(crate) use settings::{coordinator_settings, worktree_title};

fn journal(dir: &std::path::Path, cmd: &str, old: &Value, new: &Value) {
    if let Err(e) = crate::local::record_workflow(dir, cmd, old, new) {
        eprintln!("warn: journal not written ({e})");
    }
}

fn shared(keymap: &Value) -> bool {
    keymap["collab"].as_object().is_some_and(|m| !m.is_empty())
}

pub(crate) mod levels;
pub(crate) mod plan_review;

pub(crate) use settings::agent as write_agent_settings;
pub(crate) use transition::{Workflow, move_node};
