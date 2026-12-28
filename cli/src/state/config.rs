use super::{invalid, load_keymap, read_object};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    env, fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Config {
    pub path: PathBuf,
    values: Value,
    skills: SkillSettings,
    agent_args: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct SkillSettings {
    pub auto_update: bool,
    pub pin: SkillPins,
}

impl Default for SkillSettings {
    fn default() -> Self {
        Self {
            auto_update: true,
            pin: SkillPins::default(),
        }
    }
}

#[derive(Clone, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct SkillPins {
    #[serde(deserialize_with = "egm_pin")]
    pub egm: Option<String>,
}

fn egm_pin<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    let tag: String = serde::Deserialize::deserialize(input)?;
    if crate::skills::valid_egm_tag(&tag) {
        Ok(Some(tag))
    } else {
        Err(serde::de::Error::custom("invalid EGM release tag"))
    }
}

fn expand(path: &Path) -> io::Result<PathBuf> {
    use std::path::Component;
    let mut parts = path.components().filter(|p| *p != Component::CurDir);
    let first = parts.next();
    let mut normalized = match first {
        Some(Component::Normal(part)) if part == "~" => env::home_dir(),
        Some(Component::Normal(part)) if part.to_str().is_some_and(|s| s.starts_with('~')) => {
            let user = &part.to_str().unwrap()[1..];
            nix::unistd::User::from_name(user)?.map(|u| u.dir)
        }
        Some(part) => Some(PathBuf::from(part.as_os_str())),
        None => Some(PathBuf::from(".")),
    }
    .ok_or_else(|| invalid("Could not determine home directory."))?;
    normalized.extend(parts);
    Ok(normalized)
}

fn overlay(base: &mut Value, values: &Value) -> io::Result<()> {
    base.as_object_mut()
        .ok_or_else(|| invalid("expected an object"))?
        .extend(
            values
                .as_object()
                .ok_or_else(|| invalid("expected an object"))?
                .clone(),
        );
    Ok(())
}

const VALUE_ERROR: &str =
    "must be nonempty text with no leading dash, spaces, or control characters";

fn safe_value(value: &Value) -> bool {
    use unicode_general_category::{GeneralCategory::*, get_general_category};
    value.as_str().is_some_and(|s| {
        !s.is_empty()
            && !s.starts_with('-')
            && s.chars().all(|c| {
                !matches!(
                    get_general_category(c),
                    Control
                        | Format
                        | PrivateUse
                        | Surrogate
                        | Unassigned
                        | SpaceSeparator
                        | LineSeparator
                        | ParagraphSeparator
                )
            })
    })
}

pub fn validate_agents(settings: &Value) -> io::Result<()> {
    let mut errors = Vec::new();
    for (role, values) in settings
        .as_object()
        .ok_or_else(|| invalid("agents: must be an object"))?
    {
        let path = format!("agents.{role}");
        if !matches!(role.as_str(), "worker" | "coordinator" | "reviewer") {
            errors.push(format!("{path}: unknown role"));
            continue;
        }
        let Some(fields) = values.as_object() else {
            errors.push(format!("{path}: must be an object"));
            continue;
        };
        for (field, value) in fields {
            let message = match field.as_str() {
                "agent" if !matches!(value.as_str(), Some("codex" | "claude")) => {
                    "must be claude or codex"
                }
                "model" | "effort" if !safe_value(value) => VALUE_ERROR,
                "machine" if role == "worker" && !safe_value(value) => VALUE_ERROR,
                "machine" if role != "worker" => "unknown field",
                "agent" | "model" | "effort" | "machine" => continue,
                _ => "unknown field",
            };
            errors.push(format!("{path}.{field}: {message}"));
        }
        if has_value(&values["effort"]) && !has_value(&values["model"]) {
            errors.push(format!("{path}.effort: needs a model"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(invalid(errors.join("; ")))
    }
}

fn has_value(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Put the settings of a higher level over the lower ones. Another agent drops the lower model and effort.
pub(crate) fn merge_agent(lower: &mut Value, higher: &Value) -> io::Result<()> {
    if has_value(&lower["agent"])
        && higher
            .get("agent")
            .is_some_and(|agent| *agent != lower["agent"])
    {
        *lower = json!({});
    }
    overlay(lower, higher)
}

/// The rules of the resolved settings of a role.
pub(crate) fn check_agent(role: &str, settings: &Value) -> io::Result<()> {
    for field in ["model", "effort"] {
        if settings.get(field).is_some_and(|v| !safe_value(v)) {
            return Err(invalid(format!("agents.{role}.{field}: {VALUE_ERROR}")));
        }
    }
    if has_value(&settings["effort"]) && !has_value(&settings["model"]) {
        return Err(invalid(format!("agents.{role}.effort: needs a model")));
    }
    Ok(())
}

fn resolved_agents(config: &Value, plan: &Value) -> io::Result<Value> {
    let mut roles = json!({"coordinator":{},"worker":{"agent":"codex"}});
    for role in ["coordinator", "worker", "reviewer"] {
        if role == "reviewer" && config.get(role).is_none() && plan.get(role).is_none() {
            continue;
        }
        if role == "reviewer" {
            roles[role] = json!({});
        }
        let result = &mut roles[role];
        if let Some(settings) = config.get(role) {
            overlay(result, settings)?;
        }
        if let Some(settings) = plan.get(role) {
            merge_agent(result, settings)?;
        }
        check_agent(role, result)?;
    }
    Ok(roles)
}

fn id_ok(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The minute of the day of an `HH:MM` text (`quiet_hours`).
pub(crate) fn minute(v: &Value) -> Option<u32> {
    let (h, m) = v.as_str()?.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

fn parse_skill_settings(skills: &Value) -> io::Result<SkillSettings> {
    if !skills.is_object() {
        return Err(invalid("skills must be an object"));
    }
    if skills.get("pin").is_some_and(|pin| !pin.is_object()) {
        return Err(invalid("skills.pin must be an object"));
    }
    serde_json::from_value::<SkillSettings>(skills.clone())
        .map_err(|error| invalid(format!("skills: {error}")))
}

fn parse_agent_args(args: &Value) -> io::Result<BTreeMap<String, Vec<String>>> {
    args.as_object()
        .ok_or_else(|| invalid("agent_args must be an object"))?
        .iter()
        .map(|(kind, args)| {
            if !crate::host::AGENT_KINDS.contains(&kind.as_str()) {
                return Err(invalid(format!("agent_args.{kind}: unknown agent kind")));
            }
            let args = serde_json::from_value(args.clone())
                .map_err(|_| invalid(format!("agent_args.{kind} must be an array of strings")))?;
            Ok((kind.clone(), args))
        })
        .collect()
}

/// A herdr machine that can run workers: its SSH host alias and its clone of the repository.
pub(crate) struct HerdrMachine {
    pub label: String,
    pub ssh: String,
    pub repo: PathBuf,
}

fn herdr_machine(label: &str, value: &Value) -> io::Result<HerdrMachine> {
    let path = format!("herdr_machines.{label}");
    if !safe_value(&json!(label)) {
        return Err(invalid(format!("{path}: the label {VALUE_ERROR}")));
    }
    let fields = value
        .as_object()
        .ok_or_else(|| invalid(format!("{path}: must be an object")))?;
    if let Some(field) = fields
        .keys()
        .find(|field| !matches!(field.as_str(), "ssh" | "repo"))
    {
        return Err(invalid(format!("{path}.{field}: unknown field")));
    }
    if !safe_value(&value["ssh"]) {
        return Err(invalid(format!("{path}.ssh: {VALUE_ERROR}")));
    }
    let repo = value["repo"]
        .as_str()
        .map(PathBuf::from)
        .filter(|repo| repo.is_absolute() && repo.parent().is_some())
        .ok_or_else(|| {
            invalid(format!(
                "{path}.repo: must be the absolute path of the clone on that machine"
            ))
        })?;
    Ok(HerdrMachine {
        label: label.into(),
        ssh: value["ssh"].as_str().unwrap_or_default().into(),
        repo,
    })
}

fn validate(config: &Value) -> io::Result<()> {
    if let Some(machines) = config.get("herdr_machines") {
        for (label, value) in machines
            .as_object()
            .ok_or_else(|| invalid("herdr_machines: must be an object"))?
        {
            herdr_machine(label, value)?;
        }
    }
    if config["agents"]["worker"].get("machine").is_some() {
        return Err(invalid(
            "agents.worker.machine: set it in plan.json or use wg dispatch --machine",
        ));
    }
    if config.get("plan_review_minutes").is_some_and(|v| {
        !v.as_u64()
            .is_some_and(|n| (1..=i64::MAX as u64 / 60).contains(&n))
    }) {
        return Err(invalid("plan_review_minutes must be a positive integer"));
    }
    for (field, source) in std::iter::once(("page_url".to_owned(), config)).chain(
        config["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, w)| (format!("workspaces[{i}].page_url"), w)),
    ) {
        if !source["page_url"].is_null()
            && !source["page_url"]
                .as_str()
                .is_some_and(|s| s.starts_with("http://") || s.starts_with("https://"))
        {
            return Err(invalid(format!(
                "{field} must start with http:// or https://"
            )));
        }
    }
    if !config["human"].as_str().is_some_and(|s| {
        s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ')
    }) {
        return Err(invalid(
            "human must be a name of letters, digits and spaces",
        ));
    }
    if !config["agent_merge"].as_array().is_some_and(|a| {
        a.iter().all(|v| {
            v.as_str().is_some_and(|s| {
                s.split('/').count() <= 2
                    && s.split('/').all(|part| {
                        !part.is_empty()
                            && part
                                .chars()
                                .all(|c| c.is_alphanumeric() || "_.-".contains(c))
                    })
            })
        })
    }) {
        return Err(invalid(
            "agent_merge must be a list of GitHub owners or owner/repo names",
        ));
    }
    if !config["health_interval"]
        .as_f64()
        .is_some_and(|n| (1.0..=168.0).contains(&n))
    {
        return Err(invalid(
            "health_interval must be a number of hours from 1 to 168",
        ));
    }
    let agent = config["health_agent"].as_str().filter(|agent| id_ok(agent));
    let host = crate::host::for_caller().name();
    if host == "herdr" {
        let mapping = crate::host::HOSTS
            .iter()
            .find(|entry| entry.name == host)
            .and_then(|entry| agent.and_then(entry.agent_kind));
        if mapping.is_none() {
            return Err(invalid(
                "health_agent must be a herdr agent id, such as codex or claude",
            ));
        }
    } else if agent.is_none() {
        return Err(invalid(
            "health_agent must be an Orca agent id, such as codex or claude",
        ));
    }
    for field in ["worker_settings", "coordinator_settings"] {
        if !config[field].as_object().is_some_and(|m| {
            m.iter()
                .all(|(k, v)| matches!(&**k, "claude" | "codex") && v.is_object())
        }) {
            return Err(invalid(format!(
                "{field} must map claude or codex to a JSON object"
            )));
        }
    }
    if !config["context_limit"]
        .as_u64()
        .is_some_and(|n| n == 0 || n >= 100000)
    {
        return Err(invalid(
            "context_limit must be 0 (off) or a token count of 100000 or more",
        ));
    }
    if let Some(hours) = config
        .get("quiet_hours")
        .filter(|v| !v.is_null() && **v != Value::Bool(false))
        && !(hours.is_object()
            && minute(&hours["from"]).is_some()
            && minute(&hours["to"]).is_some()
            && hours.get("zone").is_none_or(|z| {
                z.as_str().is_some_and(|z| {
                    !z.is_empty()
                        && z.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
                })
            }))
    {
        return Err(invalid(
            "quiet_hours must be {\"from\": \"HH:MM\", \"to\": \"HH:MM\"} with an optional IANA \"zone\"",
        ));
    }
    for (i, channel) in config["notify"]
        .as_array()
        .ok_or_else(|| invalid("notify: must be a list of channels"))?
        .iter()
        .enumerate()
    {
        let problem = match channel["type"].as_str() {
            Some("webhook") => {
                let refs: Vec<_> = ["url_env", "url_file"]
                    .iter()
                    .filter_map(|k| channel.get(k))
                    .collect();
                (channel.get("url").is_some()
                    || refs.is_empty()
                    || refs.iter().any(|v| v.as_str().is_none_or(str::is_empty)))
                .then_some("a webhook needs url_env or url_file (the URL never goes in the config)")
            }
            Some("page") => {
                if channel
                    .as_object()
                    .is_some_and(|fields| fields.keys().any(|k| k != "type" && k != "to"))
                {
                    Some("a page channel takes only type and an optional to")
                } else if channel
                    .get("to")
                    .is_some_and(|v| v.as_str().is_none_or(|s| s.trim().is_empty()))
                {
                    Some("to must name an owner email")
                } else {
                    None
                }
            }
            Some("command") => (!channel["argv"].as_array().is_some_and(|a| {
                !a.is_empty() && a.iter().all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            }))
            .then_some("a command needs argv, a list of strings"),
            _ => Some("type must be page, webhook or command"),
        }
        .or_else(|| {
            channel
                .get("only")
                .is_some_and(|v| v != "reminders")
                .then_some("only must be \"reminders\"")
        });
        if let Some(msg) = problem {
            return Err(invalid(format!("notify: channel {i}: {msg}")));
        }
    }
    Ok(())
}

impl Config {
    pub(crate) fn agent_args(&self, kind: &str) -> &[String] {
        self.agent_args
            .get(kind)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub(crate) fn skill_settings(&self) -> &SkillSettings {
        &self.skills
    }

    pub(crate) fn pin_egm(&self, tag: &str) -> io::Result<()> {
        // Read the unmerged settings so writing one pin does not expand defaults.
        let (path, mut data, permissions) = match self.path.symlink_metadata() {
            Ok(_) => {
                let path = self.path.canonicalize()?;
                let data = read_object(&path)?;
                let permissions = path.metadata()?.permissions();
                (path, data, Some(permissions))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                (self.path.clone(), json!({}), None)
            }
            Err(error) => return Err(error),
        };
        if let Some(skills) = data.get("skills") {
            parse_skill_settings(skills)?;
        }
        data["skills"]["pin"]["egm"] = json!(tag);
        parse_skill_settings(&data["skills"])?;
        let parent = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        super::write_pretty_json(&mut temp, &data)?;
        if let Some(permissions) = permissions {
            temp.as_file().set_permissions(permissions)?;
        }
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }

    pub fn settings(&self) -> &Value {
        &self.values
    }

    pub(crate) fn herdr_machine(&self, label: &str) -> io::Result<HerdrMachine> {
        match self.values["herdr_machines"].get(label) {
            Some(value) => herdr_machine(label, value),
            None => Err(invalid(format!(
                "herdr_machines.{label} is missing in {}: add its ssh and repo",
                self.path.display()
            ))),
        }
    }

    pub(crate) fn herdr_machines(&self) -> Vec<HerdrMachine> {
        self.values["herdr_machines"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(label, value)| herdr_machine(label, value).ok())
            .collect()
    }

    pub(crate) fn agents(&self, plan: &Value) -> io::Result<Value> {
        resolved_agents(&self.values["agents"], &plan["effort"]["agents"])
    }

    pub fn discover() -> io::Result<Self> {
        let path = env::var_os("WG_CONFIG")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("~/.config/work-graph/config.json"));
        Self::read(expand(&path)?)
    }

    pub fn read(path: PathBuf) -> io::Result<Self> {
        let mut config: Value = serde_json::from_str(include_str!("defaults.json"))?;
        let default = config["workspaces"][0].clone();
        let data = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => json!({}),
            Err(e) => return Err(e),
        };
        let problem = |s: &str| invalid(format!("{}: {s}", path.display()));
        if !data.is_object() {
            return Err(problem("the config must be a JSON object"));
        }
        if let Some(settings) = data.get("agents") {
            validate_agents(settings).map_err(|e| problem(&e.to_string()))?;
        }
        let agent_args = data
            .get("agent_args")
            .map(parse_agent_args)
            .transpose()
            .map_err(|error| problem(&error.to_string()))?
            .unwrap_or_default();
        if data.get("agent_replies").is_some_and(|v| !v.is_boolean()) {
            return Err(problem("agent_replies must be true or false"));
        }
        // Apply native skill defaults without adding implicit fields to the
        // config report shared with the development oracle.
        let defaults = config
            .as_object_mut()
            .and_then(|values| values.remove("skills"))
            .ok_or_else(|| problem("missing skill defaults"))?;
        let skills = parse_skill_settings(data.get("skills").unwrap_or(&defaults))
            .map_err(|error| problem(&error.to_string()))?;
        overlay(&mut config, &data)?;
        let list = config["workspaces"]
            .as_array_mut()
            .ok_or_else(|| problem("workspaces must be an array"))?;
        if list.is_empty() {
            list.push(default.clone());
        }
        let mut seen = HashSet::new();
        for value in list {
            let mut w = default.clone();
            overlay(&mut w, value)?;
            let id = w["id"].as_str().unwrap_or("");
            if !id_ok(id) || !seen.insert(id.to_owned()) {
                return Err(problem(
                    "each workspace needs a unique id of a-z, 0-9 and -",
                ));
            }
            *value = w;
        }
        validate(&config).map_err(|e| problem(&e.to_string()))?;
        Ok(Self {
            path,
            values: config,
            skills,
            agent_args,
        })
    }

    pub fn load_plan(&self, dir: &Path) -> io::Result<Value> {
        super::worktree_root(dir)?;
        let mut plan = read_object(&super::files(dir).join("plan.json")).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                invalid(format!("no plan.json in {}", dir.display()))
            } else {
                e
            }
        })?;
        let keymap = load_keymap(dir)?;
        self.normalize(&mut plan, &keymap)?;
        Ok(plan)
    }

    pub fn normalize(&self, plan: &mut Value, keymap: &Value) -> io::Result<()> {
        let effort = plan
            .get_mut("effort")
            .filter(|e| e.is_object())
            .ok_or_else(|| invalid("effort must be an object"))?;
        if let Some(settings) = keymap["collab"].get("settings") {
            effort
                .as_object_mut()
                .unwrap()
                .retain(|k, _| matches!(&**k, "name" | "summary"));
            overlay(effort, settings)?;
        }
        let list = self.values["workspaces"].as_array().unwrap();
        let id = effort.get("workspace").unwrap_or(&list[0]["id"]);
        let w = list.iter().find(|w| w["id"] == *id).ok_or_else(|| {
            invalid(format!(
                "effort.workspace must be one of {} ({})",
                list.iter()
                    .filter_map(|w| w["id"].as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                self.path.display()
            ))
        })?;
        let team = &effort["team"];
        let teams = |w: &Value| w["teams"].as_array().is_some_and(|a| a.contains(team));
        if !team.is_null() {
            if w["teams"].as_array().is_some_and(|a| !a.is_empty()) && !teams(w) {
                return Err(invalid(format!(
                    "{} plans must use team {}",
                    w["id"].as_str().unwrap(),
                    w["teams"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" or ")
                )));
            }
            if w["team"] != *team
                && !teams(w)
                && let Some(owner) = list
                    .iter()
                    .find(|x| x["id"] != *id && (x["team"] == *team || teams(x)))
            {
                return Err(invalid(format!(
                    "team {} requires effort.workspace {}",
                    team.as_str().unwrap_or(""),
                    owner["id"].as_str().unwrap()
                )));
            }
        }
        if effort.get("team").is_none() {
            if w["team"].as_str().is_none_or(str::is_empty) {
                return Err(invalid(format!(
                    "effort.team is missing, and workspace {} has no default team in {}",
                    w["id"].as_str().unwrap(),
                    self.path.display()
                )));
            }
            effort["team"] = w["team"].clone();
        }
        plan.as_object_mut()
            .unwrap()
            .entry("edges")
            .or_insert_with(|| json!([]));
        Ok(())
    }

    pub fn report(&self, dir: Option<&Path>) -> io::Result<Value> {
        let rules = expand(Path::new(
            self.values["rules"]
                .as_str()
                .ok_or_else(|| invalid("rules must be a path"))?,
        ))?;
        let human = self.values["human"].as_str().unwrap();
        let slug = human
            .split_ascii_whitespace()
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>()
            .join("-");
        let plan = dir
            .map(|d| self.load_plan(d))
            .transpose()?
            .unwrap_or(Value::Null);
        let mut agents = self.agents(&plan)?;
        if agents["reviewer"]
            .get("agent")
            .is_some_and(|agent| !matches!(agent.as_str(), Some("codex" | "claude")))
        {
            // Old plans could carry arbitrary settings for a role that wg ignored.
            agents.as_object_mut().unwrap().shift_remove("reviewer");
        }
        Ok(
            json!({"path":self.path,"exists":self.path.exists(),"rules":rules,"rules_exist":rules.exists(),"wait_status":format!("Needs {human}"),"wait_label":format!("needs-{slug}"),"config":self.values,"agents":agents}),
        )
    }
}

/// Effective settings for one configured workspace.
pub struct Workspace {
    pub settings: Value,
    pub page_url: String,
}

impl crate::ConfigProvider for Config {
    type Settings = Workspace;
    type Error = io::Error;

    fn resolve(&self, workspace: &str) -> io::Result<Workspace> {
        let settings = self.values["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["id"] == workspace)
            .ok_or_else(|| {
                invalid(format!(
                    "unknown workspace {workspace}: choose one of {}",
                    self.values["workspaces"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(|row| row["id"].as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
        let page_url = env::var("WG_UI_URL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                settings["page_url"]
                    .as_str()
                    .or(self.values["page_url"].as_str())
                    .unwrap_or("http://127.0.0.1:4747")
                    .to_owned()
            });
        Ok(Workspace {
            settings: settings.clone(),
            page_url: page_url.trim_end_matches('/').to_owned(),
        })
    }
}
