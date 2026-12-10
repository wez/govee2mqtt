//! Run the DreamView (feast) steps of a one-click via the Platform API.
use crate::service::state::StateHandle;
use crate::undoc_api::OneClickFeast;
use std::future::Future;

/// Run every feast of a one-click. A failing feast is logged and the
/// rest still run; if any failed, one combined error is returned.
pub async fn run_feasts(
    state: &StateHandle,
    one_click: &str,
    feasts: &[OneClickFeast],
) -> anyhow::Result<()> {
    run_each(one_click, feasts, |feast| {
        run_feast(state, one_click, feast)
    })
    .await
}

async fn run_each<'a, F, Fut>(
    one_click: &str,
    feasts: &'a [OneClickFeast],
    mut run: F,
) -> anyhow::Result<()>
where
    F: FnMut(&'a OneClickFeast) -> Fut,
    Fut: Future<Output = anyhow::Result<()>>,
{
    let mut failed = vec![];
    for feast in feasts {
        if let Err(err) = run(feast).await {
            log::warn!(
                "one-click {one_click}: feast {} failed: {err:#}; continuing",
                feast.id
            );
            failed.push(format!("feast {}: {err:#}", feast.id));
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    anyhow::bail!(
        "one-click {one_click}: {} of {} feasts failed: {}",
        failed.len(),
        feasts.len(),
        failed.join("; ")
    )
}

/// Start a feast with the Effect its one-click chose. If we can't do
/// that, fall back to just switching the feast on, which resumes the
/// Effect it ran last.
async fn run_feast(
    state: &StateHandle,
    one_click: &str,
    feast: &OneClickFeast,
) -> anyhow::Result<()> {
    let id = feast.id.to_string();
    let info = state
        .device_by_id(&id)
        .await
        .and_then(|d| d.http_device_info);
    let Some(info) = info else {
        log::warn!("one-click {one_click}: feast {id} not found in Platform API devices");
        return Ok(());
    };
    let client = state
        .get_platform_client()
        .await
        .ok_or_else(|| anyhow::anyhow!("Platform API client is not available"))?;

    match &feast.scene {
        Some(scene) if scene.is_set_scene() => {
            log::info!(
                "one-click {one_click}: setting feast {id} scene {} ({}) via Platform API",
                scene.name,
                scene.id
            );
            match client.set_scene_by_id(&info, scene.id).await {
                Ok(_) => return Ok(()),
                Err(err) => log::warn!(
                    "one-click {one_click}: feast {id} scene {} ({}) failed: {err:#}; \
                     falling back to powerSwitch",
                    scene.name,
                    scene.id
                ),
            }
        }
        Some(scene) => log::warn!(
            "one-click {one_click}: feast {id} has unknown opType {}; \
             falling back to powerSwitch",
            scene.op_type
        ),
        None => log::warn!(
            "one-click {one_click}: feast {id} has no usable scene in cmdVal; \
             falling back to powerSwitch"
        ),
    }

    log::info!("one-click {one_click}: turning on feast {id} via Platform API");
    client.set_power_state(&info, true).await?;
    Ok(())
}

#[cfg(test)]
mod test {
    use super::*;
    use std::cell::RefCell;

    fn feasts(ids: &[u64]) -> Vec<OneClickFeast> {
        ids.iter()
            .map(|&id| OneClickFeast { id, scene: None })
            .collect()
    }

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
        let err = format!("{:#}", res.unwrap_err());
        assert_eq!(
            err,
            "one-click oc: 2 of 3 feasts failed: feast 1: boom 1; feast 2: boom 2"
        );
    }

    #[tokio::test]
    async fn no_feasts_is_ok() {
        let res = run_each("oc", &[], |_| async { anyhow::bail!("not called") }).await;
        assert!(res.is_ok());
    }
}
