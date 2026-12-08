//! Helpers that reproduce Python's duck-typed JSON handling.

use serde_json::{Map, Number, Value};

pub type JsonMap = Map<String, Value>;

pub fn as_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Bool(flag) => {
            if *flag {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::Number(number) => number.to_string(),
        _ => value.to_string(),
    }
}

pub fn text_or<'a>(map: &'a JsonMap, key: &str, default: &'a str) -> String {
    match map.get(key) {
        Some(Value::Null) | None => default.to_string(),
        Some(value) => as_text(value),
    }
}

pub fn object(value: &Value) -> Option<&JsonMap> {
    if let Value::Object(map) = value {
        Some(map)
    } else {
        None
    }
}

pub fn as_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        _ => None,
    }
}

pub fn as_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        _ => None,
    }
}

pub fn as_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64(),
        _ => None,
    }
}

pub fn is_int_number(value: &Value) -> bool {
    matches!(value, Value::Number(number) if number.is_i64() || number.is_u64())
}

pub fn is_number(value: &Value) -> bool {
    matches!(value, Value::Number(_))
}

pub fn number(value: f64) -> Value {
    Number::from_f64(value)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

pub fn null_if_absent(value: Option<Value>) -> Value {
    value.unwrap_or(Value::Null)
}

/// Python's `str.strip()` for the common whitespace set used by this project.
pub fn strip(text: &str) -> &str {
    text.trim()
}

/// Python's `casefold()` approximation for CJK/ASCII inputs.
pub fn casefold(text: &str) -> String {
    text.to_lowercase()
}

pub fn truthy(value: Option<&Value>, default: bool) -> bool {
    match value {
        None | Some(Value::Null) => default,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0) != 0.0,
        Some(Value::String(text)) => {
            let lowered = text.trim().to_lowercase();
            if lowered.is_empty() || lowered == "none" || lowered == "null" {
                default
            } else {
                !matches!(
                    lowered.as_str(),
                    "0" | "false" | "no" | "off" | "disabled" | "disable"
                )
            }
        }
        Some(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truthy_matches_python_helper() {
        assert!(truthy(None, true));
        assert!(!truthy(Some(&Value::String("off".into())), true));
        assert!(truthy(Some(&Value::Number(2.into())), false));
    }
}
