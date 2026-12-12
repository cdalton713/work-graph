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
    // Remote paths are resolved on the machine that owns the worktree.
    let canonical = if ssh_alias.is_none() {
        path.canonicalize().ok()
    } else {
        None
    };
    let path = canonical.as_deref().unwrap_or(path);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn arguments_use_canonical_paths_or_fall_back_to_missing_paths() {
        const FIXTURE: &str = "WG_TRUST_FIXTURE_DIR";
        let Some(root) = env::var_os(FIXTURE).map(PathBuf::from) else {
            // Isolate the Claude config from the user's files and other tests.
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let output = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "host::fill::trust::tests::arguments_use_canonical_paths_or_fall_back_to_missing_paths",
                    "--nocapture",
                ])
                .env_clear()
                .env("HOME", &root)
                .env("CLAUDE_CONFIG_DIR", &root)
                .env(FIXTURE, &root)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed; 0 failed"),
                "{}\n{}",
                stdout,
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };

        let canonical = root.join("worktree");
        let link = root.join("worktree link");
        let missing = root.join("missing worktree");
        fs::create_dir(&canonical).unwrap();
        symlink(&canonical, &link).unwrap();

        for (input, expected) in [(&link, &canonical), (&missing, &missing)] {
            let key = format!(
                r#"projects={{{}={{trust_level="trusted"}}}}"#,
                json!(expected)
            );
            assert_eq!(arguments("codex", input, None).unwrap(), ["-c", &key]);
            assert!(arguments("claude", input, None).unwrap().is_empty());
        }

        let config: Value =
            serde_json::from_slice(&fs::read(root.join(".claude.json")).unwrap()).unwrap();
        assert_eq!(
            config["projects"],
            json!({
                canonical.to_str().unwrap(): {"hasTrustDialogAccepted": true},
                missing.to_str().unwrap(): {"hasTrustDialogAccepted": true}
            })
        );
    }
}
