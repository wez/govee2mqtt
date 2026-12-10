//! Set a lightScene by its numeric id rather than by its name.
//!
//! DreamView one-clicks name their Effect by scene id, so we look that
//! id up in the device's cached /device/scenes list and send it with
//! control_device. fetch_device_scenes is used rather than
//! get_device_scenes because feast groups may not advertise the
//! dynamic_scene capability that get_device_scenes requires. The DIY
//! and undoc scene sources that get_scene_caps adds are skipped: DIY
//! returns 400 for groups, and neither lists DreamView Effects.
use super::{
    ControlDeviceResponseCapability, DeviceCapability, DeviceCapabilityKind, DeviceParameters,
    GoveeApiClient, HttpDeviceInfo,
};
use serde_json::{json, Value as JsonValue};

const LIGHT_SCENE: &str = "lightScene";

/// Find the lightScene option with this id. Returns the capability and
/// the value to send: `{"id": id, "paramId": <from the list, else 0>}`.
pub fn find_light_scene_by_id(
    caps: &[DeviceCapability],
    id: u64,
) -> Option<(&DeviceCapability, JsonValue)> {
    for cap in caps {
        if cap.kind != DeviceCapabilityKind::DynamicScene || cap.instance != LIGHT_SCENE {
            continue;
        }
        let Some(DeviceParameters::Enum { options }) = &cap.parameters else {
            continue;
        };
        for opt in options {
            if opt.value.get("id").and_then(JsonValue::as_u64) == Some(id) {
                let param_id = opt
                    .value
                    .get("paramId")
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0);
                return Some((cap, json!({"id": id, "paramId": param_id})));
            }
        }
    }
    None
}

impl GoveeApiClient {
    /// Set the lightScene with this id, if the device's scene list has it
    pub async fn set_scene_by_id(
        &self,
        device: &HttpDeviceInfo,
        id: u64,
    ) -> anyhow::Result<ControlDeviceResponseCapability> {
        let caps = self.fetch_device_scenes(device).await?;
        let Some((cap, value)) = find_light_scene_by_id(&caps, id) else {
            anyhow::bail!(
                "scene id {id} is not in the {LIGHT_SCENE} list for {} {}",
                device.sku,
                device.device
            );
        };
        self.control_device(device, cap, value).await
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::platform_api::from_json;

    fn caps() -> Vec<DeviceCapability> {
        from_json(
            r#"[
            {"type":"devices.capabilities.dynamic_scene","instance":"diyScene",
             "parameters":{"dataType":"ENUM","options":[{"name":"Mine","value":5}]}},
            {"type":"devices.capabilities.dynamic_scene","instance":"lightScene",
             "parameters":{"dataType":"ENUM","options":[
                {"name":"Scene One","value":{"id":5,"paramId":0}},
                {"name":"Scene Two","value":{"id":61,"paramId":0}},
                {"name":"Sunrise","value":{"id":1606,"paramId":1681}},
                {"name":"NoParam","value":{"id":9}}]}}
        ]"#,
        )
        .unwrap()
    }

    #[test]
    fn finds_light_scene_by_id() {
        let caps = caps();
        let (cap, value) = find_light_scene_by_id(&caps, 5).unwrap();
        assert_eq!(cap.instance, "lightScene");
        assert_eq!(value, json!({"id": 5, "paramId": 0}));
        let (_, value) = find_light_scene_by_id(&caps, 61).unwrap();
        assert_eq!(value, json!({"id": 61, "paramId": 0}));
    }

    #[test]
    fn uses_param_id_from_list() {
        let caps = caps();
        let (_, value) = find_light_scene_by_id(&caps, 1606).unwrap();
        assert_eq!(value, json!({"id": 1606, "paramId": 1681}));
        let (_, value) = find_light_scene_by_id(&caps, 9).unwrap();
        assert_eq!(value, json!({"id": 9, "paramId": 0}));
    }

    #[test]
    fn unknown_id_is_none() {
        assert!(find_light_scene_by_id(&caps(), 4242).is_none());
        assert!(find_light_scene_by_id(&[], 5).is_none());
    }
}
