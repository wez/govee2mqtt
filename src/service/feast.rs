//! Run the DreamView (feast) steps of a one-click via the Platform API.
use crate::platform_api::{GoveeApiClient, HttpDeviceInfo};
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

/// The Platform API calls a feast step makes; a trait so tests can fake them
trait FeastControl {
    async fn set_scene(&self, scene_id: u64) -> anyhow::Result<()>;
    async fn power_on(&self) -> anyhow::Result<()>;
}

struct PlatformFeast<'a> {
    client: &'a GoveeApiClient,
    info: &'a HttpDeviceInfo,
}

impl FeastControl for PlatformFeast<'_> {
    async fn set_scene(&self, scene_id: u64) -> anyhow::Result<()> {
        self.client.set_scene_by_id(self.info, scene_id).await?;
        Ok(())
    }

    async fn power_on(&self) -> anyhow::Result<()> {
        self.client.set_power_state(self.info, true).await?;
        Ok(())
    }
}

/// Look up the feast's Platform API device, then run it
async fn run_feast(
    state: &StateHandle,
    one_click: &str,
    feast: &OneClickFeast,
) -> anyhow::Result<()> {
    let id = feast.id.to_string();
    let info = state
        .device_by_id(&id)
        .await
        .and_then(|d| d.http_device_info)
        .ok_or_else(|| anyhow::anyhow!("not found in Platform API devices"))?;
    let client = state
        .get_platform_client()
        .await
        .ok_or_else(|| anyhow::anyhow!("Platform API client is not available"))?;

    apply_feast(
        one_click,
        feast,
        &PlatformFeast {
            client: &client,
            info: &info,
        },
    )
    .await
}

/// Start a feast with the Effect its one-click chose. If we can't do
/// that, fall back to just switching the feast on, which resumes the
/// Effect it ran last. A scene that couldn't be set is an error even
/// when the fallback worked, so callers don't report success.
async fn apply_feast(
    one_click: &str,
    feast: &OneClickFeast,
    ctl: &impl FeastControl,
) -> anyhow::Result<()> {
    let id = feast.id;
    match &feast.scene {
        Some(scene) if scene.is_set_scene() => {
            log::info!(
                "one-click {one_click}: setting feast {id} scene {} ({}) via Platform API",
                scene.name,
                scene.id
            );
            let Err(scene_err) = ctl.set_scene(scene.id).await else {
                return Ok(());
            };
            log::warn!(
                "one-click {one_click}: feast {id} scene {} ({}) failed: {scene_err:#}; \
                 falling back to powerSwitch",
                scene.name,
                scene.id
            );
            match ctl.power_on().await {
                Ok(()) => anyhow::bail!(
                    "scene {} ({}) not set, powered on instead: {scene_err:#}",
                    scene.name,
                    scene.id
                ),
                Err(power_err) => anyhow::bail!(
                    "scene {} ({}) not set: {scene_err:#}; \
                     powerSwitch fallback also failed: {power_err:#}",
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
    ctl.power_on().await
}

#[cfg(test)]
mod tests;
