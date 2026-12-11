//! Scope a launch's trust to its exact worktree.

use crate::automation::machine;
use serde_json::{Value, json};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub(in crate::host) fn arguments(
    kind: &str,
    path: &Path,
    ssh_alias: Option<&str>,
) -> Result<Vec<String>, String> {
    match kind {
        "claude" => {
            if let Some(alias) = ssh_alias {
                let path = path.to_str().ok_or("invalid remote trust path")?;
                let remote = format!(
                    "wg host trust --agent claude --path {}",
                    machine::quote(path)
                );
                machine::output(
                    Command::new("ssh").args(["--", alias, &remote]),
                    Duration::from_secs(15),
                )
                .map_err(|error| format!("remote Claude trust failed: {error}"))?;
            } else {
                let config_dir = env::var_os("CLAUDE_CONFIG_DIR")
                    .filter(|dir| !dir.is_empty())
                    .map(PathBuf::from)
                    .map_or_else(machine::home, Ok)
                    .map_err(|error| error.to_string())?;
                trust_claude(&config_dir.join(".claude.json"), path)
                    .map_err(|error| format!("cannot trust worktree in Claude config: {error}"))?;
            }
            Ok(Vec::new())
        }
        "codex" => {
            let path = path.to_str().ok_or("invalid Codex trust path")?;
            let key = toml::Value::String(path.into());
            Ok(vec![
                "-c".into(),
                format!(r#"projects={{{key}={{trust_level="trusted"}}}}"#),
            ])
        }
        _ => Err(format!("no trust rule for agent {kind}")),
    }
}

pub(in crate::host) fn codex_git_access(
    path: &Path,
    ssh_alias: Option<&str>,
) -> Result<Option<[String; 2]>, String> {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let mut command = if let Some(alias) = ssh_alias {
        let cwd = path.to_str().ok_or("invalid remote Git path")?;
        let remote = format!("LC_ALL=C git -C {} {}", machine::quote(cwd), args.join(" "));
        let mut ssh = Command::new("ssh");
        ssh.args(["--", alias, &remote]);
        ssh
    } else {
        let mut git = Command::new("git");
        git.current_dir(path)
            .env("LC_ALL", "C")
            .env_remove("GIT_DIR")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_WORK_TREE")
            .args(args);
        git
    };
    let output = machine::capture(&mut command, Duration::from_secs(15))
        .map_err(|error| format!("cannot find the Git common directory: {error}"))?;
    if !output.status.success() {
        let error = machine::process_error(&output);
        if output.status.code() == Some(128)
            && error.starts_with("fatal: not a git repository (or any ")
        {
            return Ok(None);
        }
        return Err(format!("cannot find the Git common directory: {error}"));
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|error| format!("invalid Git common directory: {error}"))?;
    let common = stdout.trim_end_matches('\n');
    if !Path::new(common).is_absolute() {
        return Err("Git common directory must be an absolute path".into());
    }
    Ok(Some(["--add-dir".into(), common.into()]))
}

fn trust_claude(config: &Path, path: &Path) -> machine::Result<()> {
    let path = path.to_str().ok_or("invalid Claude trust path")?;
    let lock = machine::state_lock(config)?;
    lock.lock()?;
    let mut doc = match fs::read(config) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => json!({}),
        Err(error) => return Err(error.into()),
    };
    let doc_fields = doc
        .as_object_mut()
        .ok_or("Claude config must be an object")?;
    let projects = doc_fields
        .entry("projects")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("Claude config projects must be an object")?;
    let project = projects
        .entry(path)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("Claude config project must be an object")?;
    if project.get("hasTrustDialogAccepted") == Some(&Value::Bool(true)) {
        return Ok(());
    }
    project.insert("hasTrustDialogAccepted".into(), Value::Bool(true));
    machine::save_state(config, &doc)
}
