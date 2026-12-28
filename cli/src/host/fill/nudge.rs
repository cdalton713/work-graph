use super::mailbox::{Kind, Mailbox, job_state};
use crate::host::{Host, Outcome};
use serde_json::Value;
use std::path::Path;

pub(super) const RETRY_SECONDS: i64 = 120;
pub(super) const WORKER_LINE: &str = "wg: new mail. Run wg mail read.";

pub(in crate::host) enum Target<'a> {
    Coordinator,
    /// The worktree and the run row of the worker.
    Worker(&'a Path, &'a Value),
}

pub(in crate::host) fn nudge(
    host: &(impl Host + ?Sized),
    effort: &Path,
    target: Target<'_>,
    binding: &Value,
    now: i64,
) -> Result<(), String> {
    let _lock = Mailbox::at(effort).lock()?;
    let mailbox = Mailbox::at(match target {
        Target::Coordinator => effort,
        Target::Worker(path, _) => path,
    });
    if mailbox
        .nudged_at()?
        .is_some_and(|at| now.saturating_sub(at) < RETRY_SECONDS)
    {
        return Ok(());
    }
    let (messages, handled) = match target {
        Target::Coordinator => {
            // Delivery may have copied a completion after the caller last read the run rows.
            let km = crate::state::load_keymap(effort).map_err(|e| e.to_string())?;
            mailbox.coordinator_inbox(&km, host.name())?
        }
        Target::Worker(..) => (mailbox.inbox()?, Default::default()),
    };
    for message in messages {
        let unread = match target {
            Target::Worker(_, row) => {
                row["dispatch"] == message.dispatch
                    && message.kind.gets_read_receipt()
                    && (!matches!(message.kind, Kind::Job | Kind::FollowUp)
                        || job_state(row, &message.id).is_open())
                    && !mailbox.was_read(&message)?
            }
            Target::Coordinator => match message.kind {
                Kind::Question | Kind::Escalation | Kind::PageReply => {
                    !mailbox.was_read(&message)?
                }
                Kind::WorkerDone => !handled.contains_key(&message.id),
                _ => false,
            },
        };
        if unread && host.ready_for_input(binding) {
            let line = if matches!(target, Target::Worker(..)) {
                WORKER_LINE.into()
            } else {
                format!(
                    "wg: new mail. Run wg next {}.",
                    crate::jobs::launch::quote(&effort.to_string_lossy())
                )
            };
            match host.prompt(binding, &line) {
                Outcome::Done(()) | Outcome::Unconfirmed(_, _) => mailbox.record_nudge(now)?,
                Outcome::Refused(_) => (),
                Outcome::Unavailable(error) => return Err(error.to_string()),
            }
            break;
        }
        if unread {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::mailbox::{Effect, EffectState, Message};
    use serde_json::json;
    use std::cell::RefCell;

    #[derive(Default)]
    struct ReadyHost(RefCell<Vec<String>>);

    impl Host for ReadyHost {
        fn name(&self) -> &'static str {
            "ready"
        }

        fn ready_for_input(&self, _binding: &Value) -> bool {
            true
        }

        fn prompt(&self, _binding: &Value, line: &str) -> Outcome<()> {
            self.0.borrow_mut().push(line.into());
            Outcome::Done(())
        }
    }

    #[test]
    fn a_wave_of_finishes_nudges_once_then_repeats_if_unhandled() {
        let effort = tempfile::tempdir().unwrap();
        let mailbox = Mailbox::at(effort.path());
        let host = ReadyHost::default();
        save_coordinator_rows(effort.path(), Value::Null);
        for i in 0..10 {
            let id = format!("{i:012x}");
            mailbox
                .receive(&Message::new(
                    id,
                    Kind::WorkerDone,
                    "wg-0123456789ab",
                    false,
                    json!({"text":"private result","job":"aaaaaaaaaaaa"}),
                ))
                .unwrap();
            nudge(&host, effort.path(), Target::Coordinator, &Value::Null, 10).unwrap();
        }
        assert_eq!(host.0.borrow().len(), 1);
        nudge(&host, effort.path(), Target::Coordinator, &Value::Null, 129).unwrap();
        assert_eq!(host.0.borrow().len(), 1);
        nudge(&host, effort.path(), Target::Coordinator, &Value::Null, 130).unwrap();
        assert_eq!(host.0.borrow().len(), 2);
        assert!(
            host.0
                .borrow()
                .iter()
                .all(|prompt| prompt.starts_with("wg: new mail. Run wg next ")
                    && !prompt.contains("private result"))
        );
        for i in 0..10 {
            mailbox
                .mark(&format!("{i:012x}"), Effect::Done, EffectState::Done)
                .unwrap();
        }
        nudge(&host, effort.path(), Target::Coordinator, &Value::Null, 250).unwrap();
        assert_eq!(host.0.borrow().len(), 2);
    }

    fn save_coordinator_rows(effort: &Path, settled: Value) {
        let rows = json!({"run":{"hosted":{"ready":{"nodes":{"task":{
            "dispatch":"wg-0123456789ab", "mail_job":"aaaaaaaaaaaa", "mail_settled":settled,
        }}}}}});
        std::fs::create_dir_all(effort.join(".wg")).unwrap();
        std::fs::write(effort.join(".wg/keymap.json"), rows.to_string()).unwrap();
    }

    #[test]
    fn stale_completions_do_not_nudge_over_two_retry_delays() {
        for (job, settled) in [
            ("bbbbbbbbbbbb", Value::Null),
            ("aaaaaaaaaaaa", json!("aaaaaaaaaaaa")),
        ] {
            let effort = tempfile::tempdir().unwrap();
            let mailbox = Mailbox::at(effort.path());
            let host = ReadyHost::default();
            save_coordinator_rows(effort.path(), settled);
            let id = "cccccccccccc";
            mailbox
                .receive(&Message::new(
                    id.into(),
                    Kind::WorkerDone,
                    "wg-0123456789ab",
                    false,
                    json!({"job":job}),
                ))
                .unwrap();
            for now in [0, RETRY_SECONDS, 2 * RETRY_SECONDS] {
                nudge(&host, effort.path(), Target::Coordinator, &Value::Null, now).unwrap();
            }
            assert!(host.0.borrow().is_empty());
            assert_eq!(mailbox.handled().unwrap()[id].state, EffectState::Stale);
        }
    }

    #[test]
    fn nudge_finalizes_an_acting_completion_when_its_job_is_settled() {
        let effort = tempfile::tempdir().unwrap();
        let mailbox = Mailbox::at(effort.path());
        let host = ReadyHost::default();
        save_coordinator_rows(effort.path(), json!("aaaaaaaaaaaa"));
        let id = "cccccccccccc";
        mailbox
            .receive(&Message::new(
                id.into(),
                Kind::WorkerDone,
                "wg-0123456789ab",
                false,
                json!({"job":"aaaaaaaaaaaa"}),
            ))
            .unwrap();
        mailbox.mark(id, Effect::Done, EffectState::Acting).unwrap();
        nudge(
            &host,
            effort.path(),
            Target::Coordinator,
            &Value::Null,
            RETRY_SECONDS,
        )
        .unwrap();
        assert!(host.0.borrow().is_empty());
        assert_eq!(mailbox.handled().unwrap()[id].state, EffectState::Done);
    }

    #[test]
    fn a_lost_first_prompt_retries_until_the_job_is_read() {
        let effort = tempfile::tempdir().unwrap();
        let worker = effort.path().join("worker");
        let mailbox = Mailbox::at(&worker);
        let host = ReadyHost::default();
        let dispatch = "wg-0123456789ab";
        let row = json!({"state":"running","dispatch":dispatch,"mail_job":dispatch});
        let job = Message::new(
            dispatch.into(),
            Kind::Job,
            dispatch,
            true,
            json!("private spec"),
        );
        mailbox.receive(&job).unwrap();
        mailbox.record_nudge(10).unwrap();
        nudge(
            &host,
            effort.path(),
            Target::Worker(&worker, &row),
            &Value::Null,
            129,
        )
        .unwrap();
        assert!(host.0.borrow().is_empty());
        nudge(
            &host,
            effort.path(),
            Target::Worker(&worker, &row),
            &Value::Null,
            130,
        )
        .unwrap();
        assert_eq!(*host.0.borrow(), ["wg: new mail. Run wg mail read."]);
        mailbox.receipt(&job).unwrap();
        nudge(
            &host,
            effort.path(),
            Target::Worker(&worker, &row),
            &Value::Null,
            250,
        )
        .unwrap();
        assert_eq!(host.0.borrow().len(), 1);

        // Mail of a job that is settled or replaced never wakes the worker.
        let follow_up = Message::new(
            "bbbbbbbbbbbb".into(),
            Kind::FollowUp,
            dispatch,
            true,
            Value::Null,
        );
        mailbox.receive(&follow_up).unwrap();
        let nudge_at = |row: &Value, now| {
            let target = Target::Worker(&worker, row);
            nudge(&host, effort.path(), target, &Value::Null, now).unwrap();
            host.0.borrow().len()
        };
        let mut row = json!({"state":"running","dispatch":dispatch,"mail_job":"cccccccccccc"});
        assert_eq!(nudge_at(&row, 1000), 1);
        row["mail_job"] = json!(follow_up.id);
        row["mail_settled"] = json!(follow_up.id);
        assert_eq!(nudge_at(&row, 2000), 1);
        row["mail_settled"] = Value::Null;
        assert_eq!(nudge_at(&row, 3000), 2);
    }
}
