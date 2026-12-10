//! Run the DreamView (feast) steps of a one-click via the Platform API.
use crate::service::state::StateHandle;
use crate::undoc_api::OneClickFeast;

/// Start a feast with the Effect its one-click chose. If we can't do
/// that, fall back to just switching the feast on, which resumes the
/// Effect it ran last.
pub async fn run_feast(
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
