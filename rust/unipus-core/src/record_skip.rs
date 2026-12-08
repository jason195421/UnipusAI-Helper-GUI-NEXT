//! Rust port of `unipus_helper/record_skip.py`.

use serde_json::Value;

use crate::json_util::{as_text, object, strip, JsonMap};

pub const SKIP_RECORD_MODES: [&str; 3] = ["off", "follow_aloud", "all"];

pub fn normalize_skip_record_mode(raw: Option<&Value>) -> Result<String, String> {
    match raw {
        None | Some(Value::Null) => Ok("off".to_string()),
        Some(Value::Bool(flag)) => Ok(if *flag { "all" } else { "off" }.to_string()),
        Some(value) => {
            let text = strip(&as_text(value)).to_lowercase();
            if text.is_empty() {
                return Ok("off".to_string());
            }
            if SKIP_RECORD_MODES.contains(&text.as_str()) {
                Ok(text)
            } else {
                Err("skip_record_mode 必须是 off、follow_aloud 或 all".to_string())
            }
        }
    }
}

fn q_type_name(question: &Value) -> String {
    object(question)
        .and_then(|m| m.get("q_type"))
        .and_then(|v| object(v))
        .and_then(|m| m.get("name"))
        .map(as_text)
        .unwrap_or_default()
}

pub fn is_record_question(question: &Value) -> bool {
    matches!(q_type_name(question).as_str(), "RECORD" | "ORAL_ALOUD")
}

pub fn is_follow_aloud_question(question: &Value) -> bool {
    let name = q_type_name(question);
    if name == "ORAL_ALOUD" {
        return true;
    }
    if name != "RECORD" {
        return false;
    }
    let Some(map) = object(question) else { return false };
    let items: Vec<JsonMap> = map
        .get("record_items")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| object(v).cloned()).collect())
        .unwrap_or_default();
    if items.is_empty() {
        return false;
    }
    let first = &items[0];
    if first.get("vocab").is_some_and(|v| !matches!(v, Value::Null))
        || first.get("role_play").is_some_and(|v| !matches!(v, Value::Null))
    {
        return true;
    }
    let group_type = first.get("group_type").map(as_text).unwrap_or_default();
    if group_type.trim() == "vocabulary_group" {
        return true;
    }
    if group_type.trim() == "oral_personal_state_group" {
        return items.iter().any(|item| {
            !strip(&item.get("url").map(as_text).unwrap_or_default()).is_empty()
        });
    }
    if let Some(needs_script) = map.get("needs_speech_script").and_then(|v| v.as_bool()) {
        return !needs_script;
    }
    !items.iter().any(|item| {
        strip(&item.get("url").map(as_text).unwrap_or_default()).is_empty()
            && strip(&item.get("text").map(as_text).unwrap_or_default()).is_empty()
    })
}

pub fn should_skip_record_question(question: &Value, mode: Option<&Value>) -> Result<bool, String> {
    let normalized = normalize_skip_record_mode(mode)?;
    if normalized == "off" || !is_record_question(question) {
        return Ok(false);
    }
    if normalized == "all" {
        return Ok(true);
    }
    Ok(is_follow_aloud_question(question))
}

pub fn should_skip_publish_group_fast(
    group_type: &str,
    mode: Option<&Value>,
) -> Result<Option<bool>, String> {
    let normalized = normalize_skip_record_mode(mode)?;
    match normalized.as_str() {
        "off" => Ok(Some(false)),
        "all" => Ok(Some(true)),
        _ if group_type.trim() == "vocabulary_group" => Ok(Some(true)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_modes() {
        assert_eq!(normalize_skip_record_mode(None).unwrap(), "off");
        assert_eq!(normalize_skip_record_mode(Some(&json!(true))).unwrap(), "all");
        assert!(normalize_skip_record_mode(Some(&json!("bad"))).is_err());
    }

    #[test]
    fn skips_follow_aloud_only() {
        let question = json!({"q_type": {"name": "RECORD"}, "record_items": [{"vocab": "word"}]});
        assert!(should_skip_record_question(&question, Some(&json!("follow_aloud"))).unwrap());
        assert!(!should_skip_record_question(&question, Some(&json!("off"))).unwrap());
    }
}
