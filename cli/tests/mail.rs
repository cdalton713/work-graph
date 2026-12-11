use serde_json::json;
use std::{fs, process::Command};

#[test]
fn first_read_accepts_the_job_once_from_a_subdirectory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let worker = root.join("worker");
    let plan = root.join("plan");
    let folder = worker.join(".wg");
    let inbox = folder.join("mail/in");
    let subdir = worker.join("src");
    fs::create_dir_all(&inbox).unwrap();
    fs::create_dir_all(&subdir).unwrap();
    let dispatch = "wg-0123456789ab";
    let spec = folder.join("specs/task.md");
    fs::create_dir_all(spec.parent().unwrap()).unwrap();
    fs::write(&spec, "Implement the task.").unwrap();
    fs::write(
        folder.join("worker.json"),
        json!({"version":1,"host":"herdr","effort":plan,"node":"task","dispatch":dispatch,"job":null})
            .to_string(),
    )
    .unwrap();
    fs::write(
        inbox.join(format!("{dispatch}.json")),
        json!({
            "id":dispatch,"type":"job","from":"coordinator","to":dispatch,
            "dispatch":dispatch,"in_reply_to":null,"created_at":"2026-01-01T00:00:00Z",
            "body":{"protocol":1,"job":dispatch,"dispatch":dispatch,"spec":spec}
        })
        .to_string(),
    )
    .unwrap();
    let read = || {
        Command::new(env!("CARGO_BIN_EXE_wg"))
            .args(["mail", "read"])
            .env_remove("HERDR_ENV")
            .current_dir(&subdir)
            .output()
            .unwrap()
    };
    let output = read();
    assert!(output.status.success(), "{:?}", output);
    assert!(String::from_utf8_lossy(&output.stdout).contains(spec.to_str().unwrap()));
    let again = read();
    assert!(again.status.success());
    assert!(!String::from_utf8_lossy(&again.stdout).contains(spec.to_str().unwrap()));
    let messages = fs::read_dir(folder.join("mail/out")).unwrap().count();
    assert_eq!(messages, 2);
}
