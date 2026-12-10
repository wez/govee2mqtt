//! Run a parsed one-click: its IoT steps and its DreamView feasts.
use crate::service::feast::run_feasts;
use crate::service::state::StateHandle;
use crate::undoc_api::ParsedOneClick;

/// Run a parsed one-click. The IoT steps and the feasts both run even
/// if the other part fails; any failures come back as one error.
pub async fn run_one_click(state: &StateHandle, item: &ParsedOneClick) -> anyhow::Result<()> {
    let iot = run_iot_steps(state, item).await;
    if let (Err(err), false) = (&iot, item.feasts.is_empty()) {
        log::warn!(
            "one-click {}: IoT steps failed: {err:#}; still running feasts",
            item.name
        );
    }
    let feasts = run_feasts(state, &item.name, &item.feasts).await;
    combine(&item.name, iot, feasts)
}

/// Replay the one-click's stored IoT commands, if it has any
async fn run_iot_steps(state: &StateHandle, item: &ParsedOneClick) -> anyhow::Result<()> {
    if item.entries.is_empty() {
        return Ok(());
    }
    let iot = state
        .get_iot_client()
        .await
        .ok_or_else(|| anyhow::anyhow!("AWS IoT client is not available"))?;
    iot.activate_one_click(item).await
}

/// One result for the whole one-click. An IoT-only failure keeps its
/// original error, so non-feast one-clicks report exactly what they did.
fn combine(name: &str, iot: anyhow::Result<()>, feasts: anyhow::Result<()>) -> anyhow::Result<()> {
    match (iot, feasts) {
        (Ok(()), feasts) => feasts,
        (Err(iot), Ok(())) => Err(iot),
        (Err(iot), Err(feasts)) => {
            anyhow::bail!("one-click {name}: IoT steps failed: {iot:#}; {feasts:#}")
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::service::state::State;
    use std::sync::Arc;

    fn err_text(res: anyhow::Result<()>) -> String {
        format!("{:#}", res.unwrap_err())
    }

    /// A one-click with one IoT entry and one feast (id 123)
    fn item(entries: bool, feasts: bool) -> ParsedOneClick {
        serde_json::from_value(serde_json::json!({
            "name": "oc",
            "entries": if entries {
                serde_json::json!([{"topic": "GD/REDACTED", "msgs": [{"msg": {}}]}])
            } else {
                serde_json::json!([])
            },
            "feasts": if feasts {
                serde_json::json!([{"id": 123, "scene": null}])
            } else {
                serde_json::json!([])
            },
        }))
        .unwrap()
    }

    #[test]
    fn combine_results() {
        assert!(combine("oc", Ok(()), Ok(())).is_ok());
        assert_eq!(
            err_text(combine("oc", Err(anyhow::anyhow!("iot")), Ok(()))),
            "iot"
        );
        assert_eq!(
            err_text(combine("oc", Ok(()), Err(anyhow::anyhow!("feasts")))),
            "feasts"
        );
        assert_eq!(
            err_text(combine(
                "oc",
                Err(anyhow::anyhow!("iot")),
                Err(anyhow::anyhow!("feasts"))
            )),
            "one-click oc: IoT steps failed: iot; feasts"
        );
    }

    #[tokio::test]
    async fn feasts_run_when_there_is_no_iot_client() {
        // The empty State has no IoT client and no feast devices, so both
        // parts fail; the feast error shows the feasts still ran.
        let state = Arc::new(State::new());
        let res = run_one_click(&state, &item(true, true)).await;
        assert_eq!(
            err_text(res),
            "one-click oc: IoT steps failed: AWS IoT client is not available; \
             one-click oc: 1 of 1 feasts failed: feast 123: not found in Platform API devices"
        );
    }

    #[tokio::test]
    async fn iot_only_failure_is_unchanged() {
        let state = Arc::new(State::new());
        let res = run_one_click(&state, &item(true, false)).await;
        assert_eq!(err_text(res), "AWS IoT client is not available");
    }

    #[tokio::test]
    async fn nothing_to_run_is_ok() {
        let state = Arc::new(State::new());
        assert!(run_one_click(&state, &item(false, false)).await.is_ok());
    }
}
