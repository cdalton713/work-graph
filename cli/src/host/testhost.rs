use super::*;

struct TestHost;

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
}
