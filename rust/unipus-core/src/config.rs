//! Rust port of the non-Qt part of `unipus_helper/settings.py`.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::accuracy::parse_target_accuracy;
use crate::json_util::{as_text, JsonMap};
use crate::record_skip::normalize_skip_record_mode;

pub fn default_config() -> JsonMap {
    let mut map = Map::new();
    map.insert("username".into(), json!(""));
    map.insert("password".into(), json!(""));
    map.insert(
        "url".into(),
        json!("https://uai.unipus.cn/sso/index.html?service=https%3A%2F%2Fucloud.unipus.cn%2Fhome"),
    );
    map.insert("token_full".into(), json!(""));
    map.insert("api_key".into(), json!(""));
    map.insert("base_url".into(), json!(""));
    map.insert("model".into(), json!(""));
    map.insert("max_tokens".into(), json!(32768));
    map.insert("temperature".into(), json!(0.3));
    map.insert("record_score_threshold".into(), json!(70));
    map.insert("score_threshold".into(), json!(80));
    map.insert("target_accuracy".into(), json!("100"));
    map.insert("skip_record_mode".into(), json!("off"));
    map.insert("debug_mode".into(), json!(false));
    map.insert("tts_engine".into(), json!("auto"));
    map.insert("tts_voice".into(), json!(""));
    map.insert("tts_proxy".into(), json!(""));
    map.insert("screenshot".into(), json!(false));
    map.insert("answer_api_enabled".into(), json!(true));
    map.insert("theme_mode".into(), json!("system"));
    map.insert("animations_enabled".into(), json!(true));
    map.insert("browser".into(), json!("edge"));
    map
}

const STRING_FIELDS: [&str; 12] = [
    "username", "password", "url", "token_full", "api_key", "base_url", "model",
    "tts_engine", "tts_voice", "tts_proxy", "browser", "target_accuracy",
];

fn as_text_default(value: Option<&Value>, default: &str) -> String {
    match value {
        None | Some(Value::Null) => default.to_string(),
        Some(value) => as_text(value),
    }
}

fn clean_token(value: Option<&Value>) -> String {
    let text = as_text_default(value, "").trim().to_string();
    let chars: Vec<char> = text.chars().collect();
    if chars.len() >= 2
        && ((chars[0] == '\'' && chars[chars.len() - 1] == '\'')
            || (chars[0] == '"' && chars[chars.len() - 1] == '"'))
    {
        chars[1..chars.len() - 1].iter().collect::<String>().trim().to_string()
    } else {
        text
    }
}

pub fn appearance_preferences(data: Option<&JsonMap>) -> JsonMap {
    let defaults = default_config();
    let mode = data
        .and_then(|m| m.get("theme_mode"))
        .map(as_text)
        .unwrap_or_else(|| defaults["theme_mode"].as_str().unwrap().to_string());
    let mode = mode.trim().to_lowercase();
    let enabled = data
        .and_then(|m| m.get("animations_enabled"))
        .cloned()
        .unwrap_or_else(|| defaults["animations_enabled"].clone());
    let enabled = match enabled {
        Value::String(text) => !matches!(
            text.trim().to_lowercase().as_str(),
            "false" | "0" | "off" | "no"
        ),
        Value::Null => true,
        other => match other {
            Value::Bool(flag) => flag,
            Value::Number(number) => number.as_f64().unwrap_or(0.0) != 0.0,
            _ => true,
        },
    };
    let mut result = Map::new();
    result.insert(
        "theme_mode".into(),
        json!(if matches!(mode.as_str(), "system" | "light" | "dark") {
            mode
        } else {
            "system".to_string()
        }),
    );
    result.insert("animations_enabled".into(), json!(enabled));
    result
}

pub fn normalize_config(data: Option<&JsonMap>) -> Result<JsonMap, String> {
    let data = data.cloned().unwrap_or_default();
    let defaults = default_config();
    let mut out = defaults.clone();
    for key in STRING_FIELDS {
        out.insert(
            key.to_string(),
            json!(as_text_default(data.get(key), defaults[key].as_str().unwrap_or(""))),
        );
    }
    out.insert("token_full".into(), json!(clean_token(data.get("token_full"))));
    let max_tokens = data
        .get("max_tokens")
        .and_then(|v| v.as_f64())
        .and_then(|v| {
            if v.is_finite() {
                Some(v as i64)
            } else {
                None
            }
        })
        .unwrap_or(32768);
    out.insert("max_tokens".into(), json!(max_tokens));
    let temperature = data
        .get("temperature")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .unwrap_or(0.3);
    out.insert("temperature".into(), json!(temperature));
    for key in ["record_score_threshold", "score_threshold"] {
        let value = data
            .get(key)
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| defaults[key].as_f64().unwrap());
        if !(0.0..=100.0).contains(&value) {
            return Err(format!("{} must be between 0 and 100", key));
        }
        out.insert(key.to_string(), json!(value));
    }
    let (_, _, canonical) = parse_target_accuracy(data.get("target_accuracy"))?;
    out.insert("target_accuracy".into(), json!(canonical));
    out.insert(
        "skip_record_mode".into(),
        json!(normalize_skip_record_mode(data.get("skip_record_mode"))?),
    );
    for key in ["debug_mode", "screenshot", "answer_api_enabled"] {
        let flag = match data.get(key) {
            Some(Value::Bool(flag)) => *flag,
            Some(Value::String(text)) => text.to_lowercase() == "true",
            _ => false,
        };
        out.insert(key.to_string(), json!(flag));
    }
    for (key, value) in appearance_preferences(Some(&data)) {
        out.insert(key, value);
    }
    Ok(out)
}

pub fn load_config(path: &Path) -> JsonMap {
    let mut config = default_config();
    if let Ok(text) = fs::read_to_string(path) {
        if let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&text) {
            for (key, value) in data {
                config.insert(key, value);
            }
        }
    }
    for (key, value) in appearance_preferences(Some(&config)) {
        config.insert(key, value);
    }
    config
}

pub fn save_config(path: &Path, data: Option<&JsonMap>) -> Result<(), String> {
    let out = normalize_config(data)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let temp = path.with_extension("tmp");
    let text = serde_json::to_string_pretty(&Value::Object(out)).map_err(|e| e.to_string())?;
    fs::write(&temp, text).map_err(|e| e.to_string())?;
    if path.exists() {
        fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    fs::rename(&temp, path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn is_config_ready(config: &JsonMap) -> bool {
    !as_text_default(config.get("username"), "").trim().is_empty()
        && !as_text_default(config.get("password"), "").trim().is_empty()
}

pub fn config_path(root: &Path) -> PathBuf {
    root.join("config.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json_util::object;
    use serde_json::json;

    #[test]
    fn normalizes_qml_style_values() {
        let input = json!({
            "username": "  user ",
            "token_full": "'abc'",
            "max_tokens": "32768.0",
            "temperature": "0.3",
            "score_threshold": 95,
            "target_accuracy": "80-90",
            "skip_record_mode": "ALL",
            "theme_mode": "DARK",
            "animations_enabled": "false",
            "debug_mode": "true"
        });
        let data = object(&input).unwrap();
        let out = normalize_config(Some(data)).unwrap();
        assert_eq!(out["token_full"], json!("abc"));
        assert_eq!(out["target_accuracy"], json!("80-90"));
        assert_eq!(out["skip_record_mode"], json!("all"));
        assert_eq!(out["theme_mode"], json!("dark"));
        assert_eq!(out["animations_enabled"], json!(false));
        assert_eq!(out["debug_mode"], json!(true));
    }

    #[test]
    fn rejects_out_of_range_thresholds() {
        let input = json!({"score_threshold": 120});
        assert!(normalize_config(Some(object(&input).unwrap())).is_err());
    }
}
