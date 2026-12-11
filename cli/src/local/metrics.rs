use super::{journal, list, text};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(crate) const NOTE_FIELDS: [&str; 9] = [
    "nodes",
    "asks",
    "pr_rounds",
    "pr_blocking",
    "plan_blocking",
    "plan_notes",
    "reviewer_jobs",
    "reviewer_minutes",
    "reviewer_tokens",
];

#[derive(Default)]
pub(crate) struct Metrics<'a> {
    nodes: usize,
    asks: u64,
    pr_rounds: u64,
    pr_blocking: u64,
    plan_blocking: u64,
    plan_notes: u64,
    reviewer_jobs: u64,
    reviewer_minutes: u64,
    reviewer_tokens: u64,
    reviewer_retries: u64,
    reviewer_fallbacks: u64,
    findings: BTreeMap<[&'a str; 4], u64>,
}

fn count(value: &Value) -> u64 {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .unwrap_or_default()
}

fn dispatch(value: &Value) -> bool {
    value.as_str().is_some_and(|id| !id.is_empty())
}

impl<'a> Metrics<'a> {
    pub(crate) fn read(
        dir: &Path,
        plan: &Value,
        run: &'a Value,
        human: &str,
    ) -> Result<Self, String> {
        let entries = journal::entries(dir).map_err(|(_, message)| message)?;
        let effort = &run["effort"];
        let mut metrics = Self {
            reviewer_jobs: count(&effort["reviewer_jobs"]),
            reviewer_minutes: count(&effort["reviewer_minutes"]),
            reviewer_tokens: count(&effort["reviewer_tokens"]),
            reviewer_retries: count(&effort["reviewer_retries"]),
            reviewer_fallbacks: count(&effort["reviewer_fallbacks"]),
            ..Self::default()
        };
        let workers: BTreeSet<_> = list(&plan["nodes"])
            .iter()
            .filter(|n| matches!(text(n, "kind"), "task" | "spike"))
            .map(|n| text(n, "key"))
            .collect();
        let waiting = format!("Needs {human}");
        let mut dispatched = BTreeSet::new();
        let mut live = BTreeMap::new();
        let mut blocking = BTreeMap::<&str, u64>::new();
        for entry in &entries {
            if entry["kind"] == "baseline" {
                for &key in &workers {
                    let row = &entry["run"]["nodes"][key];
                    let has_dispatch = dispatch(&row["dispatch"]);
                    if has_dispatch {
                        dispatched.insert(key);
                    }
                    live.insert(key, (has_dispatch, row["state"] == "running"));
                }
                for (key, row) in entry["run"]["nodes"].as_object().into_iter().flatten() {
                    if let Some(value) = row.get("review_blocking") {
                        blocking.entry(key).or_insert_with(|| count(value));
                    }
                }
                continue;
            }
            let key = text(entry, "key");
            let changes = &entry["changes"];
            match entry["kind"].as_str() {
                None | Some("run") => {
                    let new_round = changes
                        .get("review_round")
                        .is_some_and(|round| !round[1].is_null() && round[0] != round[1]);
                    if new_round {
                        metrics.pr_rounds += 1;
                    }
                    let change = changes.get("review_blocking");
                    let removed = change.is_some_and(|pair| pair[1].is_null());
                    if new_round || removed || entry["command"] == "run reset" {
                        // A baseline can contain the result of the first write in the file.
                        // When that write changes the count, its old value is the prior result.
                        let prior = blocking.get_mut(key).map(std::mem::take);
                        let completed = change.map(|pair| count(&pair[0])).or(prior);
                        metrics.pr_blocking =
                            metrics.pr_blocking.saturating_add(completed.unwrap_or(0));
                    }
                    if let Some(pair) = change {
                        blocking.insert(key, count(&pair[1]));
                    }
                    if workers.contains(key) {
                        let (has_dispatch, running) = live.entry(key).or_default();
                        if let Some(pair) = changes.get("dispatch") {
                            *has_dispatch = dispatch(&pair[1]);
                            if *has_dispatch || dispatch(&pair[0]) {
                                dispatched.insert(key);
                            }
                        }
                        if let Some(pair) = changes.get("state") {
                            *running = pair[1] == "running";
                        }
                    }
                }
                Some("status") if live.get(key) == Some(&(true, true)) => {
                    let status = &changes["status"];
                    if status[1] == waiting
                        && status[0] != status[1]
                        && matches!(entry["command"].as_str(), None | Some("move"))
                    {
                        metrics.asks += 1;
                    }
                }
                _ => {}
            }
        }
        for key in workers {
            if dispatch(&run["nodes"][key]["dispatch"]) {
                dispatched.insert(key);
            }
        }
        metrics.nodes = dispatched.len();
        for node in list(&plan["nodes"]) {
            let key = text(node, "key");
            blocking
                .entry(key)
                .or_insert_with(|| count(&run["nodes"][key]["review_blocking"]));
        }
        metrics.pr_blocking = blocking
            .into_values()
            .fold(metrics.pr_blocking, u64::saturating_add);
        for (field, finding) in effort.as_object().into_iter().flatten() {
            if !field.starts_with("plan_finding_") || !finding.is_object() {
                continue;
            }
            let fields = ["kind", "severity", "type", "state"].map(|field| {
                finding[field]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("-")
            });
            match fields[1] {
                "blocking" => metrics.plan_blocking += 1,
                "note" => metrics.plan_notes += 1,
                _ => continue,
            }
            *metrics.findings.entry(fields).or_default() += 1;
        }
        Ok(metrics)
    }

    fn counters(&self) -> String {
        let values = [
            self.nodes as u64,
            self.asks,
            self.pr_rounds,
            self.pr_blocking,
            self.plan_blocking,
            self.plan_notes,
            self.reviewer_jobs,
            self.reviewer_minutes,
            self.reviewer_tokens,
        ];
        NOTE_FIELDS
            .into_iter()
            .zip(values)
            .map(|(field, value)| format!("{field}={value}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub(crate) fn note(&self) -> String {
        format!("metrics @effort -: {}", self.counters())
    }

    pub(crate) fn print(mut self, dir: &Path, plan: &Value) -> Result<(), String> {
        if let Some(tokens) = crate::usage::reviewer_tokens(dir).map_err(|e| e.to_string())? {
            self.reviewer_tokens = tokens;
        }
        println!("{}", text(&plan["effort"], "name"));
        println!("{}", self.counters());
        println!(
            "reviewer_retries={} reviewer_fallbacks={}",
            self.reviewer_retries, self.reviewer_fallbacks
        );
        for ([kind, severity, finding_type, state], n) in self.findings {
            println!("{kind} {severity} {finding_type} {state}: {n}");
        }
        Ok(())
    }
}
