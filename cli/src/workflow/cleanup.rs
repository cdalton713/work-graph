//! Remove settled worktrees by Orca ID. Keep branches and live or dirty worktrees.
use super::*;
use crate::host::for_cleanup;
use crate::jobs::worktree::under_core;
use crate::state::{PlanLock, load_keymap};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Tree {
    id: String,
    path: PathBuf,
    branch: Option<String>,
    is_main_worktree: bool,
    parent_worktree_id: Option<String>,
    repo_id: Option<String>,
    #[serde(default)]
    child_worktree_ids: Vec<String>,
}

impl Tree {
    /// The `<repoId>` of a `<repoId>::<path>` id, when Orca does not give it.
    fn repo(&self) -> &str {
        self.repo_id
            .as_deref()
            .unwrap_or_else(|| self.id.split("::").next().unwrap_or_default())
    }
}

pub(crate) fn orca(args: &[&str]) -> Result<Value, String> {
    let binary = std::env::var_os("ORCA_CLI_COMMAND").unwrap_or_else(|| "orca".into());
    let out = Command::new(binary)
        .args(args)
        .arg("--json")
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    v.get("result")
        .cloned()
        .ok_or_else(|| "invalid Orca response".into())
}

fn remove(tree: &Tree, label: &str, dry: bool) -> Result<(), String> {
    let out = Command::new("git")
        .current_dir(&tree.path)
        .args(["status", "--porcelain"])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    if !out.stdout.is_empty() {
        return Err("it has uncommitted changes".into());
    }
    if !dry {
        for_cleanup()
            .remove_workspace(&tree.id)
            .into_result()
            .map_err(|err| err.to_string())?;
    }
    println!(
        "{} worktree {} ({label})",
        if dry { "would remove" } else { "removed" },
        tree.path.display()
    );
    Ok(())
}

fn short_branch(tree: &Tree) -> Option<&str> {
    tree.branch
        .as_deref()
        .map(|s| s.strip_prefix("refs/heads/").unwrap_or(s))
}

fn removable(tree: &Tree, plan_dir: &Path, coordinator_branch: Option<&str>) -> bool {
    !tree.is_main_worktree
        && !coordinator_branch.is_some_and(|name| short_branch(tree) == Some(name))
        && tree
            .path
            .canonicalize()
            .is_ok_and(|root| !plan_dir.starts_with(root))
}

/// A targeted move supplies the node and its confirmed new status. A cleanup command
/// supplies None to inspect all mapped nodes. Returns the count of worktrees kept on error.
pub fn cleanup_worktrees(
    dir: &Path,
    installation: &Installation,
    plan: &Value,
    target: Option<(&str, &str)>,
    dry: bool,
) -> usize {
    match cleanup(dir, installation, plan, target, dry) {
        Ok(kept) => kept,
        Err(e) => {
            eprintln!("warning: worktree cleanup skipped: {e}");
            1
        }
    }
}

fn cleanup(
    dir: &Path,
    installation: &Installation,
    plan: &Value,
    target: Option<(&str, &str)>,
    dry: bool,
) -> Result<usize, String> {
    let core = dir.canonicalize().map_err(|e| e.to_string())?;
    let lock = PlanLock::acquire(dir, None).map_err(|e| e.to_string())?;
    let mut km = load_keymap(dir).map_err(|e| e.to_string())?;
    crate::host::check_caller(&km)?;
    let caller = crate::host::for_caller().name();
    if let Some((k, _)) = target {
        let (_, row) = crate::host::selected_row(&km, k);
        if row["worktree_removed"].is_string()
            || (!row["worktree"].is_string() && !row["path"].is_string())
        {
            return Ok(0);
        }
    }
    let mut statuses = snapshot(installation, plan, &km)?.statuses;
    if let Some((k, s)) = target {
        statuses.insert(k.into(), s.into());
    }
    let list = for_cleanup()
        .list_workspaces(dir)
        .into_result()
        .map_err(|err| err.to_string())?;
    if !list.complete {
        return Err("orca worktree list is truncated".into());
    }
    let mut trees: Vec<Tree> = serde_json::from_value(Value::Array(
        list.items.into_iter().map(|tree| tree.details).collect(),
    ))
    .map_err(|e| e.to_string())?;
    // Another repository can have a worktree on the same branch name: only a child of the coordinator is a lane parent.
    let coordinator = trees
        .iter()
        .find(|w| w.path.canonicalize().is_ok_and(|p| p == core))
        .cloned();
    let nodes = plan["nodes"].as_array().ok_or("missing nodes")?;
    let mut lanes: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut keys = BTreeSet::new();
    for n in nodes {
        let k = n["key"].as_str().ok_or("missing key")?;
        keys.insert(k);
        if n["kind"] != "task" || n["role"] == "integration" {
            continue;
        }
        let Some(slug) = plan["effort"]["slug"].as_str() else {
            continue;
        };
        let stack = format!("{slug}-{}", under_core(plan, n)?);
        lanes.entry(stack).or_default().push(k);
    }
    let prefix = installation.config.settings()["branch_prefix"]
        .as_str()
        .ok_or("missing branch prefix")?;
    let coordinator_branch = plan["effort"]["slug"]
        .as_str()
        .map(|slug| format!("{prefix}{slug}-core"));
    let mut kept = 0;
    let before = km.clone();
    let mut changed = false;
    for k in keys {
        let (host, row) = crate::host::selected_row(&km, k);
        if target.is_some_and(|(key, _)| key != k)
            || !matches!(statuses.get(k).map(String::as_str), Some("Merged" | "Done"))
            || row["worktree_removed"].is_string()
            || host != caller
        {
            continue;
        }
        if let (Some(machine), Some(path)) =
            (crate::host::remote::placed(host, row), row["path"].as_str())
        {
            eprintln!(
                "warning: {k}: worktree {path} is on {machine}: remove it there, then run wg run set {} {k} worktree_removed=yes",
                crate::jobs::launch::quote(&dir.to_string_lossy())
            );
            kept += 1;
            continue;
        }
        let id = row["worktree"].as_str();
        let path = row["path"].as_str().map(Path::new);
        if id.is_none() && path.is_none() {
            continue;
        }
        let index = trees
            .iter()
            .position(|w| Some(w.id.as_str()) == id)
            .or_else(|| trees.iter().position(|w| Some(w.path.as_path()) == path));
        let stamp = if let Some(index) = index {
            let tree = &trees[index];
            if !removable(tree, &core, coordinator_branch.as_deref()) {
                continue;
            }
            let result = if matches!(
                row["state"].as_str(),
                Some("creating" | "starting" | "running")
            ) {
                Err(format!(
                    "a {} job is live",
                    row["job"].as_str().unwrap_or("-")
                ))
            } else {
                remove(tree, k, dry)
            };
            if let Err(e) = result {
                eprintln!("warning: {k}: worktree {} stays: {e}", tree.path.display());
                kept += 1;
                continue;
            }
            trees.remove(index);
            chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
        } else {
            "gone".into()
        };
        if !dry {
            let mut row = row.clone();
            row["worktree_removed"] = stamp.into();
            crate::host::write_row(&mut km, caller, k, row)?;
            changed = true;
        }
    }
    for (lane, members) in lanes {
        if target.is_some_and(|(k, _)| !members.contains(&k))
            || (km["run"].get("hosted").is_some()
                && crate::host::rows(&km)
                    .any(|(host, key, _)| host != caller && members.contains(&key)))
            || !members.iter().all(|k| {
                matches!(
                    statuses.get(*k).map(String::as_str),
                    Some("Merged" | "Done" | "Canceled")
                )
            })
        {
            continue;
        }
        let branch = format!("{prefix}{lane}");
        let Some(tree) = trees.iter().find(|w| {
            short_branch(w) == Some(&branch)
                && coordinator.as_ref().is_some_and(|core| {
                    w.repo() == core.repo() && w.parent_worktree_id.as_deref() == Some(&core.id)
                })
        }) else {
            continue;
        };
        if !removable(tree, &core, coordinator_branch.as_deref())
            || trees
                .iter()
                .any(|w| tree.child_worktree_ids.contains(&w.id))
        {
            continue;
        }
        if let Err(e) = remove(tree, &format!("lane {lane}"), dry) {
            eprintln!(
                "warning: lane {lane}: worktree {} stays: {e}",
                tree.path.display()
            );
            kept += 1;
        }
    }
    if changed {
        crate::page::save_run_keymap(dir, &lock, plan, &mut km)?;
        super::journal(
            dir,
            if target.is_some() { "move" } else { "cleanup" },
            &before,
            &km,
        );
    }
    Ok(kept)
}
