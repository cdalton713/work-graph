use std::{fs, path::Path, process::Command};

const WG: &str = env!("CARGO_BIN_EXE_wg");

#[test]
fn plan_review_command_routes_and_owns_its_run_fields() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let folder = dir.join(".wg");
    fs::create_dir(&folder).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/cli-parity/fixture/.wg");
    for name in ["plan.json", "keymap.json"] {
        fs::copy(fixture.join(name), folder.join(name)).unwrap();
    }
    let help = Command::new(WG)
        .args(["plan-review", dir.to_str().unwrap(), "start", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("graph, readiness"));
    for field in [
        "graph_seen",
        "readiness_description",
        "graph_review_scope",
        "plan_finding_example",
    ] {
        let refusal = Command::new(WG)
            .env("WG_CONFIG", dir.join("absent-config.json"))
            .args([
                "run",
                "set",
                dir.to_str().unwrap(),
                "@effort",
                &format!("{field}=value"),
            ])
            .output()
            .unwrap();
        assert_eq!(refusal.status.code(), Some(1));
        assert!(
            [&refusal.stdout, &refusal.stderr]
                .iter()
                .any(|stream| String::from_utf8_lossy(stream)
                    .contains(&format!("{field} is owned by wg plan-review"))),
            "{refusal:?}"
        );
    }
}
