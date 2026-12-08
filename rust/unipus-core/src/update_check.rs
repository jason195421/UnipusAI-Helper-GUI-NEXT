//! Rust port of `unipus_helper/update_check.py`.

use std::sync::LazyLock;

use fancy_regex::Regex;
use serde_json::{json, Map, Value};

use crate::json_util::{as_text, JsonMap};

pub const GITHUB_REPO: &str = "YSJohnson/UnipusAI-Helper";
pub const REPO_URL: &str = "https://github.com/YSJohnson/UnipusAI-Helper";
pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/YSJohnson/UnipusAI-Helper/releases/latest";
pub const MAIN_RAW_URL: &str =
    "https://raw.githubusercontent.com/YSJohnson/UnipusAI-Helper/main/UnipusAI_Helper.py";
pub const DEFAULT_TIMEOUT: f64 = 5.0;
pub const UNAVAILABLE_MESSAGE: &str = "检查更新暂时不可用";

static VERSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^\s*APP_VERSION\s*=\s*["']([^"']+)["']"#).unwrap()
});
static NUMBER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+(?:\.\d+)*").unwrap());

#[derive(Debug, Clone)]
pub enum FetchError {
    Unavailable(String),
    Other(String),
}

pub type Opener = dyn Fn(&str, f64) -> Result<Vec<u8>, String>;

pub fn version_key(value: Option<&Value>) -> Vec<u64> {
    let text = value.map(as_text).unwrap_or_default();
    let Ok(Some(caps)) = NUMBER_RE.find(&text) else { return Vec::new() };
    caps.as_str()
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect()
}

pub fn compare_versions(left: Option<&Value>, right: Option<&Value>) -> i32 {
    let mut left_key = version_key(left);
    let mut right_key = version_key(right);
    let width = left_key.len().max(right_key.len());
    left_key.resize(width, 0);
    right_key.resize(width, 0);
    match left_key.cmp(&right_key) {
        std::cmp::Ordering::Greater => 1,
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
    }
}

pub fn is_newer_version(candidate: Option<&Value>, current: Option<&Value>) -> bool {
    compare_versions(candidate, current) > 0
}

pub fn normalize_version(value: Option<&Value>) -> String {
    let text = value.map(as_text).unwrap_or_default();
    NUMBER_RE
        .find(&text)
        .ok()
        .flatten()
        .map(|m| m.as_str().to_string())
        .unwrap_or_default()
}

pub fn extract_app_version(source: Option<&Value>) -> String {
    let text = source.map(as_text).unwrap_or_default();
    VERSION_RE
        .captures(&text)
        .ok()
        .flatten()
        .and_then(|caps| caps.get(1).map(|m| m.as_str().trim().to_string()))
        .unwrap_or_default()
}

fn read(url: &str, opener: &Opener, timeout: f64) -> Result<Vec<u8>, FetchError> {
    let body = opener(url, timeout).map_err(FetchError::Other)?;
    if body.is_empty() {
        return Err(FetchError::Unavailable("响应 body 为空".to_string()));
    }
    Ok(body)
}

fn fetch_release_version(opener: &Opener, timeout: f64) -> Result<String, FetchError> {
    let body = read(RELEASES_API_URL, opener, timeout)?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| FetchError::Unavailable("Releases 返回内容不是有效 JSON".to_string()))?;
    let map = payload.as_object();
    let tag = map
        .and_then(|m| m.get("tag_name"))
        .filter(|v| !matches!(v, Value::Null))
        .or_else(|| map.and_then(|m| m.get("name")))
        .map(as_text)
        .unwrap_or_default();
    let tag = tag.trim();
    if tag.to_lowercase().starts_with("userscript-") {
        return Err(FetchError::Other("油猴版 Release，继续检查桌面版 main".to_string()));
    }
    let version = normalize_version(Some(&Value::String(tag.to_string())));
    if version.is_empty() {
        return Err(FetchError::Other("Releases 中没有可用的版本号".to_string()));
    }
    Ok(version)
}

fn fetch_raw_version(opener: &Opener, timeout: f64) -> Result<String, FetchError> {
    let body = read(MAIN_RAW_URL, opener, timeout)?;
    let source = String::from_utf8_lossy(&body).to_string();
    let version = extract_app_version(Some(&Value::String(source)));
    if version.is_empty() {
        return Err(FetchError::Other("main 分支的 APP_VERSION 解析失败".to_string()));
    }
    Ok(version)
}

pub fn fetch_latest_version(opener: &Opener, timeout: f64) -> Result<JsonMap, FetchError> {
    let mut reasons = Vec::new();
    let mut unavailable = false;
    for (label, fetcher) in [
        ("releases", fetch_release_version as fn(&Opener, f64) -> Result<String, FetchError>),
        ("main", fetch_raw_version as fn(&Opener, f64) -> Result<String, FetchError>),
    ] {
        match fetcher(opener, timeout) {
            Ok(version) => {
                let mut map = Map::new();
                map.insert("version".into(), json!(version));
                map.insert("source".into(), json!(label));
                return Ok(map);
            }
            Err(FetchError::Unavailable(message)) => {
                unavailable = true;
                reasons.push(format!("{}: {}", label, message));
            }
            Err(FetchError::Other(message)) => {
                reasons.push(format!("{}: {}", label, message));
            }
        }
    }
    if unavailable {
        return Err(FetchError::Unavailable(reasons.join("；")));
    }
    Err(FetchError::Other(if reasons.is_empty() {
        "无法获取最新版本".to_string()
    } else {
        reasons.join("；")
    }))
}

pub fn check_for_update(
    current_version: Option<&Value>,
    enabled: bool,
    opener: &Opener,
    timeout: f64,
) -> Option<JsonMap> {
    if !enabled {
        return None;
    }
    let latest = fetch_latest_version(opener, timeout).ok()?;
    let version = latest.get("version").cloned();
    let source = latest.get("source").cloned().unwrap_or(Value::Null);
    if !is_newer_version(version.as_ref(), current_version) {
        return None;
    }
    let current = current_version.map(as_text).unwrap_or_default();
    let version_text = version.as_ref().map(as_text).unwrap_or_default();
    let message = format!(
        "发现新版本 v{}（当前 v{}），请 git pull 更新：{}",
        version_text, current, REPO_URL
    );
    let mut result = Map::new();
    result.insert("version".into(), version.unwrap_or(Value::Null));
    result.insert("source".into(), source);
    result.insert("current".into(), json!(current));
    result.insert("url".into(), json!(REPO_URL));
    result.insert("message".into(), json!(message));
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn opener(
        responses: Vec<Result<String, String>>,
    ) -> (
        impl Fn(&str, f64) -> Result<Vec<u8>, String>,
        std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    ) {
        let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = calls.clone();
        let queue = std::rc::Rc::new(std::cell::RefCell::new(
            std::collections::VecDeque::from(responses),
        ));
        (
            move |url: &str, _timeout: f64| -> Result<Vec<u8>, String> {
                sink.borrow_mut().push(url.to_string());
                match queue.borrow_mut().pop_front().unwrap_or_else(|| Err("no response".to_string())) {
                    Ok(text) => Ok(text.into_bytes()),
                    Err(message) => Err(message),
                }
            },
            calls,
        )
    }

    #[test]
    fn compares_numeric_segments() {
        assert_eq!(compare_versions(Some(&json!("3.9.20")), Some(&json!("3.9.9"))), 1);
        assert_eq!(compare_versions(Some(&json!("3.9")), Some(&json!("3.9.0"))), 0);
    }

    #[test]
    fn detects_update_from_releases() {
        let (op, _calls) = opener(vec![Ok(r#"{"tag_name":"v3.9.21"}"#.to_string())]);
        let result = check_for_update(Some(&json!("3.9.20")), true, &op, DEFAULT_TIMEOUT).unwrap();
        assert_eq!(result["version"], json!("3.9.21"));
        assert_eq!(result["source"], json!("releases"));
    }

    #[test]
    fn falls_back_to_main() {
        let (op, calls) = opener(vec![
            Err("no releases".to_string()),
            Ok("APP_VERSION = \"3.9.21\"".to_string()),
        ]);
        let result = check_for_update(Some(&json!("3.9.20")), true, &op, DEFAULT_TIMEOUT).unwrap();
        assert_eq!(result["source"], json!("main"));
        assert_eq!(calls.borrow()[0], RELEASES_API_URL);
        assert_eq!(calls.borrow()[1], MAIN_RAW_URL);
    }
}
