use super::*;

/// The result is false when the repository has no setup script.
pub(in crate::host::herdr) fn run(path: &Path, name: &str) -> Result<bool> {
    let config = match fs::read_to_string(path.join("orca.yaml")) {
        Ok(config) => config,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(Error::Refused(format!(
                "setup step: cannot read orca.yaml: {error}"
            )));
        }
    };
    let Some(script) = setup_script(&config).map_err(|error| {
        Error::Refused(format!(
            "setup step: cannot read scripts.setup in orca.yaml: {error}"
        ))
    })?
    else {
        return Ok(false);
    };
    let logs = machine::home()
        .map_err(Error::unavailable)?
        .join(".local/state/work-graph/setup");
    fs::create_dir_all(&logs).map_err(Error::unavailable)?;
    let log = tempfile::Builder::new()
        .prefix(&format!("{name}-"))
        .suffix(".log")
        .tempfile_in(logs)
        .map_err(Error::unavailable)?;
    let log_path = log.path().display().to_string();
    let (log, _) = log.keep().map_err(Error::unavailable)?;
    let refused = |detail: &str| Error::Refused(format!("setup step: {detail}; log {log_path}"));
    let mut child = Command::new("/bin/sh")
        .args(["-c", &script])
        .current_dir(path)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(Error::unavailable)?)
        .stderr(log)
        .spawn()
        .map_err(|error| refused(&error.to_string()))?;
    let deadline = Instant::now() + Duration::from_secs(15 * 60);
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| refused(&error.to_string()))?
        {
            return if status.success() {
                Ok(true)
            } else {
                Err(refused(&status.to_string()))
            };
        }
        if Instant::now() >= deadline {
            let group = format!("-{}", child.id());
            let _ = Command::new("/bin/kill")
                .args(["-KILL", "--", &group])
                .status();
            let _ = child.kill();
            let _ = child.wait();
            return Err(refused("script exceeded 15 minutes"));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

// Read the setup scalar in a block mapping. Reject YAML forms that could change
// which command is run. Other configuration keys are left to Orca.
fn setup_script(config: &str) -> std::result::Result<Option<String>, &'static str> {
    let lines: Vec<_> = config.lines().collect();
    let meaningful = |line: &str| !line.trim().is_empty() && !line.trim_start().starts_with('#');
    let indent = |line: &str| line.len() - line.trim_start_matches(' ').len();
    let mut scripts_seen = false;
    let mut script = None;
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        index += 1;
        if !meaningful(line) || indent(line) != 0 {
            continue;
        }
        if line.starts_with(['{', '[', '\t']) || line.starts_with("<<:") {
            return Err("unsupported document mapping");
        }
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        if !matches!(key.trim(), "scripts" | "\"scripts\"" | "'scripts'") {
            continue;
        }
        if scripts_seen {
            return Err("duplicate scripts mapping");
        }
        scripts_seen = true;
        let rest = rest.trim();
        if !rest.is_empty() && !rest.starts_with('#') {
            return Err("scripts must be a block mapping");
        }
        let mut child_indent = None;
        while index < lines.len() {
            let child = lines[index];
            if !meaningful(child) {
                index += 1;
                continue;
            }
            let width = indent(child);
            if width == 0 {
                break;
            }
            index += 1;
            let expected = *child_indent.get_or_insert(width);
            if width > expected {
                continue;
            }
            if width != expected || child[width..].starts_with('\t') {
                return Err("invalid scripts indentation");
            }
            let (key, value) = child
                .trim()
                .split_once(':')
                .ok_or("invalid script mapping")?;
            if key.trim() == "<<" {
                return Err("scripts merge keys are unsupported");
            }
            if !matches!(key.trim(), "setup" | "\"setup\"" | "'setup'") {
                continue;
            }
            if script.is_some() {
                return Err("duplicate setup command");
            }
            let value = value.trim();
            if matches!(value, "|" | "|-") {
                let mut body = Vec::new();
                let mut block_indent = None;
                while index < lines.len() {
                    let line = lines[index];
                    if line.trim().is_empty() {
                        body.push("");
                        index += 1;
                        continue;
                    }
                    let width = indent(line);
                    if width <= expected {
                        break;
                    }
                    let width = *block_indent.get_or_insert(width);
                    body.push(
                        line.get(width..)
                            .filter(|_| indent(line) >= width)
                            .ok_or("invalid setup block indentation")?,
                    );
                    index += 1;
                }
                let body = body.join("\n");
                let mut command = body.trim_end_matches('\n').to_owned();
                if value == "|"
                    && (index < lines.len() || config.ends_with('\n'))
                    && !command.is_empty()
                {
                    command.push('\n');
                }
                script = Some(command);
            } else {
                script = Some(inline_script(value)?);
                if lines[index..]
                    .iter()
                    .find(|line| meaningful(line))
                    .is_some_and(|line| indent(line) > expected)
                {
                    return Err("multiline setup commands must use a literal block");
                }
            }
        }
    }
    Ok(script.filter(|value| !value.trim().is_empty()))
}

fn inline_script(value: &str) -> std::result::Result<String, &'static str> {
    if value.starts_with('"') {
        return serde_json::from_str(value).map_err(|_| "invalid double-quoted setup command");
    }
    if value.starts_with('\'') {
        let inner = value
            .strip_prefix('\'')
            .and_then(|value| value.strip_suffix('\''))
            .ok_or("invalid single-quoted setup command")?;
        let unescaped = inner.replace("''", "'");
        if unescaped.replace('\'', "''") != inner {
            return Err("invalid single-quoted setup command");
        }
        return Ok(unescaped);
    }
    if value.is_empty()
        || value.starts_with(['[', '{', '>', '|', '*', '&', '!', '?', ':', '#', '@', '`'])
        || matches!(value, "null" | "~" | "true" | "false")
    {
        return Err("setup must be a shell command string");
    }
    let scalar = value
        .split_once(" #")
        .map_or(value, |(scalar, _)| scalar.trim_end());
    if scalar.contains(": ") || scalar.ends_with(':') {
        return Err("quote setup commands containing a YAML mapping separator");
    }
    Ok(scalar.into())
}

#[cfg(test)]
mod tests {
    use super::setup_script;

    #[test]
    fn setup_reader_accepts_supported_shell_scalars() {
        for (source, expected) in [
            ("scripts:\n  setup: pnpm install\n", Some("pnpm install")),
            (
                "scripts:\n  setup: \"echo a\\necho b\"\n",
                Some("echo a\necho b"),
            ),
            (
                "scripts:\n  setup: 'echo ''hello'''\n",
                Some("echo 'hello'"),
            ),
            (
                "scripts:\n  setup: |\n    echo a\n    echo b\n\n",
                Some("echo a\necho b\n"),
            ),
            (
                "scripts:\n  setup: |-\n    echo a\n    echo b\n\n",
                Some("echo a\necho b"),
            ),
            (
                "scripts:\n  setup: echo fixture#tag   # setup note\n",
                Some("echo fixture#tag"),
            ),
            (
                "scripts:\n  clean: echo clean\n  setup: echo setup\n  check: echo check\n",
                Some("echo setup"),
            ),
            ("scripts:\n  clean: echo clean\n", None),
        ] {
            assert_eq!(
                setup_script(source).unwrap().as_deref(),
                expected,
                "{source:?}"
            );
        }
    }

    #[test]
    fn setup_reader_refuses_unsupported_yaml() {
        for source in [
            "scripts:\n  setup: echo a\n  setup: echo b\n",
            "scripts: {setup: echo a}\n",
            "{scripts: {setup: echo a}}\n",
            "scripts:\n  setup: [echo, a]\n",
            "scripts:\n  <<: *shared\n  setup: echo a\n",
            "scripts:\n  setup: >\n    echo a\n    echo b\n",
            "scripts:\n\tsetup: echo a\n",
            "scripts:\n  \tsetup: echo a\n",
        ] {
            assert!(setup_script(source).is_err(), "{source:?}");
        }
    }
}
