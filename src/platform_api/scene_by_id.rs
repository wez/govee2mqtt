//! Set a lightScene by its numeric id rather than by its name.
//!
//! DreamView one-clicks name their Effect by scene id. Live-verified:
//! POST /device/control with capability dynamic_scene / lightScene and
//! value `{"id": <id>, "paramId": 0}` switches a feast group's Effect
//! even when /device/scenes does not list that id. So we try the
//! device's cached scene list only to pick up the right paramId, and
//! send the control call whether or not that lookup worked: an empty
//! list, a failed or negatively cached fetch, or an id missing from the
//! list is logged and the id is sent with paramId 0. Only a failure of
//! the control call itself is returned as an error. fetch_device_scenes
//! is used rather than get_device_scenes because feast groups may not
//! advertise the dynamic_scene capability that get_device_scenes needs.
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

/// The lightScene capability to send the control call for. The list may
/// not have it for feast groups, so it is built here, not looked up.
fn light_scene_capability() -> DeviceCapability {
    DeviceCapability {
        kind: DeviceCapabilityKind::DynamicScene,
        instance: LIGHT_SCENE.to_string(),
        parameters: None,
        alarm_type: None,
        event_state: None,
    }
}

/// Choose the lightScene value to send. A scene list that has the id
/// supplies its paramId; a list that is empty, failed to fetch or lacks
/// the id gives `{"id": id, "paramId": 0}`. Never an error.
pub fn choose_light_scene_value(
    listed: anyhow::Result<Vec<DeviceCapability>>,
    id: u64,
    device: &str,
) -> JsonValue {
    match listed {
        Ok(caps) => match find_light_scene_by_id(&caps, id) {
            Some((_, value)) => value,
            None => {
                log::debug!(
                    "scene id {id} is not in the {LIGHT_SCENE} list for {device}; \
                     sending it with paramId 0"
                );
                json!({"id": id, "paramId": 0})
            }
        },
        Err(err) => {
            log::warn!(
                "scene list for {device} unavailable ({err:#}); \
                 sending scene id {id} with paramId 0"
            );
            json!({"id": id, "paramId": 0})
        }
    }
}

/// A 200 reply whose capability `state.status` is not "success" is a
/// failed control call. The status lives in the response's `state`
/// object; a reply with no status string is not treated as a failure.
fn check_control_status(
    resp: ControlDeviceResponseCapability,
    id: u64,
) -> anyhow::Result<ControlDeviceResponseCapability> {
    match resp.state.get("status").and_then(JsonValue::as_str) {
        Some(status) if !status.eq_ignore_ascii_case("success") => {
            anyhow::bail!("scene id {id} control returned status {status:?}")
        }
        _ => Ok(resp),
    }
}

impl GoveeApiClient {
    /// Set the lightScene with this id. The scene list only supplies the
    /// paramId; the control call is sent even if the list lacks the id.
    pub async fn set_scene_by_id(
        &self,
        device: &HttpDeviceInfo,
        id: u64,
    ) -> anyhow::Result<ControlDeviceResponseCapability> {
        let listed = self.fetch_device_scenes(device).await;
        let name = format!("{} {}", device.sku, device.device);
        let value = choose_light_scene_value(listed, id, &name);
        let resp = self
            .control_device(device, &light_scene_capability(), value)
            .await?;
        check_control_status(resp, id)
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

    #[test]
    fn empty_list_sends_param_id_0() {
        let value = choose_light_scene_value(Ok(vec![]), 5, "dev");
        assert_eq!(value, json!({"id": 5, "paramId": 0}));
    }

    #[test]
    fn fetch_error_sends_param_id_0() {
        let value = choose_light_scene_value(Err(anyhow::anyhow!("negatively cached")), 61, "dev");
        assert_eq!(value, json!({"id": 61, "paramId": 0}));
    }

    #[test]
    fn id_missing_from_list_sends_param_id_0() {
        let value = choose_light_scene_value(Ok(caps()), 4242, "dev");
        assert_eq!(value, json!({"id": 4242, "paramId": 0}));
    }

    #[test]
    fn list_with_id_uses_its_param_id() {
        let value = choose_light_scene_value(Ok(caps()), 1606, "dev");
        assert_eq!(value, json!({"id": 1606, "paramId": 1681}));
    }

    #[test]
    fn built_capability_is_dynamic_scene_light_scene() {
        let cap = light_scene_capability();
        assert_eq!(cap.kind, DeviceCapabilityKind::DynamicScene);
        assert_eq!(cap.instance, "lightScene");
    }

    fn control_resp(state: JsonValue) -> ControlDeviceResponseCapability {
        from_json(
            &json!({"type":"devices.capabilities.dynamic_scene","instance":"lightScene",
                    "value":{"id":5,"paramId":0},"state":state})
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn non_success_status_is_an_error() {
        let err = check_control_status(control_resp(json!({"status":"failure"})), 5).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("failure") && text.contains('5'), "{text}");
        assert!(check_control_status(control_resp(json!({"status":"success"})), 5).is_ok());
    }
}
