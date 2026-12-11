use super::{Agent, Result, Skill, store::Store};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

#[derive(Clone, Deserialize, Serialize)]
struct Link {
    path: PathBuf,
    target: PathBuf,
    agent: Agent,
}

pub(super) struct Links<'a> {
    store: &'a Store,
    links: BTreeMap<PathBuf, Link>,
}

impl<'a> Links<'a> {
    pub fn read(store: &'a Store) -> Result<Self> {
        let records: Vec<Link> = store.read("links.json")?;
        let mut links = BTreeMap::new();
        for record in records {
            if record.path.file_name().is_some()
                && record.path.parent() == Some(&store.home.join(record.agent.folders()[0]))
                && points_to(&record.path, &record.target)?
            {
                links.insert(record.path.clone(), record);
            }
        }
        Ok(Self { store, links })
    }

    fn path(&self, name: &str, agent: Agent) -> PathBuf {
        self.store.home.join(agent.folders()[0]).join(name)
    }

    fn save(&self) -> Result<()> {
        self.store
            .write("links.json", &self.links.values().collect::<Vec<_>>())
    }

    pub fn adopt_work_graph(&mut self, agent: Agent) -> Result<()> {
        let path = self.path("work-graph", agent);
        let target = self
            .store
            .home
            .join(".local/share/work-graph/current/skills/work-graph");
        if points_to(&path, &target)? && !self.links.contains_key(&path) {
            self.links.insert(
                path.clone(),
                Link {
                    path,
                    target,
                    agent,
                },
            );
            self.save()?;
        }
        Ok(())
    }

    pub fn locations(&self, skill: &Skill, agent: Agent) -> Result<Locations> {
        let owned = self.links.get(&self.path(&skill.name, agent));
        let user = if agent == Agent::Claude {
            skill.plugin.clone()
        } else {
            None
        };
        let mut locations = Locations {
            owned: owned.map(|link| link.target.clone()),
            user,
        };
        if locations.user.is_some() {
            return Ok(locations);
        }
        for folder in agent.folders() {
            let path = self.store.home.join(folder).join(&skill.name);
            if let Some(link) = owned.filter(|link| link.path == path)
                && points_to(&path, &link.target)?
            {
                continue;
            }
            match path.symlink_metadata() {
                Ok(_) => {
                    locations.user = Some(path);
                    break;
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(locations)
    }

    pub fn reconcile(&mut self, desired: &[(Agent, &Skill)]) -> Result<crate::diagnostics::Lines> {
        let mut notices = vec![];
        let keep = desired
            .iter()
            .filter(|(_, skill)| skill.target.is_some())
            .map(|(agent, skill)| self.path(&skill.name, *agent))
            .collect::<BTreeSet<_>>();
        self.remove_unneeded(|path| !keep.contains(path))?;
        for (agent, skill) in desired {
            let Some(target) = &skill.target else {
                continue;
            };
            let path = self.path(&skill.name, *agent);
            let locations = self.locations(skill, *agent)?;
            if let Some(user) = locations.user {
                self.remove(&path)?;
                notices.push((
                    "ok".into(),
                    format!(
                        "skip {} ({agent}): user-managed at {}. Keep it if you still use it.",
                        skill.name,
                        user.display()
                    ),
                ));
                continue;
            }
            if locations.owned.as_ref() == Some(target) && path.join("SKILL.md").is_file() {
                continue;
            }
            self.remove(&path)?;
            fs::create_dir_all(self.store.home.join(agent.folders()[0]))?;
            // symlink fails if an entry appeared after the ownership check.
            symlink(target, &path)?;
            self.links.insert(
                path.clone(),
                Link {
                    path: path.clone(),
                    target: target.clone(),
                    agent: *agent,
                },
            );
            if let Err(error) = self.save() {
                self.remove(&path)?;
                return Err(error);
            }
        }
        self.save()?;
        Ok(notices)
    }

    pub fn uninstall(&mut self) -> Result<()> {
        self.remove_unneeded(|_| true)
    }

    fn remove_unneeded(&mut self, remove: impl Fn(&Path) -> bool) -> Result<()> {
        let paths: Vec<_> = self.links.keys().filter(|p| remove(p)).cloned().collect();
        for path in paths {
            self.remove(&path)?;
        }
        Ok(())
    }

    fn remove(&mut self, path: &Path) -> Result<()> {
        if let Some(record) = self.links.get(path)
            && points_to(path, &record.target)?
        {
            fs::remove_file(path)?;
        }
        self.links.remove(path);
        Ok(())
    }
}

fn points_to(path: &Path, target: &Path) -> Result<bool> {
    match fs::read_link(path) {
        Ok(actual) => Ok(actual == target),
        Err(error) if matches!(error.kind(), ErrorKind::InvalidInput | ErrorKind::NotFound) => {
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

pub(super) struct Locations {
    pub owned: Option<PathBuf>,
    pub user: Option<PathBuf>,
}
