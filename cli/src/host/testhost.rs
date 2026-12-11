use super::*;

struct TestHost;

fn log_agent(action: &str, binding: &Value) -> io::Result<()> {
    let Some(path) = env::var_os("WG_TEST_HOST_LOG") else {
        return Ok(());
    };
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(
        log,
        "{}",
        serde_json::json!([action, binding["agent_name"]])
    )
}

pub(super) const ENTRY: HostEntry = HostEntry {
    name: "testhost",
    detect: || env::var_os("WG_TEST_HOST").is_some_and(|value| value == "1"),
    host: &TestHost,
    row_binding: |row| row["binding"].as_object().map(|_| row["binding"].clone()),
    agent_kind: shared_agent_kind,
    skill_reference: "",
};

impl Host for TestHost {
    fn name(&self) -> &'static str {
        ENTRY.name
    }

    fn agents(&self, _scope: Scope) -> Outcome<Inventory<Value>> {
        Outcome::Done(Inventory {
            complete: true,
            items: Vec::new(),
        })
    }

    fn list_workspaces(&self, _repo: &Path) -> Outcome<Inventory<Workspace>> {
        let details: Vec<Value> = match env::var("WG_TEST_WORKSPACES") {
            Ok(value) => match serde_json::from_str(&value) {
                Ok(details) => details,
                Err(error) => return Outcome::Unavailable(error.into()),
            },
            Err(_) => Vec::new(),
        };
        Outcome::Done(Inventory {
            complete: true,
            items: details
                .into_iter()
                .map(|details| Workspace {
                    local_path: details["path"].as_str().map(PathBuf::from),
                    details,
                })
                .collect(),
        })
    }

    fn agent_name(&self, _role: &str, _seed: &str) -> String {
        format!("wg-{}", super::mailbox::random_id())
    }

    fn start_agent(&self, request: &Value) -> Outcome<Value> {
        use super::mailbox::{Kind, Mailbox};
        let Some(path) = request["path"].as_str() else {
            return Outcome::Refused("missing path".into());
        };
        let id = request["agent_name"].as_str().unwrap_or("");
        let message = Mailbox::at(Path::new(path)).received(id);
        if !message.is_ok_and(|job| job.kind == Kind::Job) {
            return Outcome::Refused("job was not staged before start".into());
        }
        if let Err(error) = log_agent("start", request) {
            return Outcome::Unavailable(error.into());
        }
        Outcome::Done(serde_json::json!({
            "agent_name":id, "workspace":request["workspace"], "first_prompt":request["prompt"]
        }))
    }

    fn stop_worker(&self, binding: &Value) -> Outcome<()> {
        match log_agent("stop", binding) {
            Ok(()) => Outcome::Done(()),
            Err(error) => Outcome::Unavailable(error.into()),
        }
    }
}
