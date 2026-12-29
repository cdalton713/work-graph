//! Does a tool call run `wg next`? Only a command that the agent ran counts, not a text that names it.
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// A command in the script that Codex gives its `exec` tool: `exec_command({cmd: "…"})`.
static SCRIPTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?s)\b(?:cmd|command)["']?\s*:\s*(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|`((?:[^`\\]|\\.)*)`)"#,
    )
    .unwrap()
});
/// A word before the command itself: an assignment, or an option or a time of one of `BEFORE`.
static SKIPPED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[A-Za-z_][A-Za-z0-9_]*=|-|[0-9]+[smhd]?$)").unwrap());
const BEFORE: [&str; 17] = [
    "if", "then", "elif", "else", "do", "while", "until", "!", "{", "time", "command", "exec",
    "nohup", "env", "timeout", "python", "python3",
];
const SHELLS: [&str; 3] = ["sh", "bash", "zsh"];

/// The commands of a shell script, each as its words. Quotes stay together, and a here-document is no command.
fn commands(script: &str) -> Vec<Vec<String>> {
    let text: Vec<char> = script.chars().collect();
    let mut out = vec![vec![]];
    let mut word: Option<String> = None;
    let mut document = false;
    let mut documents: Vec<String> = vec![];
    let mut i = 0;
    // The end of the script ends the last word too.
    while i <= text.len() {
        let c = text.get(i).copied().unwrap_or('\n');
        i += 1;
        match c {
            '\\' => {
                if let Some(next) = text.get(i).filter(|n| **n != '\n') {
                    word.get_or_insert_default().push(*next);
                }
                i += 1;
            }
            '\'' | '"' => {
                let word = word.get_or_insert_default();
                while let Some(&q) = text.get(i).filter(|q| **q != c) {
                    let escaped = c == '"' && q == '\\' && i + 1 < text.len();
                    i += usize::from(escaped);
                    word.push(text[i]);
                    i += 1;
                }
                i += 1;
            }
            '#' if word.is_none() => {
                while text.get(i).is_some_and(|c| *c != '\n') {
                    i += 1;
                }
            }
            c if c.is_whitespace() || ";&|()<>".contains(c) => {
                if let Some(word) = word.take() {
                    if std::mem::take(&mut document) {
                        documents.push(word);
                    } else {
                        out.last_mut().unwrap().push(word);
                    }
                }
                if c == '<' && text.get(i) == Some(&'<') {
                    i += 1;
                    if text.get(i) == Some(&'<') {
                        i += 1;
                    } else {
                        document = true;
                        i += usize::from(text.get(i) == Some(&'-'));
                    }
                } else if "\n;&|()".contains(c) {
                    out.push(vec![]);
                }
                if c == '\n' {
                    for end in documents.drain(..) {
                        while i < text.len() {
                            let line: String =
                                text[i..].iter().take_while(|c| **c != '\n').collect();
                            i += line.chars().count() + 1;
                            if line.trim_start_matches('\t') == end {
                                break;
                            }
                        }
                    }
                }
            }
            c => word.get_or_insert_default().push(c),
        }
    }
    out
}

fn command_runs(words: &[String]) -> bool {
    let name = |word: &str| word.rsplit('/').next().unwrap_or_default().to_owned();
    let mut words = words
        .iter()
        .skip_while(|w| SKIPPED.is_match(w) || BEFORE.contains(&name(w).as_str()));
    let Some(program) = words.next().map(|w| name(w)) else {
        return false;
    };
    if SHELLS.contains(&program.as_str()) {
        // `bash -lc '<script>'`
        return words
            .find(|w| !w.starts_with('-') || w.contains('c'))
            .is_some_and(|w| w.starts_with('-'))
            && words.next().is_some_and(|script| script_runs(script));
    }
    matches!(program.as_str(), "wg" | "wg.py") && words.next().is_some_and(|w| w == "next")
}

fn script_runs(script: &str) -> bool {
    commands(script).iter().any(|words| command_runs(words))
}

/// A command as a tool gets it: a shell script, or a list of arguments.
fn runs(command: &Value) -> bool {
    match command {
        Value::String(script) => script_runs(script),
        Value::Array(words) => {
            let words: Vec<_> = words
                .iter()
                .filter_map(|w| w.as_str().map(str::to_owned))
                .collect();
            command_runs(&words)
        }
        _ => false,
    }
}

/// Did this tool call of Claude Code run `wg next`?
pub(super) fn claude(tool: &Value) -> bool {
    tool["name"] == "Bash" && runs(&tool["input"]["command"])
}

/// Did this tool call of Codex run `wg next`?
pub(super) fn codex(call: &Value) -> bool {
    match call["type"].as_str() {
        Some("local_shell_call") => runs(&call["action"]["command"]),
        Some("function_call")
            if matches!(
                call["name"].as_str(),
                Some("shell" | "shell_command" | "exec_command" | "container.exec")
            ) =>
        {
            call["arguments"]
                .as_str()
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .is_some_and(|args| runs(&args["cmd"]) || runs(&args["command"]))
        }
        Some("custom_tool_call") if call["name"] == "exec" => SCRIPTED
            .captures_iter(call["input"].as_str().unwrap_or_default())
            .any(|found| {
                let text = found.iter().skip(1).flatten().next().unwrap().as_str();
                let mut script = String::new();
                let mut chars = text.chars();
                while let Some(c) = chars.next() {
                    script.push(match (c, if c == '\\' { chars.next() } else { None }) {
                        (_, Some('n')) => '\n',
                        (_, Some('t')) => '\t',
                        (_, Some(escaped)) => escaped,
                        (c, None) => c,
                    });
                }
                script_runs(&script)
            }),
        _ => false,
    }
}
