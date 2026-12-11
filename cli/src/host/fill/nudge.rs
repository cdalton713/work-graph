use super::mailbox::{Kind, Mailbox};
use crate::host::{Host, Outcome};
use serde_json::Value;
use std::path::Path;

pub(super) const RETRY_SECONDS: i64 = 120;

pub(super) fn nudge(
    host: &(impl Host + ?Sized),
    effort: &Path,
    worker: Option<(&Path, &str)>,
    binding: &Value,
    now: i64,
) -> Result<(), String> {
    let _lock = Mailbox::at(effort).lock()?;
    let mailbox = Mailbox::at(worker.map_or(effort, |(path, _)| path));
    if mailbox
        .nudged_at()?
        .is_some_and(|at| now.saturating_sub(at) < RETRY_SECONDS)
    {
        return Ok(());
    }
    let handled = mailbox.handled()?;
    for message in mailbox.inbox()? {
        let unread = if let Some((_, dispatch)) = worker {
            message.dispatch == dispatch
                && message.kind.gets_read_receipt()
                && !mailbox.was_read(&message)?
        } else {
            match message.kind {
                Kind::Question | Kind::Escalation => !mailbox.was_read(&message)?,
                Kind::WorkerDone => !handled.contains_key(&message.id),
                _ => false,
            }
        };
        if unread && host.ready_for_input(binding) {
            let line = if worker.is_some() {
                "wg: new mail. Run wg mail read.".into()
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
        for i in 0..10 {
            let id = format!("{i:012x}");
            mailbox
                .receive(&Message::new(
                    id,
                    Kind::WorkerDone,
                    "wg-0123456789ab",
                    false,
                    json!("private result"),
                ))
                .unwrap();
            nudge(&host, effort.path(), None, &Value::Null, 10).unwrap();
        }
        assert_eq!(host.0.borrow().len(), 1);
        nudge(&host, effort.path(), None, &Value::Null, 129).unwrap();
        assert_eq!(host.0.borrow().len(), 1);
        nudge(&host, effort.path(), None, &Value::Null, 130).unwrap();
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
        nudge(&host, effort.path(), None, &Value::Null, 250).unwrap();
        assert_eq!(host.0.borrow().len(), 2);
    }

    #[test]
    fn a_lost_first_prompt_retries_until_the_job_is_read() {
        let effort = tempfile::tempdir().unwrap();
        let worker = effort.path().join("worker");
        let mailbox = Mailbox::at(&worker);
        let host = ReadyHost::default();
        let dispatch = "wg-0123456789ab";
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
            Some((&worker, dispatch)),
            &Value::Null,
            129,
        )
        .unwrap();
        assert!(host.0.borrow().is_empty());
        nudge(
            &host,
            effort.path(),
            Some((&worker, dispatch)),
            &Value::Null,
            130,
        )
        .unwrap();
        assert_eq!(*host.0.borrow(), ["wg: new mail. Run wg mail read."]);
        mailbox.receipt(&job).unwrap();
        nudge(
            &host,
            effort.path(),
            Some((&worker, dispatch)),
            &Value::Null,
            250,
        )
        .unwrap();
        assert_eq!(host.0.borrow().len(), 1);
    }
}
