//! `wg hold`: set, show, and clear the hold of an effort. The page has the same action (server/linear.ts `setHold`).
use super::{
    load::{assign_label, create_label, project_labels},
    *,
};
use crate::automation::hold::{
    EVERY_DEFAULT, HOLD_LABEL, Hold, PAUSED_LABEL, QUERY, ended, held, hold_body, is_date,
    parse_hold,
};
use crate::automation::machine::save_fields;
use clap::Args;
use std::path::PathBuf;

#[derive(Args)]
pub(super) struct Options {
    pub dir: PathBuf,
    /// Put the effort on hold: what it waits for
    #[arg(long, value_name = "TEXT", value_parser = filled)]
    waiting_for: Option<String>,
    /// The date (YYYY-MM-DD) on which the hold ends
    #[arg(long, value_name = "DATE", requires = "waiting_for", value_parser = date)]
    until: Option<String>,
    /// The question that `wg tick` asks an agent to see if the wait is over
    #[arg(long, value_name = "QUESTION", requires = "waiting_for", value_parser = filled)]
    check: Option<String>,
    /// Hours between two checks, 1 to 336 (default 24)
    #[arg(long, value_name = "N", requires = "check", value_parser = clap::value_parser!(i64).range(1..=336))]
    every_hours: Option<i64>,
    /// End the hold and resume the effort
    #[arg(long, conflicts_with_all = ["waiting_for", "until", "check", "every_hours"])]
    clear: bool,
}

fn filled(value: &str) -> Result<String, String> {
    match value.trim() {
        "" => Err("the text is empty".into()),
        text => Ok(text.into()),
    }
}

fn date(value: &str) -> Result<String, String> {
    if is_date(value) {
        Ok(value.into())
    } else {
        Err("use a date like 2026-12-04".into())
    }
}

fn describe(hold: &Hold, human: &str) -> String {
    if let Some(reason) = ended(hold, chrono::Utc::now()) {
        return format!(
            "hold ended: {reason}; the effort waited for {} and stays paused until {human} resumes it",
            hold.waiting_for
        );
    }
    let mut text = format!("on hold: waits for {}", hold.waiting_for);
    if let Some(until) = &hold.until {
        text.push_str(&format!(" · until {until}"));
    }
    if let Some(check) = &hold.check {
        text.push_str(&format!(" · check every {} h: {check}", hold.every_hours));
    }
    if let Some(last) = &hold.last_check {
        let result = if last.met { "met" } else { "not met" };
        text.push_str(&format!(" · last check {result}: {}", last.evidence));
    }
    text
}

pub(super) fn run(
    installation: &Installation,
    plan: &Value,
    options: &Options,
) -> Result<(), String> {
    let km = crate::state::load_keymap(&options.dir).map_err(|e| e.to_string())?;
    let id = km["project"]["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("keymap.json has no project; run wg load --apply first, then wg hold")?;
    let human = installation.config.settings()["human"]
        .as_str()
        .ok_or("missing human name")?;
    let mut project = Project {
        linear: client(installation, plan)?,
        plan,
        id,
        scoped: team_labels(installation, plan)?,
    };
    let paused =
        format!("work-graph: the coordinator holds each action until {human} resumes the effort.");
    if let Some(waiting_for) = &options.waiting_for {
        let body = hold_body(
            waiting_for,
            options.until.as_deref(),
            options.check.as_deref(),
            options.every_hours.unwrap_or(EVERY_DEFAULT),
        );
        // The pause goes first: a failure after it leaves the effort paused, and the same command can run again.
        project.add(PAUSED_LABEL, &paused)?;
        let made = project.linear.request(
            "mutation($i:ProjectUpdateCreateInput!){projectUpdateCreate(input:$i){success}}",
            json!({"i":{"projectId":id,"body":body,"health":"atRisk"}}),
        )?;
        if made["projectUpdateCreate"]["success"] != true {
            return Err("Linear did not save the hold update".into());
        }
        let on_hold =
            format!("work-graph: the effort waits on an outside party; {human} ends the hold.");
        project.add(HOLD_LABEL, &on_hold)?;
        project.confirm(true)?;
        println!(
            "{}",
            describe(&parse_hold(&body, "").ok_or("invalid hold")?, human)
        );
        return Ok(());
    }
    let answer = project.linear.request(QUERY, json!({"id":id}))?;
    let Some(hold) = held(&answer["project"]).map_err(|e| e.to_string())? else {
        println!("not on hold");
        return Ok(());
    };
    if options.clear {
        // `on-hold` goes last: after a failure, the next --clear still finds the hold.
        project.remove(PAUSED_LABEL)?;
        // An effort from before the label kept the pause in its row, and `wg next` would put it on the project again.
        if !km["run"]["effort"]["paused"].is_null() {
            save_fields(&options.dir, &[("paused", Value::Null)]).map_err(|e| e.to_string())?;
            let after = crate::state::load_keymap(&options.dir).map_err(|e| e.to_string())?;
            journal(&options.dir, "hold", &km, &after);
        }
        project.remove(HOLD_LABEL)?;
        project.confirm(false)?;
        println!("hold ended; the effort is resumed");
    } else {
        println!(
            "{}",
            hold.map_or("on hold: Linear has no hold update".into(), |h| describe(
                &h, human
            ))
        );
    }
    Ok(())
}

/// The plain labels (in no group) of one Linear project.
struct Project<'a> {
    linear: Linear,
    plan: &'a Value,
    id: &'a str,
    scoped: bool,
}

impl Project<'_> {
    fn assigned(&mut self, name: &str) -> Result<Option<Value>, String> {
        let answer = self.linear.request(
            "query($id:String!,$n:String!){project(id:$id){labels(first:10,filter:{name:{eq:$n}}){nodes{id name parent{id}}}}}",
            json!({"id":self.id,"n":name}),
        )?;
        Ok(answer["project"]["labels"]["nodes"]
            .as_array()
            .ok_or("missing project labels")?
            .iter()
            .find(|l| l["name"] == name && l["parent"].is_null())
            .map(|l| l["id"].clone()))
    }

    /// Read both labels of the hold again: a report of success needs the state in Linear.
    fn confirm(&mut self, on: bool) -> Result<(), String> {
        for name in [PAUSED_LABEL, HOLD_LABEL] {
            if self.assigned(name)?.is_some() != on {
                let did = if on { "add" } else { "remove" };
                return Err(format!(
                    "Linear did not {did} the project label '{name}'; run the command again"
                ));
            }
        }
        Ok(())
    }

    fn assign(&mut self, verb: &str, label: &Value) -> Result<(), String> {
        assign_label(&mut self.linear, verb, &json!(self.id), label)
    }

    fn remove(&mut self, name: &str) -> Result<(), String> {
        match self.assigned(name)? {
            Some(label) => self.assign("projectRemoveLabel", &label),
            None => Ok(()),
        }
    }

    fn add(&mut self, name: &str, description: &str) -> Result<(), String> {
        if self.assigned(name)?.is_some() {
            return Ok(());
        }
        let teams = self.linear.request(
            "query($k:String!){teams(filter:{key:{eq:$k}}){nodes{id}}}",
            json!({"k":self.plan["effort"]["team"]}),
        )?;
        let team = &teams["teams"]["nodes"][0]["id"];
        if !team.is_string() {
            return Err("project team not found".into());
        }
        let scope = if self.scoped {
            json!({"team":{"id":{"eq":team}}})
        } else {
            json!({"team":{"null":true}})
        };
        let plain = |l: &Value| l["name"] == name && l["isGroup"] != true && l["parent"].is_null();
        let label = match project_labels(&mut self.linear, &scope)?
            .into_iter()
            .find(plain)
        {
            Some(label) if label["retiredAt"].is_string() => {
                return Err(format!(
                    "the project label '{name}' is retired; restore it in Linear"
                ));
            }
            Some(label) => label,
            None => {
                let mut input = json!({"name":name,"description":description});
                if self.scoped {
                    input["teamId"] = team.clone();
                }
                create_label(&mut self.linear, &scope, input, plain)?
            }
        };
        self.assign("projectAddLabel", &label["id"])
    }
}
