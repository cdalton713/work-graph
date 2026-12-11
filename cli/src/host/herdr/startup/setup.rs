use super::*;

pub(super) fn run(path: &Path, name: &str) -> Result<()> {
    let config = match fs::read_to_string(path.join("orca.yaml")) {
        Ok(config) => config,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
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
        return Ok(());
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
                Ok(())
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
                script = Some(body.join("\n"));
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
        || value.starts_with([
            '[', '{', '>', '|', '*', '&', '!', '?', ':', '#', '>', '@', '`',
        ])
        || matches!(value, "null" | "~" | "true" | "false")
    {
        return Err("setup must be a shell command string");
    }
    let scalar = value.split_once(" #").map_or(value, |(scalar, _)| scalar);
    if scalar.contains(": ") || scalar.ends_with(':') {
        return Err("quote setup commands containing a YAML mapping separator");
    }
    Ok(scalar.into())
}
