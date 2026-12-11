//! DreamView ("feast") steps inside one-clicks.
//!
//! A feast step carries no IoT payload. Its rule has cmdType 52 and a
//! cmdVal JSON string naming the DreamView Effect that the one-click
//! chose, for example:
//! `{"feastId":123,"opType":2,"twoSceneId":5,"twoSceneName":"Scene One",...}`
use super::OneClickIotRule;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

/// The rule cmdType used by DreamView (feast) steps
pub const FEAST_CMD_TYPE: u64 = 52;
/// The cmdVal opType that means "run this DreamView scene"
pub const FEAST_OP_SET_SCENE: u64 = 2;

/// A DreamView (feast) step of a one-click
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OneClickFeast {
    /// The feast id; the Platform API lists it as a GeneralGroup device
    pub id: u64,
    /// The Effect the one-click chose, if its cmdVal could be decoded
    pub scene: Option<FeastScene>,
}

/// The DreamView Effect chosen by a feast step
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FeastScene {
    pub op_type: u64,
    pub id: u64,
    pub name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeastCmdVal {
    op_type: u64,
    two_scene_id: u64,
    #[serde(default)]
    two_scene_name: String,
}

impl FeastScene {
    /// Decode a feast step's cmdVal; None if it doesn't name a scene
    pub fn from_cmd_val(cmd_val: &JsonValue) -> Option<Self> {
        let val = FeastCmdVal::deserialize(cmd_val).ok()?;
        Some(Self {
            op_type: val.op_type,
            id: val.two_scene_id,
            name: val.two_scene_name,
        })
    }

    pub fn is_set_scene(&self) -> bool {
        self.op_type == FEAST_OP_SET_SCENE
    }
}

impl OneClickFeast {
    /// Returns Some if this rule is a feast step
    pub fn from_rule(rule: &OneClickIotRule) -> Option<Self> {
        if !rule.device_obj.is_feast || rule.device_obj.feast_id == 0 {
            return None;
        }
        let scene = rule
            .rule
            .iter()
            .find(|r| r.cmd_type == FEAST_CMD_TYPE)
            .and_then(|r| FeastScene::from_cmd_val(&r.cmd_val));
        Some(Self {
            id: rule.device_obj.feast_id,
            scene,
        })
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::platform_api::from_json;
    use crate::undoc_api::{parse_one_click_components, OneClickResponse, ParsedOneClick};
    use serde_json::json;

    fn fixture() -> Vec<ParsedOneClick> {
        let resp: OneClickResponse = from_json(include_str!(
            "../../test-data/undoc-one-click-feast.json"
        ))
        .unwrap();
        parse_one_click_components(resp.data.components)
    }

    /// Parse the fixture after `patch` edits Scene A's feast rule
    fn feast_one_click_patched(patch: impl FnOnce(&mut JsonValue)) -> ParsedOneClick {
        let text = include_str!("../../test-data/undoc-one-click-feast.json");
        let mut doc: JsonValue = serde_json::from_str(text).unwrap();
        // oneClicks[0] is Scene A
        let rule = &mut doc["data"]["components"][0]["oneClicks"][0]["iotRules"][0];
        assert_eq!(rule["rule"][0]["cmdType"], 52);
        patch(rule);
        let resp: OneClickResponse = from_json(doc.to_string()).unwrap();
        let items = parse_one_click_components(resp.data.components);
        by_name(&items, ": Scene A").clone()
    }

    fn by_name<'a>(items: &'a [ParsedOneClick], name: &str) -> &'a ParsedOneClick {
        items.iter().find(|i| i.name.ends_with(name)).unwrap()
    }

    fn scene(op_type: u64, id: u64, name: &str) -> Option<FeastScene> {
        Some(FeastScene {
            op_type,
            id,
            name: name.to_string(),
        })
    }

    #[test]
    fn first_one_click_is_scene_one() {
        let items = fixture();
        let item = by_name(&items, ": Scene A");
        assert!(item.entries.is_empty());
        assert_eq!(
            item.feasts,
            vec![OneClickFeast {
                id: 4242,
                scene: scene(2, 5, "Scene One"),
            }]
        );
        // Sample of what /api/oneclicks returns for this item
        println!("{}", serde_json::to_string_pretty(item).unwrap());
    }

    #[test]
    fn second_one_click_is_scene_two() {
        let items = fixture();
        let item = by_name(&items, ": Scene B");
        assert_eq!(
            item.feasts,
            vec![OneClickFeast {
                id: 4242,
                scene: scene(2, 61, "Scene Two"),
            }]
        );
    }

    #[test]
    fn non_feast_one_clicks_have_no_feasts() {
        let items = fixture();
        let item = by_name(&items, ": Scene G");
        assert!(item.feasts.is_empty());
        assert_eq!(item.entries.len(), 2);
    }

    #[test]
    fn bad_cmd_val_gives_no_scene() {
        assert_eq!(FeastScene::from_cmd_val(&JsonValue::Null), None);
        assert_eq!(
            FeastScene::from_cmd_val(&JsonValue::String("not json{".into())),
            None
        );
        assert_eq!(FeastScene::from_cmd_val(&json!({"opType": 2})), None);
        assert_eq!(FeastScene::from_cmd_val(&json!({"open": 1})), None);
    }

    #[test]
    fn unknown_op_type_is_not_set_scene() {
        let s = FeastScene::from_cmd_val(&json!({"opType": 7, "twoSceneId": 5})).unwrap();
        assert_eq!(s.op_type, 7);
        assert!(!s.is_set_scene());
        assert!(scene(2, 5, "Scene One").unwrap().is_set_scene());
    }

    #[test]
    fn null_or_garbage_cmd_val_parses_with_no_scene() {
        for cmd_val in [JsonValue::Null, json!(""), json!("garbage{")] {
            let item = feast_one_click_patched(|rule| rule["rule"][0]["cmdVal"] = cmd_val);
            assert_eq!(
                item.feasts,
                vec![OneClickFeast {
                    id: 4242,
                    scene: None,
                }]
            );
        }
    }

    #[test]
    fn feast_without_cmd_type_52_has_no_scene() {
        let item = feast_one_click_patched(|rule| rule["rule"][0]["cmdType"] = json!(0));
        assert_eq!(
            item.feasts,
            vec![OneClickFeast {
                id: 4242,
                scene: None,
            }]
        );
    }

    #[test]
    fn finds_cmd_type_52_after_other_entries() {
        let item = feast_one_click_patched(|rule| {
            let entries = rule["rule"].as_array_mut().unwrap();
            let mut other = entries[0].clone();
            other["cmdType"] = json!(0);
            other["cmdVal"] = json!("{\"open\":1}");
            entries.insert(0, other);
        });
        assert_eq!(item.feasts[0].scene, scene(2, 5, "Scene One"));
    }

    #[test]
    fn feast_id_zero_is_not_a_feast() {
        let item = feast_one_click_patched(|rule| rule["deviceObj"]["feastId"] = json!(0));
        assert!(item.feasts.is_empty());
        // and with no topic it is not an IoT entry either
        assert!(item.entries.is_empty());
    }

    #[test]
    fn non_feast_rule_is_not_a_feast() {
        let item = feast_one_click_patched(|rule| rule["deviceObj"]["isFeast"] = json!(0));
        assert!(item.feasts.is_empty());
    }
}
