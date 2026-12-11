#![cfg(feature = "testhost")]

use wg::host::{HOSTS, Outcome, Scope, for_row};

#[test]
fn test_host_is_selectable_and_returns_an_empty_complete_inventory() {
    assert!(HOSTS.iter().any(|entry| entry.name == "testhost"));
    let host = for_row(&serde_json::json!({"host": "testhost"})).unwrap();
    assert_eq!(host.name(), "testhost");
    let Outcome::Done(agents) = host.agents(Scope::Local) else {
        panic!("test host did not return agents");
    };
    assert!(agents.complete);
    assert!(agents.items.is_empty());
}

#[test]
fn legacy_rows_select_orca_and_unknown_hosts_are_rejected() {
    assert_eq!(for_row(&serde_json::json!({})).unwrap().name(), "orca");
    assert!(for_row(&serde_json::json!({"host": "unknown"})).is_none());
}
