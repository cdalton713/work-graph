//! Age and agent liveness of the `wait worker|reviewer|review` lines.
use super::{machine::*, precheck::duration};
use serde_json::Value;
use std::time::{Duration, Instant};

/// The time limit of each wait kind, in seconds. An older wait becomes a `do stalled` line.
const LIMITS: [(&str, i64); 3] = [
    ("worker", 4 * 3600),
    ("reviewer", 2 * 3600),
    ("review", 2 * 3600),
];

/// The Orca view of one dispatch: `None` when Orca does not know it.
type Probe<'a> = dyn FnMut(&str) -> Result<Option<Value>> + 'a;

/// Read one dispatch from Orca.
pub(crate) fn orca_probe(dispatch: &str) -> Result<Option<Value>> {
    match orca(&["orchestration", "worker-show", "--dispatch", dispatch]) {
        Ok(worker) => Ok(Some(worker)),
        Err(e) if e.to_string().contains("dispatch_not_found") => Ok(None),
        Err(e) => Err(e),
    }
}

/// The position and time of the last journal entry of `key` that set `field` to `value` (any
/// value when `None`). The position keeps the order of entries in the same second.
fn set_at(journal: &[Value], key: &str, field: &str, value: Option<&str>) -> Option<(usize, i64)> {
    journal
        .iter()
        .enumerate()
        .filter(|(_, e)| e["key"] == key)
        .filter(|(_, e)| {
            let new = &e["changes"][field][1];
            !new.is_null() && value.is_none_or(|v| new == v)
        })
        .filter_map(|(i, e)| Some((i, epoch(&e["time"])?)))
        .next_back()
}

enum Agent {
    /// The agent finished, exited, or Orca does not know it.
    Ended(String),
    Live(String),
    /// No agent is recorded, or Orca could not be read.
    Unknown(String),
}

/// All Orca reads of one scan together get this long; later waits show an unknown state.
const PROBE_BUDGET: Duration = Duration::from_secs(20);

fn agent(dispatch: Option<&str>, probe: &mut Probe, deadline: Instant) -> Agent {
    let Some(id) = dispatch else {
        return Agent::Unknown("no agent recorded".into());
    };
    if Instant::now() >= deadline {
        return Agent::Unknown("agent state unknown (no time left to read Orca)".into());
    }
    match probe(id) {
        Ok(None) => Agent::Ended(format!("dispatch {id} is missing in Orca")),
        Ok(Some(w)) => {
            let ended = w["stage"] == "settled"
                || matches!(
                    text(&w["state"]),
                    "succeeded" | "failed" | "cancelled" | "canceled" | "stopped" | "abandoned"
                );
            if ended {
                Agent::Ended(format!("dispatch {id} {}", text(&w["state"])))
            } else if w["liveness"] == "exited" {
                Agent::Ended(format!("dispatch {id} is exited"))
            } else if w["liveness"] != "live" {
                // Orca could not prove the agent alive or gone: the job can still run.
                Agent::Unknown(format!(
                    "agent liveness {}",
                    w["liveness"].as_str().unwrap_or("unknown")
                ))
            } else {
                Agent::Live(format!(
                    "agent live{}",
                    w["activity"]
                        .as_str()
                        .map(|a| format!(", {a}"))
                        .unwrap_or_default()
                ))
            }
        }
        Err(e) => Agent::Unknown(format!(
            "agent state unknown ({})",
            e.to_string().chars().take(80).collect::<String>()
        )),
    }
}

/// Add the age and the agent state to each agent wait, and turn a wait on an agent that ended
/// or that passed its time limit into a `do` line. `journal` is read only for a reviewer or
/// review wait.
pub(crate) fn check(
    lines: &mut [(String, String)],
    km: &Value,
    journal: impl FnOnce() -> Vec<Value>,
    now: i64,
    probe: &mut Probe,
) {
    let deadline = Instant::now() + PROBE_BUDGET;
    let mut journal = Some(journal);
    let mut entries = Vec::new();
    for (level, line) in lines.iter_mut() {
        if level != "wait" {
            continue;
        }
        let mut words = line.split_whitespace();
        let (Some(kind), Some(key)) = (words.next(), words.next()) else {
            continue;
        };
        let Some(&(kind, limit)) = LIMITS.iter().find(|(k, _)| *k == kind) else {
            continue;
        };
        let row = &km["run"]["nodes"][key];
        if kind != "worker"
            && let Some(read) = journal.take()
        {
            entries = read();
        }
        let (dispatch, since) =
            match kind {
                "worker" => (row["dispatch"].as_str(), epoch(&row["started_at"])),
                "reviewer" => {
                    let id = row["review_dispatch"].as_str();
                    (
                        id,
                        set_at(&entries, key, "review_dispatch", id).map(|(_, t)| t),
                    )
                }
                _ => {
                    // A new request records `merge_review` or counts `thorough_count` again; a
                    // dispatch counts only when it was recorded for the current request.
                    let request = set_at(&entries, key, "merge_review", Some("requested"))
                        .max(set_at(&entries, key, "thorough_count", None));
                    let id = row["merge_review_dispatch"].as_str();
                    let current = set_at(&entries, key, "merge_review_dispatch", id)
                        .is_some_and(|(at, _)| request.is_none_or(|(since, _)| at >= since));
                    (id.filter(|_| current), request.map(|(_, t)| t))
                }
            };
        let age = since.map(|t| (now - t).max(0));
        let shown = age.map_or("age unknown".into(), |a| format!("age {}", duration(a)));
        let head = line.split_once(':').map_or(line.as_str(), |(head, _)| head);
        let rest = head.split_once(' ').map_or("", |(_, rest)| rest).to_owned();
        match (agent(dispatch, probe, deadline), age.filter(|a| *a > limit)) {
            (Agent::Ended(ended), _) => {
                *level = "do".into();
                *line = format!(
                    "collect {rest}: the {kind} wait ended ({ended}, {shown}): read its result and act on it, or dispatch it again"
                );
            }
            (Agent::Live(state) | Agent::Unknown(state), Some(old)) => {
                *level = "do".into();
                *line = format!(
                    "stalled {rest}: the {kind} wait is {} old, over its limit of {} ({state}): read the agent, then collect its result, or stop it and dispatch it again",
                    duration(old),
                    duration(limit)
                );
            }
            (Agent::Live(state), None) => line.push_str(&format!(" ({shown}, {state})")),
            // With no age and no agent state, the line has nothing to add.
            (Agent::Unknown(state), None) if age.is_some() => {
                line.push_str(&format!(" ({shown}, {state})"))
            }
            (Agent::Unknown(_), None) => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(l, t)| (l.to_string(), t.to_string()))
            .collect()
    }

    #[test]
    fn a_wait_shows_its_age_and_the_agent_state() {
        let km =
            json!({"run":{"nodes":{"a":{"dispatch":"ctx_a","started_at":"2026-12-10T10:00:00Z"}}}});
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-10T10:30:00Z")
            .unwrap()
            .timestamp();
        let mut found = lines(&[("wait", "worker a EX-1: job=work dispatch=ctx_a")]);
        check(&mut found, &km, Vec::new, now, &mut |id| {
            assert_eq!(id, "ctx_a");
            Ok(Some(
                json!({"state":"ready","liveness":"live","activity":"working"}),
            ))
        });
        assert_eq!(
            found[0].1,
            "worker a EX-1: job=work dispatch=ctx_a (age 30m, agent live, working)"
        );
        assert_eq!(found[0].0, "wait");
    }

    #[test]
    fn a_wait_on_an_ended_or_missing_agent_is_a_do_line() {
        let km = json!({"run":{"nodes":{"a":{"review_dispatch":"ctx_r"}}}});
        let journal = [
            json!({"key":"a","time":"2026-12-10T10:00:00Z","changes":{"review_dispatch":[null,"ctx_r"]}}),
        ];
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-10T10:20:00Z")
            .unwrap()
            .timestamp();
        for (worker, expect) in [
            (
                Some(json!({"state":"succeeded","stage":"settled","liveness":"exited"})),
                "dispatch ctx_r succeeded",
            ),
            (None, "dispatch ctx_r is missing in Orca"),
            (
                Some(json!({"state":"ready","liveness":"exited"})),
                "dispatch ctx_r is exited",
            ),
        ] {
            let mut found = lines(&[("wait", "reviewer a EX-1: #7 round 1")]);
            check(&mut found, &km, || journal.to_vec(), now, &mut |_| {
                Ok(worker.clone())
            });
            assert_eq!(found[0].0, "do");
            assert_eq!(
                found[0].1,
                format!(
                    "collect a EX-1: the reviewer wait ended ({expect}, age 20m): read its result and act on it, or dispatch it again"
                )
            );
        }
    }

    #[test]
    fn an_unverifiable_agent_keeps_its_wait() {
        let km =
            json!({"run":{"nodes":{"a":{"dispatch":"ctx_a","started_at":"2026-12-10T10:00:00Z"}}}});
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-10T10:10:00Z")
            .unwrap()
            .timestamp();
        let mut found = lines(&[("wait", "worker a EX-1: job=work")]);
        check(&mut found, &km, Vec::new, now, &mut |_| {
            Ok(Some(json!({"state":"ready","liveness":"unverifiable"})))
        });
        assert_eq!(
            found[0],
            (
                "wait".into(),
                "worker a EX-1: job=work (age 10m, agent liveness unverifiable)".into()
            )
        );
    }

    #[test]
    fn a_new_review_request_does_not_take_the_old_reviewer() {
        let km = json!({"run":{"nodes":{"a":{"merge_review":"requested","merge_review_dispatch":"ctx_old"}}}});
        let journal = [
            json!({"key":"a","time":"2026-12-10T08:00:00Z","changes":{"merge_review_dispatch":[null,"ctx_old"]}}),
            json!({"key":"a","time":"2026-12-10T09:00:00Z","changes":{"thorough_count":["1","2"]}}),
        ];
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-10T09:30:00Z")
            .unwrap()
            .timestamp();
        let mut found = lines(&[(
            "wait",
            "review a EX-1: #7: the thorough review is requested",
        )]);
        check(&mut found, &km, || journal.to_vec(), now, &mut |_| {
            panic!("the old dispatch is not read")
        });
        assert_eq!(
            found[0].1,
            "review a EX-1: #7: the thorough review is requested (age 30m, no agent recorded)"
        );
    }

    #[test]
    fn a_dispatch_before_the_request_in_the_same_second_is_old() {
        let km = json!({"run":{"nodes":{"a":{"merge_review":"requested","merge_review_dispatch":"ctx_old"}}}});
        let at = "2026-12-10T09:00:00Z";
        let journal = [
            json!({"key":"a","time":at,"changes":{"merge_review_dispatch":[null,"ctx_old"]}}),
            json!({"key":"a","time":at,"changes":{"merge_review":["clean","requested"]}}),
        ];
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-10T09:10:00Z")
            .unwrap()
            .timestamp();
        let mut found = lines(&[(
            "wait",
            "review a EX-1: #7: the thorough review is requested",
        )]);
        check(&mut found, &km, || journal.to_vec(), now, &mut |_| {
            panic!("the old dispatch is not read")
        });
        assert_eq!(found[0].0, "wait");
    }

    #[test]
    fn an_expired_wait_is_a_do_line() {
        let km = json!({"run":{"nodes":{"a":{"merge_review":"requested"}}}});
        let journal = [
            json!({"key":"a","time":"2026-12-10T07:00:00Z","changes":{"merge_review":[null,"requested"]}}),
        ];
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-10T10:00:00Z")
            .unwrap()
            .timestamp();
        let mut found = lines(&[
            (
                "wait",
                "review a EX-1: #7: the thorough review is requested",
            ),
            ("wait", "human b EX-2: merge PR #8"),
        ]);
        check(&mut found, &km, || journal.to_vec(), now, &mut |_| {
            panic!("no agent")
        });
        assert_eq!(found[0].0, "do");
        assert!(
            found[0]
                .1
                .starts_with("stalled a EX-1: the review wait is 3h00m old, over its limit of 2h00m (no agent recorded)"),
            "{}",
            found[0].1
        );
        assert_eq!(
            found[1],
            ("wait".into(), "human b EX-2: merge PR #8".into())
        );
    }
}
