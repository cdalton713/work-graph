//! Durable graph and readiness review gates.
use super::{levels::Level, *};
use crate::host::{StartKind, StartRequest, WorkerCommand, for_caller};
use crate::jobs::{launch, lifecycle::Context};
use clap::{Subcommand, ValueEnum};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Graph,
    Readiness,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Graph => "graph",
            Self::Readiness => "readiness",
        }
    }
    fn prefix(self) -> &'static str {
        match self {
            Self::Graph => "graph_review_",
            Self::Readiness => "readiness_review_",
        }
    }
    fn digest(self) -> &'static str {
        match self {
            Self::Graph => "structure",
            Self::Readiness => "text",
        }
    }
    fn seen(self) -> &'static str {
        match self {
            Self::Graph => "graph_seen",
            Self::Readiness => "readiness_seen",
        }
    }
    fn parts(self) -> &'static [Part] {
        match self {
            Self::Graph => &[Part::Graph],
            Self::Readiness => &[Part::Code, Part::Text],
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(super) enum Part {
    Graph,
    Code,
    Text,
}
impl Part {
    fn name(self) -> &'static str {
        match self {
            Self::Graph => "graph",
            Self::Code => "code",
            Self::Text => "text",
        }
    }
    fn prefix(self, kind: Kind) -> &'static str {
        if self == Self::Text {
            "readiness_text_"
        } else {
            kind.prefix()
        }
    }
    fn suffix(self) -> &'static str {
        if self == Self::Text { "-text" } else { "" }
    }
}

#[derive(Subcommand)]
pub(super) enum Action {
    Start {
        kind: Kind,
        #[arg(long)]
        run: bool,
        #[arg(long, conflicts_with = "fallback")]
        retry: bool,
        #[arg(long)]
        fallback: bool,
    },
    /// Prepare an unconfirmed start again after checking that no worker started.
    ResetStart { kind: Kind, part: Part },
    Result {
        kind: Kind,
        #[arg(long)]
        dispatch: String,
        #[arg(long)]
        report: PathBuf,
    },
    Settle {
        id: String,
        class: Resolution,
        #[arg(long)]
        note: String,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum Resolution {
    Fix,
    Contest,
    Escalate,
}
impl Resolution {
    fn name(self) -> &'static str {
        match self {
            Self::Fix => "fix",
            Self::Contest => "contest",
            Self::Escalate => "escalate",
        }
    }
}

fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn field(prefix: &str, key: &str) -> String {
    format!("{prefix}{key}")
}
fn hash(input: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(input))
}

// Match the load_attempt fingerprint, including Python's ASCII string encoding.
fn canonical(value: &Value) -> String {
    match value {
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(canonical).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => {
            let ordered: BTreeMap<_, _> = map.iter().collect();
            format!(
                "{{{}}}",
                ordered
                    .into_iter()
                    .map(|(k, v)| format!("{}: {}", canonical(&json!(k)), canonical(v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        _ => value
            .to_string()
            .chars()
            .map(|c| {
                if c.is_ascii() && c != '\u{7f}' {
                    c.to_string()
                } else {
                    c.encode_utf16(&mut [0; 2])
                        .iter()
                        .map(|n| format!("\\u{n:04x}"))
                        .collect()
                }
            })
            .collect(),
    }
}
fn digest(value: &Value) -> String {
    hash(canonical(value))
}

fn phase_digests(plan: &Value) -> BTreeMap<String, String> {
    array(&plan["phases"])
        .iter()
        .map(|phase| {
            let key = super::command::display(&phase["key"]);
            let point = |kind| {
                array(&plan["nodes"])
                    .iter()
                    .find(|n| super::command::display(&n["phase"]) == key && n["kind"] == kind)
                    .map_or(&Value::Null, |n| &n["key"])
            };
            let digest = digest(&json!({
                "target":phase["target"], "merge_point":point("merge-point"),
                "ship_point":point("ship-point"), "soak":phase["soak"]
            }));
            (key, digest)
        })
        .collect()
}

fn nodes(plan: &Value) -> BTreeMap<&str, &Value> {
    array(&plan["nodes"])
        .iter()
        .map(|n| (text(&n["key"]), n))
        .collect()
}

fn cross_edges(plan: &Value) -> BTreeSet<[String; 4]> {
    let nodes = nodes(plan);
    array(&plan["edges"])
        .iter()
        .filter_map(|edge| {
            let from = text(&edge["from"]);
            let to = text(&edge["to"]);
            let a = super::command::display(&nodes.get(from)?["phase"]);
            let b = super::command::display(&nodes.get(to)?["phase"]);
            (a != b).then_some([from.into(), to.into(), a, b])
        })
        .collect()
}

fn node_digest(plan: &Value, node: &Value) -> Value {
    let key = &node["key"];
    let edges = |direction, other| -> BTreeSet<&str> {
        array(&plan["edges"])
            .iter()
            .filter(|edge| &edge[direction] == key)
            .map(|edge| text(&edge[other]))
            .collect()
    };
    let sorted = |key| {
        array(&node[key])
            .iter()
            .filter_map(Value::as_str)
            .collect::<BTreeSet<_>>()
    };
    json!({
        "structure":digest(&json!({
            "kind":node["kind"], "phase":node["phase"], "lane":node["lane"],
            "role":node["role"], "by":node["by"],
            "incoming":edges("from","to"), "outgoing":edges("to","from")
        })),
        "text":digest(&json!({"acceptance":node["acceptance"],"owns":sorted("owns"),"shares":sorted("shares")}))
    })
}

pub(super) fn store_digests(plan: &Value, km: &mut Value) {
    for (key, node) in nodes(plan) {
        if km["nodes"][key].is_object() {
            km["nodes"][key]["digest"] = node_digest(plan, node);
        }
    }
    km["run"]["effort"]["graph_phases"] = phase_digests(plan)
        .iter()
        .map(|(phase, digest)| format!("{phase}:{digest}"))
        .collect::<Vec<_>>()
        .join(",")
        .into();
    km["run"]["effort"]["graph_edges"] = json!(cross_edges(plan));
}

pub(crate) fn set_mode(km: &mut Value, level: &str) {
    let row = &mut km["run"]["effort"];
    if row.is_null() {
        *row = json!({});
    }
    if level == "off"
        && let Some(fields) = row.as_object_mut()
    {
        fields.retain(|key, _| {
            !["graph_review_", "readiness_review_", "readiness_text_"]
                .iter()
                .any(|prefix| key.starts_with(prefix))
        });
        // Old open findings remain in the metrics but cannot hold a new cycle.
        for (key, finding) in fields.iter_mut() {
            if key.starts_with("plan_finding_") && holds(finding) {
                finding["state"] = "disabled".into();
            }
        }
    }
    row["plan_review_seen"] = level.into();
}

fn current_digest(plan: &Value, km: &Value, node: &Value, kind: Kind) -> String {
    let entry = &km["nodes"][text(&node["key"])];
    entry["digest"][kind.digest()]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| text(&node_digest(plan, node)[kind.digest()]).to_owned())
}

fn holds(f: &Value) -> bool {
    f["severity"] == "blocking"
        && f["closed"] != true
        && matches!(f["state"].as_str(), Some("open" | "fix" | "contest"))
}
fn findings(row: &Value) -> impl Iterator<Item = (&str, &Value)> {
    row.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.strip_prefix("plan_finding_")?, value)))
}
fn names(finding: &Value, key: &str) -> bool {
    array(&finding["nodes"]).iter().any(|node| node == key)
}

fn pending_scope(plan: &Value, km: &Value, kind: Kind) -> BTreeSet<String> {
    reported_scope(&km["run"]["effort"], kind).unwrap_or_else(|| changed_scope(plan, km, kind))
}

fn reported_scope(row: &Value, kind: Kind) -> Option<BTreeSet<String>> {
    if row[field(kind.prefix(), "state")] != "reported" {
        return None;
    }
    let blockers: Vec<_> = findings(row)
        .map(|(_, f)| f)
        .filter(|f| f["kind"] == kind.name() && holds(f))
        .collect();
    if round(row, kind) != 1 || blockers.iter().any(|f| f["state"] == "open") {
        return Some(BTreeSet::new());
    }
    Some(
        blockers
            .into_iter()
            .flat_map(|f| array(&f["nodes"]))
            .map(|v| text(v).to_owned())
            .collect(),
    )
}

fn review_running(row: &Value, kind: Kind) -> bool {
    let prefix = kind.prefix();
    row[field(prefix, "cycle_state")] == "running" && row[field(prefix, "state")] != "reported"
}

fn changed_scope(plan: &Value, km: &Value, kind: Kind) -> BTreeSet<String> {
    let row = &km["run"]["effort"];
    let graph = nodes(plan);
    let changed = |key: &str, node: &Value| {
        km["run"]["nodes"][key][kind.seen()] != current_digest(plan, km, node, kind)
    };
    if kind == Kind::Readiness {
        return text(&row["wave"])
            .split(',')
            .filter(|key| {
                graph.get(*key).is_some_and(|node| {
                    matches!(node["kind"].as_str(), Some("task" | "spike"))
                        && km["run"]["nodes"][*key]["dispatch"].is_null()
                        && changed(key, node)
                })
            })
            .map(str::to_owned)
            .collect();
    }

    let mut scope: BTreeSet<_> = graph
        .iter()
        .filter_map(|(&key, node)| changed(key, node).then_some(key))
        .collect();
    let mut adjacent = BTreeSet::new();
    for edge in array(&plan["edges"]) {
        let a = text(&edge["from"]);
        let b = text(&edge["to"]);
        if scope.contains(a) {
            adjacent.insert(b);
        }
        if scope.contains(b) {
            adjacent.insert(a);
        }
    }
    scope.extend(adjacent);
    let mut phases: BTreeSet<_> = scope
        .iter()
        .filter_map(|key| {
            let node = graph.get(key)?;
            matches!(
                node["kind"].as_str(),
                Some("merge-point" | "ship-point" | "ops")
            )
            .then(|| super::command::display(&node["phase"]))
        })
        .collect();
    let seen: BTreeMap<_, _> = text(&row["graph_phases_seen"])
        .split(',')
        .filter_map(|s| s.split_once(':'))
        .collect();
    for (phase, digest) in phase_digests(plan) {
        if seen.get(phase.as_str()) != Some(&digest.as_str()) {
            phases.insert(phase);
        }
    }
    let current_edges = cross_edges(plan);
    let seen_edges = serde_json::from_value(row["graph_edges_seen"].clone()).unwrap_or_default();
    for edge in current_edges.symmetric_difference(&seen_edges) {
        phases.extend([edge[2].clone(), edge[3].clone()]);
    }
    scope.extend(graph.iter().filter_map(|(&key, node)| {
        phases
            .contains(&super::command::display(&node["phase"]))
            .then_some(key)
    }));
    scope.into_iter().map(str::to_owned).collect()
}

fn round(row: &Value, kind: Kind) -> u64 {
    row[field(kind.prefix(), "round")].as_u64().unwrap_or(1)
}
fn contains(keys: &Value, key: &str) -> bool {
    array(keys).iter().any(|v| v == key)
}

fn timeout(config: &Value) -> i64 {
    config["plan_review_minutes"].as_i64().unwrap_or(30) * 60
}
fn age(row: &Value, prefix: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(text(&row[field(prefix, "started_at")]))
        .ok()
        .map(|start| {
            chrono::Utc::now()
                .timestamp()
                .saturating_sub(start.timestamp())
                .max(0)
        })
}

fn reviewer(
    installation: &Installation,
    plan: &Value,
    fallback: bool,
) -> Result<(Value, bool), String> {
    let roles = installation
        .config
        .agents(plan)
        .map_err(|e| e.to_string())?;
    let writer = roles["coordinator"]["agent"].as_str().unwrap_or_else(|| {
        if std::env::var_os("CLAUDE_CODE_ENTRYPOINT").is_some() {
            "claude"
        } else {
            "codex"
        }
    });
    if fallback {
        return Ok((json!({"agent":writer}), true));
    }
    let mut settings = roles.get("reviewer").cloned().unwrap_or(json!({}));
    if settings
        .get("agent")
        .is_some_and(|agent| !matches!(agent.as_str(), Some("codex" | "claude")))
    {
        return Err("agents.reviewer.agent: must be claude or codex".into());
    }
    let mut degraded = false;
    if !settings["agent"].is_string() {
        let installed = for_caller()
            .installed_agents()
            .into_result()
            .unwrap_or_default();
        let (agent, is_degraded) =
            reviewer_agent(writer, |name| installed.iter().any(|id| id == name))
                .ok_or("the coordinator has no supported agent")?;
        settings["agent"] = agent.into();
        degraded = is_degraded;
    }
    Ok((settings, degraded))
}

pub(crate) fn reviewer_agent(
    writer: &str,
    installed: impl FnOnce(&str) -> bool,
) -> Option<(&str, bool)> {
    let other = match writer {
        "codex" => "claude",
        "claude" => "codex",
        _ => return None,
    };
    Some(if installed(other) {
        (other, false)
    } else {
        (writer, true)
    })
}

fn running_line(row: &Value, kind: Kind, config: &Value) -> (&'static str, String) {
    let detail = format!("{} review round {}", kind.name(), round(row, kind));
    let mut waiting = None;
    for part in kind.parts() {
        let prefix = part.prefix(kind);
        if row[field(prefix, "part_reported")] == true {
            continue;
        }
        let Some(age) = age(row, prefix) else {
            if row[field(prefix, "step")] == "start"
                && !row[field(prefix, "retry_request")].is_string()
            {
                return (
                    "wait",
                    format!(
                        "plan-reviewer @effort: {detail}, {} worker start has no receipt",
                        part.name()
                    ),
                );
            }
            return (
                "do",
                format!("{}-review @effort: resume {detail}", kind.name()),
            );
        };
        let dispatch = text(&row[field(prefix, "dispatch")]);
        if age < timeout(config) {
            waiting.get_or_insert_with(|| {
                (
                    "wait",
                    format!(
                        "plan-reviewer @effort: {detail}, dispatch {dispatch}, {}m",
                        age / 60
                    ),
                )
            });
            continue;
        }
        return match text(&row[field(prefix, "attempt")]) {
            "fallback" => (
                "wait",
                format!("human @effort: {detail} did not finish (3 workers)"),
            ),
            "retry" if row["autonomy_seen"] == "supervised" => (
                "wait",
                format!("human @effort: {detail} did not finish (2 workers)"),
            ),
            "retry" => ("do", format!("plan-review-fallback @effort: {detail}")),
            _ => ("do", format!("plan-review-retry @effort: {detail}")),
        };
    }
    waiting.unwrap_or_else(|| {
        (
            "wait",
            format!("plan-reviewer @effort: {detail}, recording reports"),
        )
    })
}

pub(crate) struct Gate {
    scopes: [BTreeSet<String>; 2],
    changed: [BTreeSet<String>; 2],
    agent: String,
}

impl Gate {
    pub(crate) fn read(
        installation: &Installation,
        plan: &Value,
        km: &Value,
    ) -> Result<Option<Self>, String> {
        let effort = &km["run"]["effort"];
        if effort["plan_review_seen"] != "on" {
            return Ok(None);
        }
        let kinds = [Kind::Graph, Kind::Readiness];
        let changed = kinds.map(|kind| changed_scope(plan, km, kind));
        let scopes = std::array::from_fn(|index| {
            let kind = kinds[index];
            if review_running(effort, kind) {
                BTreeSet::new()
            } else {
                reported_scope(effort, kind).unwrap_or_else(|| changed[index].clone())
            }
        });
        let agent = if scopes.iter().all(BTreeSet::is_empty) {
            String::new()
        } else {
            text(&reviewer(installation, plan, false)?.0["agent"]).to_owned()
        };
        Ok(Some(Self {
            scopes,
            changed,
            agent,
        }))
    }

    pub(crate) fn line(
        &self,
        km: &Value,
        config: &Value,
        key: &str,
        identifier: &str,
    ) -> Option<(&'static str, String)> {
        let row = &km["run"]["effort"];
        for (index, kind) in [Kind::Graph, Kind::Readiness].into_iter().enumerate() {
            let scope = &self.scopes[index];
            let changed = self.changed[index].contains(key);
            let prefix = kind.prefix();
            if review_running(row, kind) {
                if changed || contains(&row[field(prefix, "scope")], key) {
                    return Some(running_line(row, kind, config));
                }
            } else if scope.contains(key) {
                let (round, summary) = (
                    if row[field(prefix, "state")] == "reported" {
                        2
                    } else {
                        1
                    },
                    if kind == Kind::Graph {
                        format!("{} nodes", scope.len())
                    } else {
                        scope.iter().cloned().collect::<Vec<_>>().join(",")
                    },
                );
                return Some((
                    "do",
                    format!(
                        "{}-review @effort round {round}: {summary}, agent {}",
                        kind.name(),
                        self.agent
                    ),
                ));
            }
            let ids = findings(row)
                .filter(|(_, f)| f["kind"] == kind.name() && holds(f) && names(f, key))
                .map(|(id, _)| id)
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                return Some((
                    "do",
                    format!("plan-finding {key} {identifier}: {}", ids.join(",")),
                ));
            }
            if changed && row[field(prefix, "state")] == "reported" {
                return Some((
                    "wait",
                    format!(
                        "plan-reviewer @effort: {} review round {} awaits completion",
                        kind.name(),
                        round(row, kind)
                    ),
                ));
            }
        }
        None
    }

    pub(crate) fn graph_line(&self, km: &Value, config: &Value) -> Option<(&'static str, String)> {
        let row = &km["run"]["effort"];
        if review_running(row, Kind::Graph) {
            return Some(running_line(row, Kind::Graph, config));
        }
        let scope = &self.scopes[0];
        if scope.is_empty() {
            return None;
        }
        let round = if row["graph_review_state"] == "reported" {
            2
        } else {
            1
        };
        Some((
            "do",
            format!(
                "graph-review @effort round {round}: {} nodes, agent {}",
                scope.len(),
                self.agent
            ),
        ))
    }

    pub(crate) fn finding_lines(&self, km: &Value) -> BTreeMap<String, String> {
        let effort = &km["run"]["effort"];
        let mut lines: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for (id, finding) in findings(effort).filter(|(_, f)| holds(f) && f["state"] == "open") {
            let cycle = format!("{}_review_cycle_state", text(&finding["kind"]));
            if effort[cycle] != "reported" {
                continue;
            }
            for key in array(&finding["nodes"]).iter().filter_map(Value::as_str) {
                lines.entry(key.into()).or_default().push(id);
            }
        }
        lines
            .into_iter()
            .map(|(key, ids)| {
                let ident = km["nodes"][&key]["identifier"].as_str().unwrap_or("-");
                let line = format!("plan-finding {key} {ident}: {}", ids.join(","));
                (key, line)
            })
            .collect()
    }
}

pub(super) fn approval_digest(row: &Value) -> String {
    digest(&json!([
        row["graph_seen"],
        row["readiness_seen"],
        row["readiness_description"]
    ]))
}

pub(crate) fn approval_needed(km: &Value, key: &str) -> bool {
    let row = &km["run"]["nodes"][key];
    km["run"]["effort"]["plan_review_seen"] == "on"
        && km["run"]["effort"]["autonomy_seen"] == "supervised"
        && row["readiness_approved"] != approval_digest(row)
}

pub(crate) fn clean_description(description: &str) -> String {
    static NOTES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?ms)^\+\+\+ Agent notes\n\nwork-graph node .*?^\+\+\+[ \t]*$").unwrap()
    });
    NOTES
        .replace_all(&description.replace("\r\n", "\n"), "")
        .trim_end()
        .to_owned()
}

pub(crate) fn dispatch_gate(
    ctx: &Context,
    km: &Value,
    key: &str,
    entry: &Value,
    issue: &Value,
) -> Result<(), String> {
    let labels = array(&issue["project"]["labels"]["nodes"]);
    if Level::PlanReview.read(labels) != "on" {
        return Ok(());
    }
    let mut view = km.clone();
    set_mode(&mut view, "on");
    view["run"]["effort"]["autonomy_seen"] = Level::Autonomy.read(labels).into();
    if entry["digest"].is_object() && entry["digest"] != node_digest(ctx.plan, ctx.node(key)?) {
        return Err(format!(
            "FAIL {key}: plan inputs changed; run wg load --apply before dispatch"
        ));
    }
    if let Some((_, line)) = Gate::read(ctx.install, ctx.plan, &view)?.and_then(|g| {
        g.line(
            &view,
            ctx.install.config.settings(),
            key,
            text(&entry["identifier"]),
        )
    }) {
        return Err(format!("FAIL {key}: {line}"));
    }
    let description = hash(clean_description(text(&issue["description"])));
    if view["run"]["nodes"][key]["readiness_description"] != description {
        ctx.change(key, COMMAND, |row| {
            row.as_object_mut()
                .ok_or("invalid run row")?
                .remove("readiness_seen");
            Ok(())
        })?;
        return Err(format!(
            "FAIL {key}: the description changed after the readiness review; wg plan-review {} start readiness",
            ctx.dir.display()
        ));
    }
    if approval_needed(&view, key) {
        return Err(format!(
            "FAIL {key}: approve the graph and readiness review before dispatch"
        ));
    }
    Ok(())
}

const COMMAND: &str = "plan-review";

fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}
fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}
fn fingerprint(dir: &Path) -> Result<Value, String> {
    let folder = crate::state::files(dir);
    Ok(json!({
        "plan_md":hash(read_file(&folder.join("PLAN.md"))?),
        "plan_json":hash(read_file(&folder.join("plan.json"))?),
        "head":String::from_utf8_lossy(&git(dir, &["rev-parse", "HEAD"])?).trim(),
        "status":hash(git(dir, &["status","--porcelain=v1","-z"])?)
    }))
}
pub(super) fn record_load(dir: &Path, km: &mut Value) -> Result<(), String> {
    let effort = &mut km["run"]["effort"];
    if [Kind::Graph, Kind::Readiness]
        .iter()
        .any(|kind| effort[field(kind.prefix(), "cycle_state")] == "running")
    {
        effort["graph_review_loaded"] = fingerprint(dir)?;
    }
    Ok(())
}

fn descriptions(
    ctx: &Context,
    km: &Value,
    keys: &BTreeSet<String>,
) -> Result<BTreeMap<String, String>, String> {
    if keys.is_empty() {
        return Ok(BTreeMap::new());
    }
    let ids = keys
        .iter()
        .map(|key| {
            km["nodes"][key]["id"]
                .as_str()
                .map(|id| (id, key))
                .ok_or_else(|| format!("{key}: issue is not loaded"))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    let r = ctx.request(
        "query($ids:[ID!],$limit:Int!){issues(first:$limit,filter:{id:{in:$ids}}){nodes{id description}}}",
        json!({"ids":ids.keys().collect::<Vec<_>>(),"limit":ids.len()}),
    )?;
    let result: BTreeMap<_, _> = array(&r["issues"]["nodes"])
        .iter()
        .filter_map(|issue| {
            let key = ids.get(text(&issue["id"]))?;
            Some((
                (*key).clone(),
                clean_description(text(&issue["description"])),
            ))
        })
        .collect();
    if result.len() != keys.len() {
        return Err("Linear did not return every readiness description".into());
    }
    Ok(result)
}

fn scope_for_start(
    ctx: &Context,
    km: &Value,
    kind: Kind,
    round: u64,
) -> Result<(BTreeSet<String>, BTreeMap<String, String>), String> {
    let mut keys = pending_scope(ctx.plan, km, kind);
    if kind == Kind::Graph {
        return Ok((keys, BTreeMap::new()));
    }
    if round == 1 {
        // A manual start also catches edits to Linear descriptions after a review.
        let wave = text(&km["run"]["effort"]["wave"])
            .split(',')
            .filter_map(|key| {
                let node = ctx.node(key).ok()?;
                (matches!(node["kind"].as_str(), Some("task" | "spike"))
                    && km["run"]["nodes"][key]["dispatch"].is_null())
                .then_some(key.to_owned())
            })
            .collect();
        let mut descriptions = descriptions(ctx, km, &wave)?;
        descriptions.retain(|key, body| {
            keys.contains(key) || km["run"]["nodes"][key]["readiness_description"] != hash(body)
        });
        keys.extend(descriptions.keys().cloned());
        return Ok((keys, descriptions));
    }
    let descriptions = descriptions(ctx, km, &keys)?;
    Ok((keys, descriptions))
}

fn spec_body(
    ctx: &Context,
    km: &Value,
    part: Part,
    kind: Kind,
    cycle: &Value,
    descriptions: &BTreeMap<String, String>,
) -> Result<String, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("HOME must be absolute")?;
    let egm = home.join(".local/share/work-graph/skills/egm/current");
    let dir = ctx.dir.canonicalize().map_err(|e| e.to_string())?;
    let folder = crate::state::files(&dir);
    let round = cycle["round"].as_u64().ok_or("review has no round")?;
    let keys = array(&cycle["scope"]).iter().map(text).collect::<Vec<_>>();
    let make_paths = |files: &[&str]| {
        files
            .iter()
            .map(|f| format!("- {}", egm.join(f).display()))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let (personas, checks) = match part {
        Part::Graph => (
            make_paths(&[
                "agents/design_critic.md",
                "agents/zoom_out.md",
                "resources/document_standards/zoom-out-standard.md",
            ]),
            "Look for missing or needless edges, phases that cannot ship, missing operations nodes for deploys, backfills, flag flips and production checks, and gaps in expand/migrate/contract sequences.",
        ),
        Part::Code => (
            make_paths(&[
                "agents/implementation_readiness.md",
                "agents/codebase_details.md",
                "resources/document_standards/implementation-readiness-standard.md",
            ]),
            "Check whether a worker can implement each node from its description and card. Find unstated assumptions and verification that fails to prove acceptance. Read only the listed paths at the listed commit with git show.",
        ),
        Part::Text => (
            make_paths(&["agents/comprehension.md"]),
            "Paraphrase each node from its description and card. Find ambiguity or missing information. Do not open the repository.",
        ),
    };
    let mut inputs = String::new();
    if part == Part::Graph {
        inputs = format!(
            "- {}\n- {}",
            folder.join("PLAN.md").display(),
            folder.join("plan.json").display()
        );
    } else {
        for key in &keys {
            let node = ctx.node(key)?;
            let (_, card) =
                crate::local::render_card(node, &km["nodes"][*key], &km["run"]["nodes"][*key]);
            inputs += &format!("\n### {key}\n\n{}\n\n{card}\n\n", descriptions[*key]);
            if part == Part::Code {
                let phase = array(&ctx.plan["phases"])
                    .iter()
                    .find(|p| {
                        super::command::display(&p["key"])
                            == super::command::display(&node["phase"])
                    })
                    .ok_or("missing phase")?;
                let target = format!("refs/remotes/origin/{}", text(&phase["target"]));
                let commit = git(&dir, &["rev-parse", "--verify", &target])?;
                inputs += &format!("\nCommit: {}\n", String::from_utf8_lossy(&commit).trim());
            }
        }
    }
    if round == 2 {
        inputs += "\nRound 1 findings and resolutions. Check only that each listed finding is fixed or that its contest holds. Raise no new finding.\n\n";
        for (id, finding) in findings(&km["run"]["effort"])
            .filter(|(_, f)| f["kind"] == kind.name() && f["part"] == part.name() && holds(f))
        {
            inputs += &format!("{id}: {finding}\n");
        }
    }
    let report = folder.join("evidence/plan-review").join(format!(
        "{}-{round}{}.json",
        kind.name(),
        part.suffix()
    ));
    let template = include_str!("../../../skills/work-graph/references/plan-review-spec.md");
    let vars = BTreeMap::from([
        ("kind", kind.name().to_owned()),
        ("part", part.name().to_owned()),
        ("round", round.to_string()),
        ("scope", keys.join(", ")),
        ("personas", personas),
        ("checks", checks.to_owned()),
        ("inputs", inputs),
        ("report", report.display().to_string()),
    ]);
    static PLACEHOLDER: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\{\{([a-z]+)\}\}").unwrap());
    Ok(PLACEHOLDER
        .replace_all(template, |m: &regex::Captures<'_>| vars[&m[1]].clone())
        .into_owned())
}

fn spec_path(dir: &Path, kind: Kind, part: Part, round: u64, attempt: &str) -> PathBuf {
    let suffix = if attempt == "first" {
        String::new()
    } else {
        format!("-{attempt}")
    };
    crate::state::files(dir).join("specs").join(format!(
        "plan-review-{}-{round}{}{suffix}.md",
        kind.name(),
        part.suffix()
    ))
}

fn prepare_cycle(ctx: &Context, km: &Value, kind: Kind) -> Result<(), String> {
    let effort = &km["run"]["effort"];
    let prefix = kind.prefix();
    let round = if effort[field(prefix, "state")] == "reported" {
        if round(effort, kind) != 1
            || findings(effort)
                .any(|(_, f)| f["kind"] == kind.name() && holds(f) && f["state"] == "open")
        {
            return Err("settle open blocking findings first".into());
        }
        2
    } else {
        1
    };
    let (scope, descriptions) = scope_for_start(ctx, km, kind, round)?;
    if scope.is_empty() {
        return Err(format!("no nodes need {} review", kind.name()));
    }
    for key in &scope {
        let entry = &km["nodes"][key];
        if !entry["id"].is_string()
            || (entry["digest"].is_object()
                && entry["digest"] != node_digest(ctx.plan, ctx.node(key)?))
        {
            return Err(format!(
                "{key}: run wg load --apply before starting plan review"
            ));
        }
    }
    let digests = scope
        .iter()
        .map(|key| {
            Ok((
                key.clone(),
                current_digest(ctx.plan, km, ctx.node(key)?, kind),
            ))
        })
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    let descriptions_hashes = descriptions
        .iter()
        .map(|(key, description)| (key, hash(description)))
        .collect::<BTreeMap<_, _>>();
    let cycle_counter = format!("plan_review_{}_cycles", kind.name());
    let mut cycle = json!({
        "round":round,"scope":scope,"digests":digests,"descriptions":descriptions_hashes,
        "cycle":effort[&cycle_counter].as_u64().unwrap_or(0) + u64::from(round == 1),
        "phases":phase_digests(ctx.plan).iter().map(|(phase, digest)| format!("{phase}:{digest}")).collect::<Vec<_>>().join(","),
        "edges":cross_edges(ctx.plan)
    });
    let (agent, degraded) = reviewer(ctx.install, ctx.plan, false)?;
    cycle["cycle_state"] = "running".into();
    cycle["degraded"] =
        (degraded || (round == 2 && effort[field(prefix, "degraded")] == true)).into();
    let dir = ctx.dir.canonicalize().map_err(|e| e.to_string())?;
    let evidence = crate::state::files(&dir).join("evidence/plan-review");
    fs::create_dir_all(&evidence).map_err(|e| e.to_string())?;
    let mut jobs = Vec::new();
    let before = fingerprint(&dir)?;
    for &part in kind.parts() {
        let body = spec_body(ctx, km, part, kind, &cycle, &descriptions)?;
        let path = spec_path(&dir, kind, part, round, "first");
        launch::write_spec(&path, &body)?;
        jobs.push((
            part.prefix(kind),
            json!({
                "state":"prepared","step":"spec","job":"plan-review","attempt":"first",
                "spec":hash(read_file(&path)?),"snapshot":before,"path":dir,
                "agent":agent["agent"],"model":agent["model"],"effort":agent["effort"]
            }),
        ));
    }
    ctx.save(COMMAND, |km| {
        let row = &mut km["run"]["effort"];
        // The live label can be on before the coordinator records that change.
        if row["plan_review_seen"] == "off" && effort["plan_review_seen"] != "off" {
            return Err("plan review was turned off".into());
        }
        if row.is_null() {
            *row = json!({});
        }
        let effort = row.as_object_mut().ok_or("invalid effort row")?;
        effort.retain(|key, _| {
            !kind
                .parts()
                .iter()
                .any(|part| key.starts_with(part.prefix(kind)))
        });
        effort.insert(cycle_counter, cycle["cycle"].clone());
        for (p, values) in jobs.into_iter().chain([(prefix, cycle)]) {
            effort.extend(
                values
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (field(p, k), v.clone())),
            );
        }
        Ok(())
    })
}

fn reset_start(ctx: &Context, kind: Kind, part: Part) -> Result<(), String> {
    if !kind.parts().contains(&part) {
        return Err(format!("{} has no {} reviewer", kind.name(), part.name()));
    }
    let prefix = part.prefix(kind);
    ctx.save(COMMAND, |km| {
        let row = &mut km["run"]["effort"];
        if row[field(kind.prefix(), "cycle_state")] != "running"
            || row[field(prefix, "state")] != "prepared"
            || row[field(prefix, "step")] != "start"
            || row[field(prefix, "retry_request")].is_string()
            || row[field(prefix, "dispatch")].is_string()
            || row[field(prefix, "started_at")].is_string()
        {
            return Err("no unconfirmed reviewer start to reset".into());
        }
        row[field(prefix, "snapshot")] = fingerprint(ctx.dir)?;
        row[field(prefix, "step")] = "spec".into();
        Ok(())
    })?;
    println!("{} {} reviewer start reset", kind.name(), part.name());
    Ok(())
}

fn start(
    ctx: &Context,
    km: &Value,
    kind: Kind,
    run: bool,
    requested: &str,
    autonomy: &str,
) -> Result<u8, String> {
    let row = &km["run"]["effort"];
    if row[field(kind.prefix(), "cycle_state")] != "running" {
        if requested != "first" {
            return Err("no running review to retry".into());
        }
        prepare_cycle(ctx, km, kind)?;
    }
    let state = ctx.km()?;
    let row = &state["run"]["effort"];
    let round = round(row, kind);
    let dir = ctx.dir.canonicalize().map_err(|e| e.to_string())?;
    let host = for_caller();
    let mut launched = false;
    let mut result = 0;
    for &part in kind.parts() {
        let prefix = part.prefix(kind);
        let target = launch::JobRow::Effort(prefix);
        let mut job = target.read(row);
        if job["part_reported"] == true {
            continue;
        }
        let attempt = text(&job["attempt"]).to_owned();
        if job["state"] == "running" {
            let expired =
                age(row, prefix).is_some_and(|age| age >= timeout(ctx.install.config.settings()));
            let expected = match attempt.as_str() {
                "first" => "retry",
                "retry" if autonomy != "supervised" => "fallback",
                _ => "",
            };
            if requested != expected || !expired {
                continue;
            }
            let original = spec_path(&dir, kind, part, round, "first");
            let bytes = read_file(&original)?;
            if job["spec"] != hash(&bytes) {
                return Err("review spec changed".into());
            }
            let body = String::from_utf8(bytes).map_err(|e| e.to_string())?;
            launch::write_spec(
                &spec_path(&dir, kind, part, round, requested),
                body.strip_suffix('\n')
                    .ok_or("review spec has no final newline")?,
            )?;
            job["attempt"] = requested.into();
            job["state"] = "prepared".into();
            job["step"] = "spec".into();
            job["snapshot"] = fingerprint(&dir)?;
            job.as_object_mut().unwrap().remove("dispatch");
            job.as_object_mut().unwrap().remove("started_at");
            if requested == "fallback" {
                let (agent, _) = reviewer(ctx.install, ctx.plan, true)?;
                job["agent"] = agent["agent"].clone();
                job["model"] = Value::Null;
                job["effort"] = Value::Null;
            }
            ctx.save(COMMAND, |km| {
                let effort = &mut km["run"]["effort"];
                let dispatch = field(prefix, "dispatch");
                if effort[field(kind.prefix(), "cycle_state")] != "running"
                    || effort[&dispatch] != row[&dispatch]
                {
                    return Err("review dispatch changed before preparing the new start".into());
                }
                for key in [
                    "attempt",
                    "state",
                    "step",
                    "dispatch",
                    "agent",
                    "model",
                    "effort",
                    "started_at",
                    "snapshot",
                ] {
                    effort[field(prefix, key)] = job[key].clone();
                }
                if requested == "fallback" {
                    effort[field(kind.prefix(), "degraded")] = true.into();
                }
                Ok(())
            })?;
        } else if requested != "first" && attempt != requested {
            continue;
        }
        if job["start_host"]
            .as_str()
            .is_some_and(|name| name != host.name())
        {
            return Err("resume the reviewer start on its original host".into());
        }
        let path = spec_path(&dir, kind, part, round, text(&job["attempt"]));
        if job["spec"] != hash(read_file(&path)?) {
            return Err("review spec changed".into());
        }
        let title = format!("{} review, round {round}, {}", kind.name(), part.name());
        let request = StartRequest::new(
            &job,
            &path,
            &title,
            StartKind::Review {
                kind: kind.name(),
                prefix,
                part: part.name(),
            },
        )?;
        launched = true;
        if run {
            result = result.max(host.start_worker(ctx, "@effort", &request)?);
        } else {
            print!(
                "{}",
                host.printed_follow_up(&dir, "@effort", &WorkerCommand::Start(request))
            );
        }
    }
    if !launched {
        return Err("no reviewer is eligible for this start".into());
    }
    Ok(result)
}

#[derive(Deserialize)]
struct Report {
    kind: Kind,
    part: Part,
    round: u64,
    scope: BTreeSet<String>,
    covered: BTreeSet<String>,
    findings: Vec<Finding>,
}
#[derive(Deserialize)]
struct Finding {
    id: String,
    round1_id: Option<String>,
    severity: String,
    nodes: BTreeSet<String>,
    #[serde(rename = "type")]
    category: String,
    finding: String,
    fix: String,
    verdict: Option<String>,
}

fn bump(row: &mut Value, key: &str, delta: u64) {
    row[key] = row[key].as_u64().unwrap_or(0).saturating_add(delta).into();
}

fn mark(km: &mut Value, kind: Kind, key: &str, digest: Value, description: Value, state: &str) {
    if km["nodes"][key].is_object() {
        let row = &mut km["run"]["nodes"][key];
        row[kind.seen()] = digest;
        row[format!("{}_review_state", kind.name())] = state.into();
        if kind == Kind::Readiness {
            row["readiness_description"] = description;
        }
    }
}

fn finish(km: &mut Value, kind: Kind, state: &str) {
    let prefix = kind.prefix();
    let row = &mut km["run"]["effort"];
    row[field(prefix, "state")] = state.into();
    row[field(prefix, "cycle_state")] = state.into();
}

fn record_report(km: &mut Value, kind: Kind, report: &Report, elapsed: u64) -> Result<(), String> {
    let prefix = kind.prefix();
    let row = &mut km["run"]["effort"];
    let id_ok =
        |id: &str| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let mut fields = BTreeSet::new();
    // The cycle counter keeps earlier findings available for metrics when a persona reuses an ID.
    let cycle = row[field(prefix, "cycle")].as_u64().unwrap_or(1);
    for finding in &report.findings {
        if !id_ok(&finding.id)
            || !fields.insert(&finding.id)
            || finding.nodes.is_empty()
            || !finding.nodes.is_subset(&report.scope)
            || !matches!(finding.severity.as_str(), "blocking" | "note")
            || !matches!(
                finding.category.as_str(),
                "edge"
                    | "ops"
                    | "shippable"
                    | "expand-contract"
                    | "text"
                    | "assumption"
                    | "verification"
            )
        {
            return Err(format!("invalid finding {}", finding.id));
        }
        if report.round == 1 {
            if finding.round1_id.is_some() || finding.verdict.is_some() {
                return Err("round 1 cannot give a verdict".into());
            }
            let id = format!(
                "{}-{cycle}-{}-{}",
                kind.name(),
                report.part.name(),
                finding.id
            );
            row[format!("plan_finding_{id}")] = json!({
                "kind":kind.name(),"severity":finding.severity,"nodes":finding.nodes,"type":finding.category,
                "state":if finding.severity == "blocking" {"open"} else {"note"},
                "finding":finding.finding,"fix":finding.fix,"cycle":cycle,"part":report.part.name()
            });
        } else {
            let id = finding
                .round1_id
                .as_deref()
                .filter(|id| id_ok(id))
                .ok_or("round 2 requires round1_id")?;
            let item = &mut row[format!("plan_finding_{id}")];
            if item["kind"] != kind.name()
                || !holds(item)
                || item["part"] != report.part.name()
                || !matches!(item["state"].as_str(), Some("fix" | "contest"))
                || array(&item["nodes"])
                    .iter()
                    .map(text)
                    .ne(finding.nodes.iter().map(String::as_str))
            {
                return Err(format!("round 2 cannot change finding {id}"));
            }
            let verdict = match finding.verdict.as_deref() {
                Some("fixed" | "contest holds") => "resolved",
                Some("still open") => "open",
                _ => return Err(format!("invalid verdict for {id}")),
            };
            if item["verdict"].is_string() {
                return Err(format!("duplicate round 2 verdict for {id}"));
            }
            item["verdict"] = verdict.into();
        }
    }
    if report.round == 2
        && findings(row).any(|(_, finding)| {
            finding["kind"] == kind.name()
                && finding["part"] == report.part.name()
                && holds(finding)
                && finding["verdict"].is_null()
        })
    {
        return Err(
            "round 2 report needs a verdict for every finding assigned to this reviewer".into(),
        );
    }
    row[field(report.part.prefix(kind), "part_reported")] = true.into();
    bump(row, "reviewer_minutes", elapsed);
    if !kind
        .parts()
        .iter()
        .all(|part| row[field(part.prefix(kind), "part_reported")] == true)
    {
        if report.part == Part::Text {
            row["readiness_text_state"] = "reported".into();
        }
        return Ok(());
    }
    if report.round == 2 {
        for (key, value) in row.as_object_mut().unwrap().iter_mut() {
            if key.starts_with("plan_finding_") && value["kind"] == kind.name() && holds(value) {
                value["state"] = if value["verdict"] == "resolved" {
                    value["resolution"].clone()
                } else {
                    "open".into()
                };
                value["closed"] = (value["verdict"] == "resolved").into();
            }
        }
    }
    let blockers: BTreeSet<_> = findings(row)
        .filter(|(_, f)| f["kind"] == kind.name() && holds(f))
        .flat_map(|(_, f)| array(&f["nodes"]))
        .map(|v| text(v).to_owned())
        .collect();
    let state = if blockers.is_empty() {
        if report.round == 1 {
            "clean"
        } else {
            "resolved"
        }
    } else {
        "reported"
    };
    let digests = row[field(prefix, "digests")].clone();
    let descriptions = row[field(prefix, "descriptions")].clone();
    let card_state = if row[field(prefix, "degraded")] == true {
        format!("{state} (degraded)")
    } else {
        state.to_owned()
    };
    if kind == Kind::Graph && report.round == 1 {
        row["graph_phases_seen"] = row[field(prefix, "phases")].clone();
        row["graph_edges_seen"] = row[field(prefix, "edges")].clone();
    }
    finish(km, kind, state);
    for key in &report.scope {
        if !blockers.contains(key) {
            mark(
                km,
                kind,
                key,
                digests[key].clone(),
                descriptions[key].clone(),
                &card_state,
            );
        } else if km["nodes"][key].is_object() {
            km["run"]["nodes"][key][format!("{}_review_state", kind.name())] = "blocked".into();
        }
    }
    Ok(())
}

fn result(
    ctx: &Context,
    km: &Value,
    kind: Kind,
    dispatch: &str,
    path: &Path,
) -> Result<(), String> {
    let report: Report = serde_json::from_slice(&read_file(path)?)
        .map_err(|e| format!("invalid reviewer report: {e}"))?;
    let effort = &km["run"]["effort"];
    let prefix = kind.prefix();
    let part = report.part.prefix(kind);
    let scope: BTreeSet<String> = serde_json::from_value(effort[field(prefix, "scope")].clone())
        .map_err(|_| "no running review")?;
    if report.kind != kind
        || !kind.parts().contains(&report.part)
        || report.round != round(effort, kind)
        || effort[field(prefix, "cycle_state")] != "running"
        || effort[field(part, "dispatch")] != dispatch
        || dispatch.is_empty()
        || effort[field(part, "part_reported")] == true
    {
        return Err("review report does not match a running dispatch".into());
    }
    if report.scope != scope || report.covered != scope {
        return Err("review report does not cover the recorded scope".into());
    }
    let spec = spec_path(
        ctx.dir,
        kind,
        report.part,
        report.round,
        text(&effort[field(part, "attempt")]),
    );
    if effort[field(part, "spec")] != hash(read_file(&spec)?) {
        return Err("review spec changed".into());
    }
    let start = &effort[field(part, "snapshot")];
    let now = fingerprint(ctx.dir)?;
    let loaded = if now == effort["graph_review_loaded"] && &now != start {
        crate::state::journal_entries(ctx.dir)
            .map_err(|error| error.to_string())?
            .0
            .iter()
            .any(|entry| {
                entry["command"] == "load --apply"
                    && entry["key"] == "@effort"
                    && entry["changes"]["graph_review_loaded"][1] == now
            })
    } else {
        false
    };
    if now["head"] != start["head"]
        || now["status"] != start["status"]
        || (&now != start && !loaded)
    {
        return Err("worktree or plan changed during review".into());
    }
    let elapsed = age(effort, part).unwrap_or(0) as u64 / 60;
    let tokens = crate::usage::reviewer_tokens(ctx.dir).map_err(|e| e.to_string())?;
    ctx.save(COMMAND, |km| {
        if km["run"]["effort"][field(part, "dispatch")] != dispatch {
            return Err("review dispatch changed before recording the report".into());
        }
        record_report(km, kind, &report, elapsed)?;
        if let Some(tokens) = tokens {
            km["run"]["effort"]["reviewer_tokens"] = tokens.into();
        }
        Ok(())
    })?;
    let updated = ctx.km()?;
    for key in &scope {
        let findings = report
            .findings
            .iter()
            .filter(|f| f.nodes.contains(key))
            .map(|f| {
                let id = f.round1_id.clone().unwrap_or_else(|| {
                    format!(
                        "{}-{}-{}-{}",
                        kind.name(),
                        effort[field(prefix, "cycle")].as_u64().unwrap_or(1),
                        report.part.name(),
                        f.id
                    )
                });
                let verdict = f.verdict.as_deref().unwrap_or(&f.severity);
                format!(
                    "- {} ({}): {}\n  Suggested fix: {}",
                    id, verdict, f.finding, f.fix
                )
            })
            .collect::<Vec<_>>();
        if !findings.is_empty()
            && let Some(issue) = km["nodes"][key]["id"].as_str()
        {
            let body = format!(
                "**{} plan review, round {}, {}**\n\n{}",
                kind.name(),
                report.round,
                report.part.name(),
                findings.join("\n")
            );
            if let Err(error) = ctx.comment(issue, &body) {
                eprintln!("warning: {key}: summary comment failed ({error})");
            }
        }
        if updated["run"]["effort"][field(prefix, "cycle_state")] != "running"
            && updated["nodes"][key].is_object()
        {
            ctx.refresh_card(key);
        }
    }
    Ok(())
}

fn settle(
    ctx: &Context,
    km: &Value,
    id: &str,
    class: Resolution,
    note: &str,
) -> Result<(), String> {
    if note.trim().is_empty() {
        return Err("settle needs a note".into());
    }
    let field_name = format!("plan_finding_{id}");
    let row = &km["run"]["effort"];
    let finding = &row[&field_name];
    if finding["state"] != "open" || !holds(finding) {
        return Err(format!("{id}: no open blocking finding"));
    }
    let kind = match finding["kind"].as_str() {
        Some("graph") => Kind::Graph,
        Some("readiness") => Kind::Readiness,
        _ => return Err("unknown finding kind".into()),
    };
    let round = round(row, kind);
    if row[field(kind.prefix(), "cycle_state")] != "reported" {
        return Err("wait for all reviewer reports".into());
    }
    let keys: BTreeSet<String> =
        serde_json::from_value(finding["nodes"].clone()).map_err(|e| e.to_string())?;
    if matches!(class, Resolution::Contest) && round == 2 {
        return Err("round 2 findings must be fixed or escalated".into());
    }
    if matches!(class, Resolution::Escalate)
        && !array(&ctx.plan["nodes"]).iter().any(|node| {
            node["kind"] == "decision"
                && km["nodes"][text(&node["key"])]["id"].is_string()
                && keys.iter().all(|key| {
                    array(&ctx.plan["edges"])
                        .iter()
                        .any(|edge| edge["from"] == *key && edge["to"] == node["key"])
                })
        })
    {
        return Err("add and load a decision node that blocks every named node".into());
    }
    let current_descriptions =
        if kind == Kind::Readiness && (round == 2 || matches!(class, Resolution::Escalate)) {
            descriptions(ctx, km, &keys)?
        } else {
            BTreeMap::new()
        };
    ctx.save(COMMAND, |km| {
        let row = &mut km["run"]["effort"];
        let item = &mut row[&field_name];
        item["resolution"] = class.name().into();
        item["note"] = note.into();
        item["state"] = if round == 2 && matches!(class, Resolution::Fix) {
            "capped"
        } else {
            class.name()
        }
        .into();
        let closed = round == 2 || matches!(class, Resolution::Escalate);
        item["closed"] = closed.into();
        let open: BTreeSet<_> = findings(row)
            .filter(|(_, f)| f["kind"] == kind.name() && holds(f))
            .flat_map(|(_, f)| array(&f["nodes"]))
            .map(|v| text(v).to_owned())
            .collect();
        let state = if round == 2 { "capped" } else { "escalated" };
        let card_state = if row[field(kind.prefix(), "degraded")] == true {
            format!("{state} (degraded)")
        } else {
            state.to_owned()
        };
        if open.is_empty() {
            finish(km, kind, state);
        }
        if closed {
            for key in keys.iter().filter(|key| !open.contains(*key)) {
                let node = ctx.node(key)?;
                let digest = current_digest(ctx.plan, km, node, kind);
                let description = current_descriptions
                    .get(key)
                    .map(hash)
                    .map_or(Value::Null, Value::String);
                mark(km, kind, key, digest.into(), description, &card_state);
            }
        }
        Ok(())
    })?;
    for key in keys {
        ctx.refresh_card(&key);
    }
    Ok(())
}

pub(super) fn run(
    dir: &Path,
    installation: &Installation,
    plan: &Value,
    action: Action,
) -> Result<u8, String> {
    let ctx = Context {
        dir,
        install: installation,
        plan,
    };
    let _lock = launch::lock_dir(dir)?;
    let km = ctx.km()?;
    crate::host::check_caller(&km)?;
    let labels = ctx.request(
        "query($id:String!){project(id:$id){labels(first:50){nodes{name parent{name}}}}}",
        json!({"id":km["project"]["id"]}),
    )?;
    let labels = labels["project"]["labels"]["nodes"]
        .as_array()
        .ok_or("missing project labels")?;
    if Level::PlanReview.read(labels) != "on" {
        return Err("plan review is off".into());
    }
    match action {
        Action::Start {
            kind,
            run,
            retry,
            fallback,
        } => start(
            &ctx,
            &km,
            kind,
            run,
            if retry {
                "retry"
            } else if fallback {
                "fallback"
            } else {
                "first"
            },
            Level::Autonomy.read(labels),
        ),
        Action::ResetStart { kind, part } => {
            reset_start(&ctx, kind, part)?;
            Ok(0)
        }
        Action::Result {
            kind,
            dispatch,
            report,
        } => {
            result(&ctx, &km, kind, &dispatch, &report)?;
            Ok(0)
        }
        Action::Settle { id, class, note } => {
            settle(&ctx, &km, &id, class, &note)?;
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Value, Value) {
        let plan = json!({
            "phases":[{"key":1,"target":"main"},{"key":2,"target":"release"}],
            "nodes":[
                {"key":"a","kind":"task","phase":1,"lane":"one","acceptance":"Café","owns":["src/z","src/a"]},
                {"key":"b","kind":"task","phase":1,"lane":"two"},
                {"key":"ship","kind":"ship-point","phase":1},
                {"key":"c","kind":"task","phase":2}
            ],
            "edges":[{"from":"b","to":"a"}]
        });
        let mut km = json!({"nodes":{"a":{},"b":{},"ship":{},"c":{}},"run":{"effort":{"plan_review_seen":"on","wave":"a,b,c"},"nodes":{}}});
        store_digests(&plan, &mut km);
        km["run"]["effort"]["graph_phases_seen"] = km["run"]["effort"]["graph_phases"].clone();
        km["run"]["effort"]["graph_edges_seen"] = km["run"]["effort"]["graph_edges"].clone();
        for key in nodes(&plan).keys() {
            km["run"]["nodes"][*key] = json!({
                "graph_seen":km["nodes"][*key]["digest"]["structure"],
                "readiness_seen":km["nodes"][*key]["digest"]["text"]
            });
        }
        (plan, km)
    }
    fn keys(items: &[&str]) -> BTreeSet<String> {
        items.iter().copied().map(str::to_owned).collect()
    }

    #[test]
    fn canonical_digests_and_graph_widening() {
        let (mut plan, mut km) = fixture();
        assert_eq!(
            canonical(&json!({"z":"Café","a":[2,1]})),
            "{\"a\": [2, 1], \"z\": \"Caf\\u00e9\"}"
        );
        let old = km["nodes"]["a"]["digest"].clone();
        plan["nodes"][0]["owns"] = json!(["src/a", "src/z"]);
        store_digests(&plan, &mut km);
        assert_eq!(km["nodes"]["a"]["digest"], old);
        plan["nodes"][0]["acceptance"] = "New text".into();
        store_digests(&plan, &mut km);
        assert!(pending_scope(&plan, &km, Kind::Graph).is_empty());
        assert_eq!(pending_scope(&plan, &km, Kind::Readiness), keys(&["a"]));
        plan["nodes"][0]["lane"] = "three".into();
        store_digests(&plan, &mut km);
        assert_eq!(pending_scope(&plan, &km, Kind::Graph), keys(&["a", "b"]));
        plan["phases"][0]["soak"] = "1h".into();
        assert_eq!(
            pending_scope(&plan, &km, Kind::Graph),
            keys(&["a", "b", "ship"])
        );
        plan["edges"]
            .as_array_mut()
            .unwrap()
            .push(json!({"from":"c","to":"b"}));
        assert_eq!(
            pending_scope(&plan, &km, Kind::Graph),
            keys(&["a", "b", "c", "ship"])
        );
        km["run"]["effort"]["graph_review_state"] = "reported".into();
        km["run"]["effort"]["plan_finding_graph-1-graph-A"] =
            json!({"kind":"graph","state":"contest","severity":"blocking","nodes":["a"]});
        assert_eq!(pending_scope(&plan, &km, Kind::Graph), keys(&["a"]));
    }

    #[test]
    fn gate_checks_graph_then_readiness_then_each_nodes_findings() {
        let (plan, mut km) = fixture();
        let gate = Gate {
            scopes: [keys(&["a", "b"]), keys(&["a", "b", "c"])],
            changed: Default::default(),
            agent: "codex".into(),
        };
        assert_eq!(
            gate.line(&km, &Value::Null, "a", "WG-1").unwrap().1,
            "graph-review @effort round 1: 2 nodes, agent codex"
        );
        assert!(
            gate.line(&km, &Value::Null, "c", "WG-3")
                .unwrap()
                .1
                .starts_with("readiness-review")
        );
        let gate = Gate {
            scopes: [BTreeSet::new(), BTreeSet::new()],
            changed: Default::default(),
            agent: "codex".into(),
        };
        let effort = &mut km["run"]["effort"];
        effort["plan_finding_two"] =
            json!({"kind":"readiness","severity":"blocking","nodes":["a","b"],"state":"open"});
        effort["plan_finding_note"] =
            json!({"kind":"readiness","severity":"note","nodes":["c"],"state":"open"});
        for key in ["a", "b"] {
            assert_eq!(
                gate.line(&km, &Value::Null, key, "WG-1").unwrap().1,
                format!("plan-finding {key} WG-1: two")
            );
        }
        assert!(gate.line(&km, &Value::Null, "c", "WG-3").is_none());
        km["run"]["effort"]["autonomy_seen"] = "supervised".into();
        assert!(approval_needed(&km, "c"));
        km["run"]["nodes"]["c"]["readiness_approved"] =
            approval_digest(&km["run"]["nodes"]["c"]).into();
        assert!(!approval_needed(&km, "c"));
        set_mode(&mut km, "off");
        assert!(!holds(&km["run"]["effort"]["plan_finding_two"]));
        assert!(pending_scope(&plan, &km, Kind::Graph).is_empty());
    }

    #[test]
    fn newly_changed_nodes_wait_outside_the_active_review_scope() {
        let (mut plan, mut km) = fixture();
        plan["nodes"][3]["lane"] = "different".into();
        store_digests(&plan, &mut km);
        let row = &mut km["run"]["effort"];
        row["graph_review_scope"] = json!(["a"]);
        row["graph_review_cycle_state"] = "running".into();
        row["graph_review_state"] = "running".into();
        row["graph_review_started_at"] = "2999-01-01T00:00:00Z".into();
        row["graph_review_dispatch"] = "graph-worker".into();
        let gate = |km: &Value| Gate {
            scopes: [pending_scope(&plan, km, Kind::Graph), keys(&["c"])],
            changed: [changed_scope(&plan, km, Kind::Graph), keys(&["c"])],
            agent: "claude".into(),
        };
        let line = gate(&km).line(&km, &Value::Null, "c", "WG-3").unwrap();
        assert_eq!(line.0, "wait");
        assert!(
            line.1
                .contains("graph review round 1, dispatch graph-worker")
        );
        let row = &mut km["run"]["effort"];
        row["graph_review_cycle_state"] = "reported".into();
        row["graph_review_state"] = "reported".into();
        row["plan_finding_fix"] =
            json!({"kind":"graph","severity":"blocking","state":"fix","nodes":["a"]});
        let gate = gate(&km);
        assert_eq!(gate.scopes[0], keys(&["a"]));
        let (level, line) = gate.line(&km, &Value::Null, "c", "WG-3").unwrap();
        assert_eq!(level, "wait");
        assert_eq!(
            line,
            "plan-reviewer @effort: graph review round 1 awaits completion"
        );
    }

    fn report(part: &str, round: u8, findings: Value) -> Report {
        serde_json::from_value(json!({"kind":"readiness","part":part,"round":round,"scope":["a","b"],"covered":["a","b"],"findings":findings})).unwrap()
    }
    fn finding(id: &str, round1_id: Value, verdict: Value) -> Value {
        json!({"id":id,"round1_id":round1_id,"verdict":verdict,"severity":"blocking","nodes":["a"],"type":"verification","finding":"Test misses acceptance","fix":"Test both cases"})
    }

    #[test]
    fn readiness_needs_both_reports_and_marks_the_start_digest() {
        let (_, mut km) = fixture();
        km["run"]["nodes"]["a"]["readiness_seen"] = "old".into();
        km["run"]["nodes"]["b"]["readiness_seen"] = "old".into();
        let row = &mut km["run"]["effort"];
        row["readiness_review_cycle_state"] = "running".into();
        row["readiness_review_digests"] = json!({"a":"at-start","b":"at-start"});
        row["readiness_review_descriptions"] = json!({"a":"da","b":"db"});
        record_report(
            &mut km,
            Kind::Readiness,
            &report("code", 1, json!([finding("V1", Value::Null, Value::Null)])),
            2,
        )
        .unwrap();
        assert_eq!(km["run"]["nodes"]["b"]["readiness_seen"], "old");
        record_report(&mut km, Kind::Readiness, &report("text", 1, json!([])), 3).unwrap();
        assert_eq!(
            km["run"]["effort"]["readiness_review_cycle_state"],
            "reported"
        );
        assert_eq!(km["run"]["effort"]["reviewer_minutes"], 5);
        assert_eq!(km["run"]["nodes"]["a"]["readiness_seen"], "old");
        assert_eq!(km["run"]["nodes"]["b"]["readiness_seen"], "at-start");
        assert_eq!(km["run"]["nodes"]["b"]["readiness_description"], "db");

        let row = &mut km["run"]["effort"];
        let id = "readiness-1-code-V1";
        row[format!("plan_finding_{id}")]["state"] = "fix".into();
        row[format!("plan_finding_{id}")]["resolution"] = "fix".into();
        row["readiness_review_part_reported"] = false.into();
        row["readiness_text_part_reported"] = false.into();
        assert!(record_report(&mut km, Kind::Readiness, &report("code", 2, json!([])), 0).is_err());
        record_report(
            &mut km,
            Kind::Readiness,
            &report("code", 2, json!([finding("V2", json!(id), json!("fixed"))])),
            0,
        )
        .unwrap();
        record_report(&mut km, Kind::Readiness, &report("text", 2, json!([])), 0).unwrap();
        assert_eq!(km["run"]["effort"]["readiness_review_state"], "resolved");
        assert_eq!(km["run"]["nodes"]["a"]["readiness_seen"], "at-start");
    }

    #[test]
    fn reviewer_timeout_progression() {
        let past = (chrono::Utc::now() - chrono::Duration::minutes(5)).to_rfc3339();
        let mut row = json!({"graph_review_started_at":past,"graph_review_dispatch":"first","graph_review_attempt":"first"});
        let config = json!({"plan_review_minutes":2});
        assert!(
            running_line(&row, Kind::Graph, &Value::Null)
                .1
                .starts_with("plan-reviewer")
        );
        assert!(
            running_line(&row, Kind::Graph, &config)
                .1
                .starts_with("plan-review-retry")
        );
        row["graph_review_attempt"] = "retry".into();
        assert!(
            running_line(&row, Kind::Graph, &config)
                .1
                .starts_with("plan-review-fallback")
        );
        row["autonomy_seen"] = "supervised".into();
        assert!(
            running_line(&row, Kind::Graph, &config)
                .1
                .ends_with("(2 workers)")
        );
        row["graph_review_attempt"] = "fallback".into();
        assert!(
            running_line(&row, Kind::Graph, &config)
                .1
                .ends_with("(3 workers)")
        );
    }

    #[test]
    fn description_hash_ignores_agent_notes_and_line_endings() {
        assert_eq!(
            clean_description("Text\r\n\r\n+++ Agent notes\r\n\r\nwork-graph node a\r\n+++\r\n"),
            "Text"
        );
        assert_eq!(
            clean_description("Text\n\n+++ User notes\n\nbody\n+++\n"),
            "Text\n\n+++ User notes\n\nbody\n+++"
        );
    }

    #[test]
    fn labels_are_scoped_to_their_own_group() {
        let labels = [json!({"name":"plan-review:on","parent":{"name":"plan-review"}})];
        assert_eq!(Level::PlanReview.read(&labels), "on");
        assert_eq!(Level::Review.read(&labels), "thorough");
    }
}
