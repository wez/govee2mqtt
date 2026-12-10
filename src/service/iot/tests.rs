//! Tests for the one-click transaction refresh in iot.rs
use super::{new_transaction, refresh_transactions};
use serde_json::json;
use std::collections::HashSet;

fn number(transaction: &str) -> u64 {
    transaction
        .strip_prefix("v_")
        .expect("v_ prefix")
        .parse()
        .expect("numeric transaction")
}

#[test]
fn new_transaction_is_v_prefixed_and_increasing() {
    let mut prev = number(&new_transaction());
    for _ in 0..10_000 {
        let next = number(&new_transaction());
        assert!(next > prev, "{next} should be > {prev}");
        prev = next;
    }
}

#[test]
fn new_transaction_is_unique_across_threads() {
    let handles: Vec<_> = (0..8)
        .map(|_| std::thread::spawn(|| (0..2_000).map(|_| new_transaction()).collect::<Vec<_>>()))
        .collect();
    let mut seen = HashSet::new();
    for h in handles {
        for t in h.join().unwrap() {
            assert!(seen.insert(t.clone()), "duplicate transaction {t}");
        }
    }
    assert_eq!(seen.len(), 8 * 2_000);
}

#[test]
fn refresh_replaces_stale_transaction() {
    // The shape of a stored one-click iotMsg
    let stale = "u_1000000000000000";
    let mut msg = json!({"msg": {
        "accountTopic": "GA/REDACTED",
        "cmd": "turn",
        "data": {"open": true, "val": 1},
        "transaction": stale,
        "type": 1
    }});
    let before = msg.clone();
    refresh_transactions(&mut msg);

    let t = msg["msg"]["transaction"].as_str().unwrap();
    assert_ne!(t, stale);
    number(t);
    // Everything else is untouched
    msg["msg"]["transaction"] = json!(stale);
    assert_eq!(msg, before);
}

#[test]
fn refresh_walks_nested_objects_and_arrays() {
    let mut msg = json!({
        "transaction": "old",
        "list": [{"transaction": "old"}, [{"inner": {"transaction": "old"}}]]
    });
    refresh_transactions(&mut msg);
    let found = [
        &msg["transaction"],
        &msg["list"][0]["transaction"],
        &msg["list"][1][0]["inner"]["transaction"],
    ];
    let mut seen = HashSet::new();
    for t in found {
        let t = t.as_str().unwrap();
        number(t);
        assert!(seen.insert(t.to_string()), "duplicate {t}");
    }
}

#[test]
fn refresh_leaves_non_string_transaction_and_scalars_alone() {
    let mut msg = json!({"transaction": 42, "other": "transaction"});
    let before = msg.clone();
    refresh_transactions(&mut msg);
    assert_eq!(msg, before);

    for mut scalar in [json!(null), json!("transaction"), json!(1)] {
        let before = scalar.clone();
        refresh_transactions(&mut scalar);
        assert_eq!(scalar, before);
    }
}

#[test]
fn each_refresh_gives_a_new_transaction() {
    let stored = json!({"msg": {"transaction": "u_1"}});
    let mut a = stored.clone();
    let mut b = stored.clone();
    refresh_transactions(&mut a);
    refresh_transactions(&mut b);
    assert_ne!(a["msg"]["transaction"], b["msg"]["transaction"]);
}
