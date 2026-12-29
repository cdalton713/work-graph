use super::lifecycle::{Context, field};
use super::*;
use crate::host::{WorkspaceParent, WorkspaceRequest, for_caller};
use crate::workflow::{Snapshot, display, worktree_title};
use serde_json::json;
use std::collections::HashSet;

pub(super) fn below<'a>(plan: &'a Value, node: &Value) -> Option<&'a Value> {
    let edges = plan["edges"].as_array()?;
    plan["nodes"].as_array()?.iter().find(|n| {
        n["kind"] == "task"
            && n["lane"] == node["lane"]
            && n["phase"] == node["phase"]
            && edges
                .iter()
                .any(|e| e["from"] == node["key"] && e["to"] == n["key"])
    })
}

/// The worktree that a node adds under the coordinator: its spike worktree, or the parent of its lane.
/// Its name is this part after `<slug>-`.
pub(crate) fn under_core(plan: &Value, node: &Value) -> Result<String, String> {
    let phase = display(&node["phase"]);
    if node["kind"] == "spike" {
        return Ok(format!("spike-{}", field(node, "key")?));
    }
    if node["role"] == "sync" {
        return Ok(format!("p{phase}-sync"));
    }
    let lane = field(node, "lane")?;
    Ok(if display(&plan["phases"][0]["key"]) == phase {
        lane.to_owned()
    } else {
        format!("p{phase}-{lane}")
    })
}

/// The number of the nodes below this one in its lane.
fn depth(plan: &Value, node: &Value) -> Result<usize, String> {
    let mut seen = HashSet::new();
    let mut cursor = node;
    while let Some(n) = below(plan, cursor) {
        if !seen.insert(field(n, "key")?) {
            return Err("cycle in lane".into());
        }
        cursor = n;
    }
    Ok(seen.len())
}

/// The worktree directly under the coordinator that holds this node. A first-phase lane `core` has no parent of
/// its own: the coordinator is its parent, so each of its nodes counts.
fn sibling(plan: &Value, node: &Value) -> Result<String, String> {
    let part = under_core(plan, node)?;
    Ok(if part == "core" {
        format!("core-{:02}-{}", depth(plan, node)?, field(node, "key")?)
    } else {
        part
    })
}

type Place = (usize, usize);

fn parse_place(text: &str) -> Option<Place> {
    let (whole, part) = text.split_once('.').unwrap_or((text, "0"));
    Some((whole.parse().ok()?, part.parse().ok()?))
}

/// The number of a worktree under the coordinator: plan order, from `00`. A number that a run row holds never
/// changes. A lane that comes later, before a numbered one, gets a decimal: `00.1`.
fn place(plan: &Value, rows: &Value, part: &str) -> Result<String, String> {
    let mut parts: Vec<(String, Option<Place>)> = Vec::new();
    for node in list(&plan["nodes"])? {
        // A node without a lane (a merge point, an integration task) adds no worktree here.
        let Ok(name) = sibling(plan, node) else {
            continue;
        };
        let saved = rows[field(node, "key")?]["place"]
            .as_str()
            .and_then(parse_place);
        match parts.iter_mut().find(|(other, _)| *other == name) {
            Some((_, place)) => *place = place.or(saved),
            None => parts.push((name, saved)),
        }
    }
    let mut used = parts.iter().filter_map(|p| p.1).collect::<HashSet<_>>();
    let mut last: Option<Place> = None;
    for (i, (name, saved)) in parts.iter().enumerate() {
        let number = saved.unwrap_or_else(|| {
            let mut next = (last.map_or(0, |(whole, _)| whole + 1), 0);
            let later = parts[i + 1..].iter().filter_map(|p| p.1).min();
            if later.is_some_and(|later| later <= next) {
                next = match last {
                    Some((whole, part)) => (whole, part + 1),
                    None => (used.iter().max().map_or(0, |max| max.0 + 1), 0),
                };
            }
            while used.contains(&next) {
                if next.1 > 0 {
                    next.1 += 1;
                } else {
                    next.0 += 1;
                }
            }
            next
        });
        if name == part {
            return Ok(match number {
                (whole, 0) => format!("{whole:02}"),
                (whole, part) => format!("{whole:02}.{part}"),
            });
        }
        used.insert(number);
        last = Some(number);
    }
    Err(format!("{part} is not in the plan"))
}

pub(super) struct Names {
    pub stack: String,
    pub child: String,
    pub branch: String,
    pub parent: String,
    pub lower: String,
    pub target: String,
    pub track: bool,
    pub display: String,
    pub stack_display: String,
    /// The coordinator is the parent of the node's worktree.
    pub in_core: bool,
    /// The number of the worktree under the coordinator; the run row keeps it.
    pub place: String,
}
pub(super) fn names(
    ctx: &Context,
    node: &Value,
    km: &Value,
    snap: &Snapshot,
) -> Result<Names, String> {
    let key = field(node, "key")?;
    let slug = field(&ctx.plan["effort"], "slug")?;
    let prefix = field(ctx.install.config.settings(), "branch_prefix")?;
    let phase = display(&node["phase"]);
    let phases = list(&ctx.plan["phases"])?;
    let target = field(
        phases
            .iter()
            .find(|p| p["key"] == node["phase"])
            .ok_or("missing phase")?,
        "target",
    )?
    .to_owned();
    let spike = node["kind"] == "spike";
    let sync = node["role"] == "sync";
    let hotfix = hotfix(ctx, node);
    let part = under_core(ctx.plan, node)?;
    let km = crate::host::view(km);
    let place = place(ctx.plan, &km["run"]["nodes"], &sibling(ctx.plan, node)?)?;
    let own = format!("{slug}-{part}");
    let core = format!("{slug}-core");
    let stack = if spike { core.clone() } else { own.clone() };
    let index = depth(ctx.plan, node)?;
    let child = if spike {
        own.clone()
    } else if sync {
        format!("{stack}-00-sync")
    } else {
        format!("{stack}-{index:02}-{key}")
    };
    let branch = if sync {
        format!("sync/{slug}-p{phase}")
    } else if hotfix {
        format!("hotfix/{slug}-{key}")
    } else {
        format!("{prefix}{child}")
    };
    let parent = if sync {
        "main"
    } else if hotfix && !crate::local::integration_target(&target) {
        field(ctx.install.config.settings(), "release_branch")?
    } else {
        &target
    };
    let mut parent = parent.to_owned();
    let mut lower = format!("origin/{parent}");
    let row = &km["run"]["nodes"][key];
    if row["branch"].is_string() {
        parent = field(row, "parent")?.into();
        lower = field(row, "lower")?.into();
    } else if !spike
        && !sync
        && !hotfix
        && let Some(n) = below(ctx.plan, node)
    {
        let k = field(n, "key")?;
        match snap.statuses.get(k).map(String::as_str) {
            Some("Canceled") => return Err(format!("{key}: {k} below it in the lane is Canceled")),
            Some("Merged" | "Done") => (),
            _ => {
                parent = km["collab"]
                    .as_object()
                    .and_then(|_| km["nodes"][k]["branch"].as_str())
                    .filter(|s| !s.is_empty())
                    .or(km["run"]["nodes"][k]["branch"].as_str())
                    .ok_or_else(|| format!("{key}: {k} below it has no branch"))?
                    .into();
                lower = parent.clone();
            }
        }
    }
    let effort = field(&ctx.plan["effort"], "name")?;
    let title = |part: &str| worktree_title(effort, part);
    let in_core = stack == core;
    Ok(Names {
        stack_display: title(&format!("{place} {part}")),
        stack,
        child,
        branch: row["branch"].as_str().unwrap_or(&branch).into(),
        parent,
        lower,
        target,
        track: stacked(ctx, node),
        display: if spike {
            title(&format!("{place} spike {key}"))
        } else if sync {
            title("00 sync")
        } else if in_core {
            title(&format!("{place} {key}"))
        } else {
            title(&format!("{index:02} {key}"))
        },
        in_core,
        place,
    })
}

pub(super) fn orca() -> Command {
    Command::new(std::env::var_os("ORCA_CLI_COMMAND").unwrap_or_else(|| "orca".into()))
}
pub(crate) fn request(args: &[&str]) -> Result<Value, String> {
    request_result(args).and_then(|result| {
        if result.is_object() {
            Ok(result)
        } else {
            Err("invalid Orca response".into())
        }
    })
}
pub(crate) fn request_result(args: &[&str]) -> Result<Value, String> {
    let v: Value = serde_json::from_str(&output(orca().args(args).arg("--json"))?)
        .map_err(|e| e.to_string())?;
    v.get("result")
        .cloned()
        .ok_or_else(|| "invalid Orca response".into())
}
pub(super) fn path_for_id(id: &str) -> Result<PathBuf, String> {
    let response = for_caller()
        .list_workspaces(Path::new("."))
        .into_result()
        .map_err(|err| err.to_string())?;
    if !response.complete {
        return Err("orca worktree list is truncated".into());
    }
    let tree = response
        .items
        .iter()
        .map(|tree| &tree.details)
        .find(|tree| tree["id"] == id)
        .ok_or_else(|| format!("no local path for worktree {id}"))?;
    Ok(PathBuf::from(field(tree, "path")?))
}
fn branch(tree: &Value) -> &str {
    let s = tree["branch"].as_str().unwrap_or("");
    s.strip_prefix("refs/heads/").unwrap_or(s)
}
fn repo(tree: &Value) -> Option<&str> {
    tree["repoId"]
        .as_str()
        .or_else(|| tree["id"].as_str()?.split("::").next())
}
pub(crate) fn create(
    name: &str,
    branch: &str,
    parent: &Value,
    base: &str,
    setup: &str,
) -> Result<Value, String> {
    let result = request(&[
        "worktree",
        "create",
        "--name",
        name,
        "--branch",
        branch,
        "--parent-worktree",
        &format!("id:{}", field(parent, "id")?),
        "--base-branch",
        base,
        "--setup",
        setup,
    ])?;
    Ok(result["worktree"].clone())
}
/// Orca can answer a taken name with another branch (`<branch>-2`): check a new worktree before wg names it or puts
/// another one under it.
pub(crate) fn check_created(tree: &Value, wanted: &str, parent: &Value) -> Result<(), String> {
    let found = branch(tree);
    if found != wanted {
        return Err(format!(
            "Orca made {} on {}, not {wanted} (Orca adds a number to a taken name): free the name, then run again",
            tree["path"].as_str().unwrap_or("a worktree"),
            if found.is_empty() { "no branch" } else { found },
        ));
    }
    if repo(tree) != repo(parent) {
        return Err(format!(
            "Orca made the worktree on {wanted} in another repository"
        ));
    }
    if tree
        .get("parentWorktreeId")
        .is_some_and(|id| *id != parent["id"])
    {
        return Err(format!(
            "Orca made the worktree on {wanted} under another parent"
        ));
    }
    Ok(())
}
/// Orca shows a worktree with its name or its branch until wg names it. Any other name is the choice of a person.
pub(crate) fn unnamed(tree: &Value, name: &str, branch: &str) -> bool {
    tree["displayName"]
        .as_str()
        .is_none_or(|shown| shown == name || shown == branch)
}
pub(super) fn metadata(path: &Path, branch: &str) -> Value {
    git(
        path,
        &["cat-file", "-p", &format!("refs/branch-metadata/{branch}")],
    )
    .ok()
    .and_then(|s| serde_json::from_str(&s).ok())
    .unwrap_or(Value::Null)
}
pub(super) fn check(ctx: &Context, path: &Path, n: &Names) -> Result<(), String> {
    let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    if git(path, &common)? != git(ctx.dir, &common)? {
        return Err("worktree belongs to another repository".into());
    }
    if git(path, &["branch", "--show-current"])? != n.branch {
        return Err(format!("worktree is not on {}", n.branch));
    }
    if !git(path, &["status", "--porcelain"])?.is_empty() {
        return Err("the new worktree is not clean".into());
    }
    git(path, &["merge-base", "--is-ancestor", &n.lower, "HEAD"])
        .map_err(|_| format!("HEAD does not contain {}", n.lower))?;
    Ok(())
}
pub(super) fn tracked(path: &Path, n: &Names) -> bool {
    !n.track || metadata(path, &n.branch)["parentBranchName"] == n.parent
}
/// Track the branch of a worktree on its stax parent, when it is not tracked there yet.
pub(crate) fn track(path: &Path, branch: &str, parent: &str) -> Result<(), String> {
    let done = || metadata(path, branch)["parentBranchName"] == parent;
    if done() {
        return Ok(());
    }
    output(
        Command::new("st")
            .current_dir(path)
            .args(["branch", "track", "--parent", parent]),
    )?;
    if !done() {
        return Err("stax did not track the branch on its parent".into());
    }
    Ok(())
}
/// Whether stax tracks the branch of this node: not for a spike, a sync, or a hotfix.
pub(crate) fn stacked(ctx: &Context, node: &Value) -> bool {
    node["kind"] != "spike" && node["role"] != "sync" && !hotfix(ctx, node)
}
fn hotfix(ctx: &Context, node: &Value) -> bool {
    node["role"] == "hotfix" && ctx.plan["effort"]["stacked_hotfix"] != true
}
pub(crate) fn fetch_shared_parent(dir: &Path, branch: &str) -> Result<(), String> {
    let reference = format!("refs/heads/{branch}");
    git(dir, &["check-ref-format", &reference])?;
    if git(dir, &["show-ref", "--verify", "--quiet", &reference]).is_ok() {
        return Ok(());
    }
    let remote = format!("refs/remotes/origin/{branch}");
    git(
        dir,
        &[
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "origin",
            &format!("{reference}:{remote}"),
        ],
    )?;
    git(dir, &["branch", "--track", "--", branch, &remote])?;
    Ok(())
}

pub(super) fn prepare(ctx: &Context, k: &str, n: &Names) -> Result<(), String> {
    let host = for_caller();
    let found = host
        .list_workspaces(ctx.dir)
        .into_result()
        .map_err(|err| err.to_string())?;
    if !found.complete {
        return Err("orca worktree list is truncated".into());
    }
    let trees = found
        .items
        .into_iter()
        .map(|tree| tree.details)
        .collect::<Vec<_>>();
    let dir = ctx.dir.canonicalize().map_err(|e| e.to_string())?;
    let core = trees
        .iter()
        .find(|t| {
            t["path"]
                .as_str()
                .is_some_and(|s| Path::new(s).canonicalize().is_ok_and(|p| p == dir))
        })
        .ok_or("coordinator is not an Orca worktree")?;
    let find = |b: &str| {
        trees
            .iter()
            .find(|t| repo(t) == repo(core) && branch(t) == b)
    };
    let child = find(&n.branch);
    let parent = if n.in_core {
        core.clone()
    } else {
        let lane = format!(
            "{}{}",
            field(ctx.install.config.settings(), "branch_prefix")?,
            n.stack
        );
        let tree = if let Some(tree) = find(&lane) {
            if tree["parentWorktreeId"] != core["id"] {
                return Err("lane worktree has the wrong parent".into());
            }
            tree.clone()
        } else {
            if child.is_some() {
                return Err("the child worktree has no lane parent".into());
            }
            let base = if n.lower.starts_with("origin/") {
                n.lower.clone()
            } else {
                format!("origin/{}", n.target)
            };
            let made = host
                .create_workspace(&WorkspaceRequest {
                    name: &n.stack,
                    branch: &lane,
                    parent: WorkspaceParent::Child(core),
                    base: &base,
                    setup: "skip",
                })
                .into_result()
                .map_err(|err| err.to_string())?
                .details;
            check_created(&made, &lane, core)?;
            made
        };
        // A call that stopped after the create left the name that Orca gives.
        if unnamed(&tree, &n.stack, &lane) {
            host.name_workspace(field(&tree, "id")?, &n.stack_display)
                .into_result()
                .map_err(|err| err.to_string())?;
        }
        tree
    };
    let tree = if let Some(tree) = child {
        if tree["parentWorktreeId"] != parent["id"] {
            return Err("child worktree has the wrong parent".into());
        }
        tree.clone()
    } else {
        let made = host
            .create_workspace(&WorkspaceRequest {
                name: &n.child,
                branch: &n.branch,
                parent: WorkspaceParent::Child(&parent),
                base: &n.lower,
                setup: "run",
            })
            .into_result()
            .map_err(|err| err.to_string())?
            .details;
        check_created(&made, &n.branch, &parent)?;
        made
    };
    let path = Path::new(field(&tree, "path")?)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    check(ctx, &path, n)?;
    let id = field(&tree, "id")?;
    ctx.change(k, "dispatch", |r| {
        r["worktree"] = id.into();
        r["path"] = json!(path);
        r["step"] = "track".into();
        Ok(())
    })?;
    if unnamed(&tree, &n.child, &n.branch) {
        host.name_workspace(id, &n.display)
            .into_result()
            .map_err(|err| err.to_string())?;
    }
    if n.track {
        track(&path, &n.branch, &n.parent)?;
    }
    Ok(())
}

pub(super) fn prepare_hosted(ctx: &Context, key: &str, names: &Names) -> Result<(), String> {
    let host = for_caller();
    let inventory = host
        .list_workspaces(ctx.dir)
        .into_result()
        .map_err(|e| e.to_string())?;
    if !inventory.complete {
        return Err(format!("{} worktree inventory is incomplete", host.name()));
    }
    let dir = ctx.dir.canonicalize().map_err(|e| e.to_string())?;
    let core = inventory
        .items
        .iter()
        .find(|tree| {
            tree.local_path
                .as_ref()
                .is_some_and(|path| path.canonicalize().is_ok_and(|path| path == dir))
        })
        .ok_or_else(|| format!("coordinator is not in a {} worktree", host.name()))?;
    let find = |name: &str| {
        inventory
            .items
            .iter()
            .find(|tree| {
                repo(&tree.details) == repo(&core.details) && branch(&tree.details) == name
            })
            .map(|tree| tree.details.clone())
    };
    let tree = if let Some(child) = find(&names.branch) {
        child
    } else {
        let parent = if names.in_core {
            core.details.clone()
        } else {
            let lane = format!(
                "{}{}",
                field(ctx.install.config.settings(), "branch_prefix")?,
                names.stack
            );
            if let Some(tree) = find(&lane) {
                tree
            } else {
                let upstream = format!("origin/{}", names.target);
                let base = if names.lower.starts_with("origin/") {
                    &names.lower
                } else {
                    &upstream
                };
                host.create_workspace(&WorkspaceRequest {
                    name: &names.stack,
                    branch: &lane,
                    parent: WorkspaceParent::Child(&core.details),
                    base,
                    setup: "skip",
                })
                .into_result()
                .map_err(|e| e.to_string())?
                .details
            }
        };
        host.create_workspace(&WorkspaceRequest {
            name: &names.child,
            branch: &names.branch,
            parent: WorkspaceParent::Child(&parent),
            base: &names.lower,
            setup: "skip",
        })
        .into_result()
        .map_err(|e| e.to_string())?
        .details
    };
    let path = Path::new(field(&tree, "path")?)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    check(ctx, &path, names)?;
    if names.track {
        track(&path, &names.branch, &names.parent)?;
    }
    ctx.change(key, "dispatch", |row| {
        row["worktree"] = tree["id"].clone();
        row["path"] = json!(path);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // The same cases as `test_a_number_under_the_coordinator_counts_its_children_and_never_changes` in test_wg.py.
    #[test]
    fn places_under_the_coordinator() {
        for (name, plan_nodes, edges, saved, places) in [
            (
                "plan order",
                "one:a one:b spike:x two:c",
                "b>a",
                "",
                "00 00 01 02",
            ),
            (
                "each node of a lane core is a child of the coordinator",
                "core:a core:b two:c",
                "b>a",
                "",
                "00 01 02",
            ),
            (
                "a spike key can look like a lane name",
                "local:a spike:ex-local",
                "",
                "",
                "00 01",
            ),
            (
                "a lane before a numbered lane",
                "one:a mid:m two:c three:d",
                "",
                "a=00 c=01",
                "00 00.1 01 02",
            ),
            (
                "a second lane at the same place",
                "one:a mid:m new:n two:c",
                "",
                "m=00.1 c=01",
                "00 00.1 00.2 01",
            ),
            (
                "a lane before the first lane",
                "new:n one:a two:c",
                "",
                "a=00 c=01",
                "02 00 01",
            ),
            (
                "a lane that left the plan",
                "one:a three:d four:e",
                "",
                "a=00 d=02",
                "00 02 03",
            ),
            (
                "one saved number holds for the lane",
                "one:a one:b two:c",
                "b>a",
                "b=04",
                "04 04 05",
            ),
        ] {
            let nodes = plan_nodes
                .split(' ')
                .map(|text| match text.split_once(':').unwrap() {
                    ("spike", key) => json!({"key":key,"kind":"spike","phase":"1"}),
                    (lane, key) => json!({"key":key,"kind":"task","phase":"1","lane":lane}),
                })
                .collect::<Vec<_>>();
            let edges = edges
                .split_whitespace()
                .map(|text| text.split_once('>').unwrap())
                .map(|(from, to)| json!({"from":from,"to":to}))
                .collect::<Vec<_>>();
            let mut rows = json!({});
            for (key, place) in saved
                .split_whitespace()
                .map(|text| text.split_once('=').unwrap())
            {
                rows[key]["place"] = place.into();
            }
            let plan = json!({"nodes":nodes,"edges":edges,"phases":[{"key":"1"}]});
            let found = nodes
                .iter()
                .map(|node| place(&plan, &rows, &sibling(&plan, node).unwrap()).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(found.join(" "), places, "{name}");
        }
    }
}
