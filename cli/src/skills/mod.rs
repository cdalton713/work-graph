//! Check required skills and reconcile the links that wg owns.
mod extract;
mod fetch;
mod links;
mod store;

use crate::{automation::machine, diagnostics::Lines};
use links::{Links, Locations};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env,
    error::Error,
    ffi::OsString,
    fs,
    io::ErrorKind,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::Duration,
};
use store::{Release, Store};

pub(crate) fn valid_egm_tag(tag: &str) -> bool {
    fetch::valid_tag(tag)
}

#[cfg(debug_assertions)]
pub(crate) fn has_fetch_fixture() -> bool {
    fetch::fixture_origin().is_some()
}

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const HELP: &str = include_str!("../integration/help/skills.txt");
const REQUIREMENTS: &str = include_str!("../../../skills/work-graph/requires.json");

#[derive(Clone, Copy, Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Agent {
    Claude,
    Codex,
}

impl Agent {
    const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    fn folders(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &[".claude/skills"],
            Self::Codex => &[".agents/skills", ".codex/skills"],
        }
    }

    pub(crate) fn cli(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub(crate) fn installed() -> Vec<Self> {
        let path = env::var_os("PATH").unwrap_or_default();
        Self::ALL
            .into_iter()
            .filter(|agent| {
                env::split_paths(&path).any(|dir| {
                    dir.join(agent.cli())
                        .metadata()
                        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
                })
            })
            .collect()
    }
}

impl std::fmt::Display for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.cli())
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Provider {
    Release,
    Bundled,
    Egm,
    Stax,
    Orca,
}

#[derive(Deserialize)]
struct Requirement {
    name: String,
    provider: Provider,
    path: Option<PathBuf>,
    agents: Vec<Agent>,
    claude_plugin: Option<String>,
}

struct Skill {
    name: String,
    provider: Provider,
    agents: Vec<Agent>,
    target: Option<PathBuf>,
    plugin: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Plugin {
    id: String,
    enabled: bool,
    install_path: Option<PathBuf>,
}

fn claude_plugins() -> Result<BTreeMap<String, PathBuf>> {
    let output = machine::output(
        Command::new("claude").args(["plugin", "list", "--json"]),
        Duration::from_secs(30),
    )?;
    let plugins: Vec<Plugin> = serde_json::from_str(&output)?;
    Ok(plugins
        .into_iter()
        .filter(|p| p.enabled)
        .map(|p| {
            let name = p.id.split('@').next().unwrap_or(&p.id).to_owned();
            let path = p.install_path.unwrap_or_else(|| PathBuf::from(p.id));
            (name, path)
        })
        .collect())
}

fn inventory(
    store: &Store,
    release: &Release,
    requirements: &[Requirement],
    plugins: &BTreeMap<String, PathBuf>,
) -> Result<Vec<Skill>> {
    let mut skills = vec![];
    for r in requirements {
        let mut add = |name: String, target| {
            skills.push(Skill {
                name,
                provider: r.provider,
                agents: r.agents.clone(),
                target,
                plugin: r
                    .claude_plugin
                    .as_ref()
                    .and_then(|p| plugins.get(p))
                    .cloned(),
            });
        };
        match r.provider {
            Provider::Egm => {
                let folder = store.path.join("egm/current/skills");
                let prefix = r.name.strip_suffix('*').ok_or("invalid EGM skill name")?;
                let mut entries = BTreeMap::new();
                match fs::read_dir(&folder) {
                    Ok(dir) => {
                        for entry in dir {
                            let entry = entry?;
                            if let Ok(name) = entry.file_name().into_string()
                                && name.starts_with(prefix)
                                && entry.path().join("SKILL.md").is_file()
                            {
                                entries.insert(name, entry.path());
                            }
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
                if entries.is_empty() {
                    add(r.name.clone(), None);
                }
                for (name, path) in entries {
                    add(name, Some(path));
                }
            }
            provider => {
                let target = match provider {
                    Provider::Release => Some(release.folder.clone()),
                    Provider::Bundled => Some(
                        store
                            .path
                            .join("bundled")
                            .join(release.version)
                            .join(&r.name),
                    ),
                    _ => None,
                };
                add(r.name.clone(), target);
            }
        }
    }
    Ok(skills)
}

pub(crate) fn install() -> Result<Lines> {
    let store = Store::open()?;
    store.locked(|| {
        let mut notices = install_bundled(&store)?;
        if !crate::update::checks_disabled() {
            let config = crate::state::Config::discover()?;
            let pin = config.skill_settings().pin.egm.as_deref();
            if pin.is_some() || !store.path.join("egm/current").is_dir() {
                match update(&store, pin) {
                    Err(error) if error.is::<fetch::Offline>() => {
                        notices.push(("warn".into(), format!("egm: {error}")));
                    }
                    result => merge_later(&mut notices, result?),
                }
            }
        }
        Ok(notices)
    })
}

/// Bundled install and the EGM update each reconcile links, so both report
/// the same skip. The later pass sees the final state: its line for a subject
/// (the text before the first ": ", such as `skip grilling (claude)`) replaces
/// the earlier one.
fn merge_later(notices: &mut Lines, later: Lines) {
    fn subject(text: &str) -> &str {
        text.split_once(": ").map_or(text, |(subject, _)| subject)
    }
    notices.retain(|(_, text)| !later.iter().any(|(_, new)| subject(new) == subject(text)));
    notices.extend(later);
}

fn install_bundled(store: &Store) -> Result<Lines> {
    let release = store.release(true)?;
    let requirements: Vec<Requirement> = serde_json::from_str(REQUIREMENTS)?;
    store.bundle(&release, &requirements)?;
    let notices = reconcile(store, &release, &requirements)?;
    store.record_bundle(&release)?;
    Ok(notices)
}

fn reconcile(store: &Store, release: &Release, requirements: &[Requirement]) -> Result<Lines> {
    let mut notices = vec![];
    let plugins = if store.path.join("egm/current/skills").is_dir()
        && Agent::installed().contains(&Agent::Claude)
    {
        claude_plugins().unwrap_or_else(|error| {
            notices.push((
                "warn".into(),
                format!("Claude plugins: {error}; run claude plugin list --json"),
            ));
            BTreeMap::new()
        })
    } else {
        BTreeMap::new()
    };
    let skills = inventory(store, release, requirements, &plugins)?;
    let mut links = Links::read(store)?;
    for agent in Agent::ALL {
        links.adopt_work_graph(agent)?;
    }
    notices.extend(links.reconcile(&pairs(&skills, &Agent::ALL).collect::<Vec<_>>())?);
    Ok(notices)
}

fn with_reconcile(
    store: &Store,
    run: impl FnOnce(&dyn Fn() -> Result<Lines>) -> Result<Lines>,
) -> Result<Lines> {
    let release = store.release(true)?;
    let requirements: Vec<Requirement> = serde_json::from_str(REQUIREMENTS)?;
    run(&|| reconcile(store, &release, &requirements))
}

fn update(store: &Store, pin: Option<&str>) -> Result<Lines> {
    with_reconcile(store, |reconcile| fetch::update(store, pin, reconcile))
}

fn check_egm(store: &Store) -> Result<Lines> {
    let config = crate::state::Config::discover()?;
    update(store, config.skill_settings().pin.egm.as_deref())
}

pub(crate) fn auto_update() -> Result<bool> {
    Ok(crate::state::Config::discover()?
        .skill_settings()
        .auto_update)
}

pub(crate) fn background(
    refresh_bundled: bool,
    claim: impl FnOnce() -> Result<bool>,
) -> Result<Lines> {
    let store = Store::open()?;
    store.locked(|| {
        let mut notices = if refresh_bundled {
            install_bundled(&store)?
        } else {
            vec![]
        };
        if claim()? {
            merge_later(&mut notices, check_egm(&store)?);
        }
        Ok(notices)
    })
}

pub(crate) fn egm_status() -> Result<Option<String>> {
    Ok(fetch::status(&Store::open()?)?.map(|(_, detail)| detail))
}

fn uninstall() -> Result<()> {
    let store = Store::open()?;
    if store.exists()? {
        store.locked(|| {
            let mut links = Links::read(&store)?;
            links.uninstall()?;
            store.remove()
        })?;
    }
    Ok(())
}

fn pairs<'a>(skills: &'a [Skill], agents: &'a [Agent]) -> impl Iterator<Item = (Agent, &'a Skill)> {
    skills.iter().flat_map(move |skill| {
        skill
            .agents
            .iter()
            .filter(|agent| agents.contains(agent))
            .map(move |agent| (*agent, skill))
    })
}

pub fn status() -> Lines {
    status_for(&Agent::ALL)
}

pub(crate) fn status_for(agents: &[Agent]) -> Lines {
    if agents.is_empty() {
        return vec![];
    }
    status_lines(agents).unwrap_or_else(|error| {
        vec![(
            "FAIL".into(),
            format!("skills: {error}; run wg skills --install"),
        )]
    })
}

fn status_lines(agents: &[Agent]) -> Result<Lines> {
    let store = Store::open()?;
    let release = store.release(false)?;
    let requirements = serde_json::from_str::<Vec<Requirement>>(REQUIREMENTS)?;
    let mut lines = vec![];
    let plugins = if agents.contains(&Agent::Claude) && Agent::installed().contains(&Agent::Claude)
    {
        claude_plugins().unwrap_or_else(|error| {
            lines.push((
                "warn".into(),
                format!("Claude plugins: {error}; run claude plugin list --json"),
            ));
            BTreeMap::new()
        })
    } else {
        BTreeMap::new()
    };
    let skills = inventory(&store, &release, &requirements, &plugins)?;
    let links = Links::read(&store)?;
    let egm = fs::read_link(store.path.join("egm/current")).ok();
    if !skills
        .iter()
        .any(|skill| skill.provider == Provider::Egm && skill.target.is_some())
    {
        lines.push((
            "FAIL".into(),
            "egm: not installed; run wg skills --install".into(),
        ));
    }
    if let Some((level, detail)) = fetch::status(&store)? {
        lines.push((level.into(), detail));
    }
    for (agent, skill) in pairs(&skills, agents) {
        if skill.provider == Provider::Egm && skill.target.is_none() {
            continue;
        }
        let Locations { owned, user } = links.locations(skill, agent)?;
        let (level, detail) = if let Some(path) = user
            .as_deref()
            .filter(|_| skill.target.is_some() || skill.provider == Provider::Egm)
        {
            let active = skill.plugin.as_deref() == Some(path) || path.join("SKILL.md").is_file();
            if active {
                ("ok", format!("user-managed {}", path.display()))
            } else {
                (
                    "warn",
                    format!("user-managed {}; restore its SKILL.md", path.display()),
                )
            }
        } else {
            match skill.provider {
                Provider::Stax => external(user.as_deref(), "stax", "run st skills update"),
                Provider::Orca => external(user.as_deref(), "Orca", "install or update Orca"),
                provider => {
                    let label = if provider == Provider::Egm {
                        egm.as_deref().and_then(Path::file_name).map_or_else(
                            || "egm".to_owned(),
                            |tag| format!("egm {}", tag.to_string_lossy()),
                        )
                    } else {
                        format!("wg {}", release.version)
                    };
                    if owned.as_ref() == skill.target.as_ref()
                        && owned.is_some_and(|path| path.join("SKILL.md").is_file())
                    {
                        ("ok", label)
                    } else {
                        (
                            "FAIL",
                            format!("{label}; not installed; run wg skills --install"),
                        )
                    }
                }
            }
        };
        lines.push((level.into(), format!("{} ({agent}): {detail}", skill.name)));
    }
    Ok(lines)
}

fn external(entry: Option<&Path>, provider: &str, fix: &str) -> (&'static str, String) {
    match entry {
        Some(path) if path.join("SKILL.md").is_file() => {
            ("ok", format!("{provider}; {}", path.display()))
        }
        _ => ("warn", format!("{provider}; {fix}")),
    }
}

pub(crate) fn print_status(lines: Lines) -> ExitCode {
    let failed = lines.iter().any(|(level, _)| level == "FAIL");
    for (level, line) in lines {
        println!("{level} {line}");
    }
    ExitCode::from(u8::from(failed))
}

pub fn command(mut args: impl Iterator<Item = OsString>) -> Option<ExitCode> {
    if args.next()? != "skills" {
        return None;
    }
    let first = args.next();
    let second = args.next();
    let outcome = match (
        first.as_deref().and_then(|a| a.to_str()),
        second.as_deref(),
        args.next(),
    ) {
        (None, None, None) if first.is_none() => return Some(print_status(status())),
        (Some("-h" | "--help"), None, None) => {
            print!("{HELP}");
            return Some(ExitCode::SUCCESS);
        }
        (Some("--install"), None, None) => install(),
        (Some("--uninstall"), None, None) => uninstall().map(|()| vec![]),
        (Some("--update"), None, None) => {
            Store::open().and_then(|store| store.locked(|| check_egm(&store)))
        }
        (Some("--rollback"), Some(source), None) if source == "egm" => {
            Store::open().and_then(|store| {
                store.locked(|| {
                    let config = crate::state::Config::discover()?;
                    with_reconcile(&store, |reconcile| {
                        fetch::rollback(&store, &config, reconcile)
                    })
                })
            })
        }
        _ => {
            eprint!("{HELP}");
            return Some(ExitCode::from(2));
        }
    };
    Some(match outcome {
        Ok(lines) => print_status(lines),
        Err(error) => {
            eprintln!("wg skills: {error}");
            ExitCode::FAILURE
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> (String, String) {
        ("ok".into(), text.into())
    }

    #[test]
    fn a_later_notice_replaces_the_earlier_one_for_the_same_skill_and_agent() {
        let mut notices = vec![
            line("skip grilling (claude): user-managed at /home/.claude/skills/grilling."),
            line("skip grilling (codex): user-managed at /home/.agents/skills/grilling."),
        ];
        merge_later(
            &mut notices,
            vec![line(
                "skip grilling (claude): user-managed at /plugins/egm.",
            )],
        );
        assert_eq!(
            notices,
            [
                line("skip grilling (codex): user-managed at /home/.agents/skills/grilling."),
                line("skip grilling (claude): user-managed at /plugins/egm."),
            ]
        );
    }
}
