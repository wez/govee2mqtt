//! Tests for running one-click feasts (feast.rs)
use super::*;
use crate::service::state::State;
use crate::undoc_api::FeastScene;
use std::cell::RefCell;
use std::sync::Arc;

fn feasts(ids: &[u64]) -> Vec<OneClickFeast> {
    ids.iter()
        .map(|&id| OneClickFeast { id, scene: None })
        .collect()
}

fn feast(op_type: u64) -> OneClickFeast {
    OneClickFeast {
        id: 123,
        scene: Some(FeastScene {
            op_type,
            id: 5,
            name: "Scene One".to_string(),
        }),
    }
}

/// Records each call and fails the ones we ask it to
struct Fake {
    scene_ok: bool,
    power_ok: bool,
    calls: RefCell<Vec<String>>,
}

impl Fake {
    fn new(scene_ok: bool, power_ok: bool) -> Self {
        Self {
            scene_ok,
            power_ok,
            calls: RefCell::new(vec![]),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }
}

impl FeastControl for Fake {
    async fn set_scene(&self, scene_id: u64) -> anyhow::Result<()> {
        self.calls.borrow_mut().push(format!("scene {scene_id}"));
        if self.scene_ok {
            Ok(())
        } else {
            anyhow::bail!("scene down")
        }
    }

    async fn power_on(&self) -> anyhow::Result<()> {
        self.calls.borrow_mut().push("power".to_string());
        if self.power_ok {
            Ok(())
        } else {
            anyhow::bail!("power down")
        }
    }
}

fn err_text(res: anyhow::Result<()>) -> String {
    format!("{:#}", res.unwrap_err())
}

// apply_feast branches

#[tokio::test]
async fn scene_ok_sends_only_the_scene() {
    let fake = Fake::new(true, true);
    assert!(apply_feast("oc", &feast(2), &fake).await.is_ok());
    assert_eq!(fake.calls(), vec!["scene 5"]);
}

#[tokio::test]
async fn scene_error_then_fallback_ok_is_a_partial_failure() {
    let fake = Fake::new(false, true);
    let res = apply_feast("oc", &feast(2), &fake).await;
    assert_eq!(fake.calls(), vec!["scene 5", "power"]);
    assert_eq!(
        err_text(res),
        "scene Scene One (5) not set, powered on instead: scene down"
    );
}

#[tokio::test]
async fn scene_error_then_fallback_error_reports_both() {
    let fake = Fake::new(false, false);
    let res = apply_feast("oc", &feast(2), &fake).await;
    assert_eq!(fake.calls(), vec!["scene 5", "power"]);
    assert_eq!(
        err_text(res),
        "scene Scene One (5) not set: scene down; powerSwitch fallback also failed: power down"
    );
}

#[tokio::test]
async fn unknown_op_type_powers_on() {
    let fake = Fake::new(true, true);
    assert!(apply_feast("oc", &feast(7), &fake).await.is_ok());
    assert_eq!(fake.calls(), vec!["power"]);

    let fake = Fake::new(true, false);
    let res = apply_feast("oc", &feast(7), &fake).await;
    assert_eq!(fake.calls(), vec!["power"]);
    assert_eq!(err_text(res), "power down");
}

#[tokio::test]
async fn no_scene_powers_on() {
    let fake = Fake::new(true, true);
    let feast = OneClickFeast {
        id: 123,
        scene: None,
    };
    assert!(apply_feast("oc", &feast, &fake).await.is_ok());
    assert_eq!(fake.calls(), vec!["power"]);
}

// run_feast device lookup: fails before any Platform API call (the empty
// State has no Platform client, so reaching it would give another error)

#[tokio::test]
async fn missing_device_is_an_error() {
    let state = Arc::new(State::new());
    let res = run_feast(&state, "oc", &feast(2)).await;
    assert_eq!(err_text(res), "not found in Platform API devices");
}

#[tokio::test]
async fn device_without_platform_info_is_an_error() {
    let state = Arc::new(State::new());
    drop(state.device_mut("GeneralGroup", "123").await);
    let res = run_feast(&state, "oc", &feast(2)).await;
    assert_eq!(err_text(res), "not found in Platform API devices");
}

#[tokio::test]
async fn run_feasts_counts_a_missing_device() {
    let state = Arc::new(State::new());
    let res = run_feasts(&state, "oc", &[feast(2)]).await;
    assert_eq!(
        err_text(res),
        "one-click oc: 1 of 1 feasts failed: feast 123: not found in Platform API devices"
    );
}

// run_each

#[tokio::test]
async fn all_ok() {
    let ran = RefCell::new(vec![]);
    let res = run_each("oc", &feasts(&[1, 2]), |f| {
        ran.borrow_mut().push(f.id);
        async { Ok(()) }
    })
    .await;
    assert!(res.is_ok());
    assert_eq!(*ran.borrow(), vec![1, 2]);
}

#[tokio::test]
async fn keeps_going_after_a_failure() {
    let ran = RefCell::new(vec![]);
    let res = run_each("oc", &feasts(&[1, 2, 3]), |f| {
        ran.borrow_mut().push(f.id);
        let id = f.id;
        async move {
            if id == 3 {
                Ok(())
            } else {
                anyhow::bail!("boom {id}")
            }
        }
    })
    .await;
    assert_eq!(*ran.borrow(), vec![1, 2, 3]);
    assert_eq!(
        err_text(res),
        "one-click oc: 2 of 3 feasts failed: feast 1: boom 1; feast 2: boom 2"
    );
}

#[tokio::test]
async fn no_feasts_is_ok() {
    let res = run_each("oc", &[], |_| async { anyhow::bail!("not called") }).await;
    assert!(res.is_ok());
}
