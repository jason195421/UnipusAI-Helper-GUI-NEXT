//! Rust port of `unipus_helper/answer_api.py`.

use std::fs;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use aes::cipher::{ BlockDecrypt, KeyInit};
use aes::cipher::generic_array::GenericArray;
use aes::Aes128;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use url::Url;

use crate::json_util::{as_text, object, truthy, JsonMap};

pub const DEFAULT_SECRET: &str = "a824b379f126b8b7aa5e33dee83fb0a05aa7462c";
pub const ISSUER: &str = "c4f772063dcfa98e9c50";
pub const DEFAULT_HOST: &str = "https://ucontent.unipus.cn";
pub const PLACEHOLDER_OPEN_ID: &str = "00000000000000000000000000000000";
pub const KEY_PREFIX: &str = "1a2b3c4d";
pub const CIPHER_PREFIX: &str = "unipus.";
pub const MIN_REQUEST_INTERVAL: f64 = 0.8;
pub const RETRY_DELAYS: [f64; 2] = [1.0, 3.0];
pub const MAX_CACHE_ENTRIES: usize = 500;
pub const ANSWER_API_PATH: &str = "/course/api/v3/answer/{instance}/{node}/default";

static HEX32_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-fA-F]{32}$").unwrap());
static HEX_SEGMENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[0-9a-f]{12,}$").unwrap());
static COURSEWARE_NODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z]\d+[a-zA-Z0-9_-]*$").unwrap());
static INSTANCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^course-[A-Za-z0-9:._+-]{1,180}$").unwrap());
static NODE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{2,128}$").unwrap());
static SAFE_HOSTNAME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9.-]+$").unwrap());
static CONTROL_CHAR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\x00-\x1f\x7f]").unwrap());
static URL_IN_TEXT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[a-z][a-z0-9+.-]*://[^\s'"<>()]+"#).unwrap());
static JWT_IN_TEXT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b").unwrap()
});

#[derive(Debug, Clone)]
pub struct AnswerApiError(pub String);

impl std::fmt::Display for AnswerApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for AnswerApiError {}

fn err<T>(message: impl Into<String>) -> Result<T, AnswerApiError> {
    Err(AnswerApiError(message.into()))
}

pub fn is_valid_open_id(value: &Value) -> bool {
    match value {
        Value::String(text) => HEX32_RE.is_match(text.trim()),
        _ => false,
    }
}

pub fn normalize_open_id(value: &Value) -> String {
    let text = as_text(value);
    let trimmed = text.trim();
    if is_valid_open_id(&Value::String(trimmed.to_string())) {
        trimmed.to_string()
    } else {
        PLACEHOLDER_OPEN_ID.to_string()
    }
}

pub fn mask_open_id(value: &Value) -> String {
    let text = as_text(value);
    if text.is_empty() {
        return "(空)".to_string();
    }
    if text.chars().count() > 4 {
        format!("{}…", text.chars().take(4).collect::<String>())
    } else {
        "…".to_string()
    }
}

fn is_valid_instance(value: &Value) -> bool {
    let Value::String(text) = value else { return false };
    let trimmed = text.trim();
    !trimmed.is_empty() && !trimmed.contains("..") && INSTANCE_RE.is_match(trimmed)
}

fn is_valid_node(value: &Value) -> bool {
    let Value::String(text) = value else { return false };
    let trimmed = text.trim();
    !trimmed.is_empty() && !trimmed.contains("..") && NODE_RE.is_match(trimmed)
}

pub fn validate_answer_api_host(
    host: &Value,
    restrict_to_unipus: bool,
) -> Result<String, String> {
    let Value::String(raw) = host else {
        return Err("答案接口地址必须是字符串".to_string());
    };
    let cleaned = raw.trim();
    if cleaned.is_empty() {
        return Err("答案接口地址为空".to_string());
    }
    if CONTROL_CHAR_RE.is_match(cleaned) || cleaned.chars().any(|c| c.is_whitespace()) {
        return Err("答案接口地址包含非法控制或空白字符".to_string());
    }
    let parsed = Url::parse(cleaned).map_err(|_| "答案接口协议或地址无效".to_string())?;
    if parsed.scheme().to_lowercase() != "https" {
        return Err("答案接口仅允许使用 https:// 协议".to_string());
    }
    if parsed.username() != "" || parsed.password().is_some() || cleaned.contains('@') {
        return Err("答案接口地址不允许包含内嵌凭据".to_string());
    }
    if parsed.query().map(|q| !q.is_empty()).unwrap_or(false)
        || parsed.fragment().map(|f| !f.is_empty()).unwrap_or(false)
    {
        return Err("答案接口基地址不允许包含查询串或片段".to_string());
    }
    if !matches!(parsed.path(), "" | "/") {
        return Err("答案接口基地址不允许包含自定义路径".to_string());
    }
    let Some(hostname) = parsed.host_str() else {
        return Err("答案接口地址缺少主机名".to_string());
    };
    if restrict_to_unipus && hostname.parse::<IpAddr>().is_ok() {
        return Err("答案接口不允许直接指向 IP 地址".to_string());
    }
    if let Some(port) = parsed.port() {
        if !(1..=65535).contains(&port) {
            return Err("答案接口端口超出合法范围".to_string());
        }
    }
    let is_ip = hostname.parse::<IpAddr>().is_ok();
    let host_norm = if is_ip {
        if hostname.contains(':') {
            format!("[{}]", hostname)
        } else {
            hostname.to_string()
        }
    } else {
        let ascii = hostname.trim_end_matches('.').to_lowercase();
        if ascii.is_empty()
            || ascii.contains("..")
            || !SAFE_HOSTNAME_RE.is_match(&ascii)
        {
            return Err("答案接口主机名包含非法字符".to_string());
        }
        ascii
    };
    if restrict_to_unipus
        && host_norm != "unipus.cn"
        && !host_norm.ends_with(".unipus.cn")
    {
        return Err(format!(
            "答案接口仅允许访问 *.unipus.cn 域名，已拒绝：{}",
            host_norm
        ));
    }
    Ok(match parsed.port() {
        Some(port) => format!("https://{}:{}", host_norm, port),
        None => format!("https://{}", host_norm),
    })
}

pub fn redact_error_text(text: &str, secrets: &[&str]) -> String {
    let mut raw = text.to_string();
    for secret in secrets {
        if secret.len() >= 6 {
            raw = raw.replace(secret, "<redacted>");
        }
    }
    raw = URL_IN_TEXT_RE
        .replace_all(&raw, |caps: &regex::Captures| {
            let matched = &caps[0];
            match Url::parse(matched) {
                Ok(parts) => {
                    let host = parts.host_str().unwrap_or("<host>");
                    let mut path = parts.path().to_string();
                    if path.chars().count() > 64 {
                        path = path.chars().take(61).collect::<String>() + "...";
                    }
                    let query = if parts.query().map(|q| !q.is_empty()).unwrap_or(false) {
                        "?<redacted>"
                    } else {
                        ""
                    };
                    format!("{}://{}{}{}", parts.scheme(), host, path, query)
                }
                Err(_) => "<redacted-url>".to_string(),
            }
        })
        .into_owned();
    JWT_IN_TEXT_RE.replace_all(&raw, "<redacted-jwt>").into_owned()
}

pub fn build_token(
    open_id: &Value,
    secret: &str,
    issuer: &str,
    expires_ms: Option<i64>,
    now: f64,
) -> Result<String, AnswerApiError> {
    if secret.is_empty() {
        return err("答案接口签名密钥为空");
    }
    let ttl = expires_ms.unwrap_or(31_536_000_000);
    let mut header = Map::new();
    header.insert("typ".into(), json!("JWT"));
    header.insert("alg".into(), json!("HS256"));
    let mut payload = Map::new();
    payload.insert("open_id".into(), json!(normalize_open_id(open_id)));
    payload.insert("iss".into(), json!(issuer));
    payload.insert("name".into(), json!(""));
    payload.insert("email".into(), json!(""));
    payload.insert("administrator".into(), json!(false));
    payload.insert("exp".into(), json!((now * 1000.0) as i64 + ttl));
    payload.insert("aud".into(), json!("edx.unipus.cn"));
    let signing = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&Value::Object(header)).unwrap()),
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&Value::Object(payload)).unwrap())
    );
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(signing.as_bytes());
    Ok(format!(
        "{}.{}",
        signing,
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    ))
}

pub fn parse_player_url(url: &str) -> Result<(String, String), String> {
    let text = url.trim();
    if text.is_empty() {
        return Err("播放器地址为空".to_string());
    }
    let parsed = Url::parse(text).map_err(|_| "播放器地址无效".to_string())?;
    let fragment = percent_encoding::percent_decode_str(parsed.fragment().unwrap_or(""))
        .decode_utf8_lossy();
    let frag_path = fragment.split('?').next().unwrap_or("");
    let segments: Vec<&str> = frag_path
        .split(|c| matches!(c, '/' | '?' | '#'))
        .filter(|s| !s.is_empty())
        .collect();

    let instance = segments
        .iter()
        .find(|seg| is_valid_instance(&Value::String(seg.to_string())))
        .map(|s| s.to_string())
        .or_else(|| {
            for key in ["courseInstanceId", "course_instance_id", "courseId"] {
                for (k, value) in parsed.query_pairs() {
                    if k == key && is_valid_instance(&Value::String(value.to_string())) {
                        return Some(value.to_string());
                    }
                }
            }
            None
        })
        .ok_or_else(|| "地址里找不到课程实例 id（course-…）".to_string())?;

    let hexes: Vec<&str> = segments
        .iter()
        .copied()
        .filter(|seg| {
            HEX_SEGMENT_RE.is_match(seg)
                && is_valid_node(&Value::String(seg.to_string()))
        })
        .collect();
    if let Some(node) = hexes.last() {
        return Ok((instance, node.to_string()));
    }
    if let Some(pos) = segments.iter().position(|s| *s == "courseware") {
        let nodes: Vec<&str> = segments[pos + 1..]
            .iter()
            .copied()
            .filter(|seg| {
                COURSEWARE_NODE_RE.is_match(seg)
                    && is_valid_node(&Value::String(seg.to_string()))
            })
            .collect();
        if let Some(node) = nodes.last() {
            return Ok((instance, node.to_string()));
        }
    }
    Err("地址里找不到 taskId（12 位以上的 hex 段）".to_string())
}

pub fn open_id_from_token(token: &str) -> Option<String> {
    let decoded = percent_encoding::percent_decode_str(token.trim())
        .decode_utf8_lossy()
        .to_string();
    let text = if decoded.to_lowercase().starts_with("bearer ") {
        decoded[7..].trim().to_string()
    } else {
        decoded
    };
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    let padded = format!("{}{}", parts[1], "=".repeat((4 - parts[1].len() % 4) % 4));
    let claims = URL_SAFE_NO_PAD
        .decode(padded.as_bytes())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())?;
    let map = object(&claims)?;
    for key in ["openId", "open_id", "openid", "openID"] {
        if let Some(value) = map.get(key) {
            if is_valid_open_id(value) {
                return Some(as_text(value).trim().to_string());
            }
        }
    }
    None
}

fn hex_decode(text: &str) -> Result<Vec<u8>, ()> {
    if text.len() % 2 != 0 {
        return Err(());
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16).ok_or(())?;
        let lo = (pair[1] as char).to_digit(16).ok_or(())?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

pub fn decrypt_answers(data: &str, k: &str) -> Result<Vec<Value>, AnswerApiError> {
    if !data.starts_with(CIPHER_PREFIX) {
        return err("答案密文格式不正确（缺少 unipus. 前缀）");
    }
    let key = format!("{}{}", KEY_PREFIX, k);
    if key.len() != 16 {
        return err(format!("AES 密钥长度异常（{} 字节），k={:?}", key.len(), k));
    }
    let raw = hex_decode(&data[CIPHER_PREFIX.len()..])
        .map_err(|_| AnswerApiError("答案密文不是合法 hex".to_string()))?;
    if raw.is_empty() || raw.len() % 16 != 0 {
        return err("答案密文长度不是 AES 分组（16 字节）的整数倍");
    }
    let cipher = Aes128::new(GenericArray::from_slice(key.as_bytes()));
    let mut plain = Vec::with_capacity(raw.len());
    for chunk in raw.chunks_exact(16) {
        let mut block = GenericArray::clone_from_slice(chunk);
        cipher.decrypt_block(&mut block);
        plain.extend_from_slice(&block);
    }
    while plain.last() == Some(&0) {
        plain.pop();
    }
    let payload: Value = serde_json::from_slice(&plain)
        .map_err(|_| AnswerApiError("答案明文不是合法 JSON（k 可能已轮换）".to_string()))?;
    match payload {
        Value::Array(items) => Ok(items.into_iter().filter(|item| object(item).is_some()).collect()),
        _ => err("答案明文不是数组"),
    }
}

pub fn child_answers(item: &Value) -> Option<Vec<Vec<String>>> {
    let map = object(item)?;
    let payload = match map.get("answer") {
        Some(Value::String(raw)) => serde_json::from_str::<Value>(raw).ok()?,
        Some(value @ Value::Object(_)) => value.clone(),
        _ => Value::Object(Map::new()),
    };
    let payload = object(&payload)?;
    let children = match payload.get("children") {
        None | Some(Value::Null) => return Some(Vec::new()),
        Some(Value::Array(children)) => children,
        _ => return None,
    };
    let mut result = Vec::new();
    for child in children {
        let child = object(child)?;
        match child.get("answers") {
            None | Some(Value::Null) => result.push(Vec::new()),
            Some(Value::String(text)) => {
                let trimmed = text.trim();
                result.push(if trimmed.is_empty() { vec![] } else { vec![trimmed.to_string()] });
            }
            Some(Value::Array(values)) => {
                result.push(
                    values
                        .iter()
                        .filter(|v| !v.is_null())
                        .map(|v| as_text(v).trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                );
            }
            Some(value) => result.push(vec![as_text(value).trim().to_string()]),
        }
    }
    Some(result)
}

pub fn flatten_items(items: &[Value]) -> Vec<Option<String>> {
    let mut flat = Vec::new();
    for item in items {
        let Some(values) = child_answers(item) else { continue };
        for answers in values {
            flat.push(answers.first().cloned());
        }
    }
    flat
}

pub fn is_objective_answers(values: &[Vec<String>]) -> bool {
    !values.is_empty() && values.iter().all(|answer| !answer.is_empty())
}

pub fn default_cache_path() -> PathBuf {
    let root = std::env::var_os("UNIPUS_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    root.join(".cache").join("answer_api.json")
}

/// Convert a Unix day number into a proleptic Gregorian (year, month, day).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    (year, month as u32, day as u32)
}

fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

pub fn today_stamp(moment: Option<f64>) -> String {
    let clock = moment.unwrap_or_else(|| {
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
    });
    let shifted = clock as i64 + 8 * 3600;
    let days = shifted.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!("{:04}{:02}{:02}", year, month, day)
}

fn is_date_stamp(value: &str) -> bool {
    if value.len() != 8 || !value.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let year = value[0..4].parse::<i64>().unwrap_or(0);
    let month = value[4..6].parse::<u32>().unwrap_or(0);
    let day = value[6..8].parse::<u32>().unwrap_or(0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => return false,
    };
    (1..=max_day).contains(&day)
}

pub fn task_key(instance: &str, node: &str) -> String {
    format!("{}|{}", instance, node)
}

#[derive(Debug, Clone)]
pub struct AnswerCache {
    pub path: PathBuf,
    pub enabled: bool,
    max_entries: usize,
}

impl AnswerCache {
    pub fn new(path: Option<PathBuf>, enabled: bool, max_entries: usize) -> Self {
        Self {
            path: path.unwrap_or_else(default_cache_path),
            enabled,
            max_entries: max_entries.max(1),
        }
    }

    fn read(&self) -> JsonMap {
        if !self.enabled {
            return Map::new();
        }
        let Ok(text) = fs::read_to_string(&self.path) else { return Map::new() };
        let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&text) else {
            return Map::new();
        };
        if data.get("version").and_then(|v| v.as_i64()) != Some(1) {
            return Map::new();
        }
        match data.get("entries") {
            Some(Value::Object(entries)) => entries.clone(),
            _ => Map::new(),
        }
    }

    fn write(&self, entries: &JsonMap) {
        if !self.enabled {
            return;
        }
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut payload = Map::new();
        payload.insert("version".into(), json!(1));
        payload.insert("entries".into(), Value::Object(entries.clone()));
        let Ok(text) = serde_json::to_string(&Value::Object(payload)) else { return };
        let tmp = self.path.with_extension("tmp");
        if fs::write(&tmp, text).is_ok() {
            if self.path.exists() {
                let _ = fs::remove_file(&self.path);
            }
            let _ = fs::rename(&tmp, &self.path);
        }
    }

    pub fn get(&self, instance: &str, node: &str, k: Option<&str>, moment: Option<f64>) -> Option<JsonMap> {
        let stamp = k.map(|s| s.to_string()).unwrap_or_else(|| today_stamp(moment));
        let entries = self.read();
        let entry = object(entries.get(&task_key(instance, node))?)?;
        if as_text(entry.get("k").unwrap_or(&Value::Null)) != stamp {
            return None;
        }
        match entry.get("items") {
            Some(Value::Array(items)) if !items.is_empty() => Some(entry.clone()),
            _ => None,
        }
    }

    pub fn put(
        &self,
        instance: &str,
        node: &str,
        k: &str,
        items: &[Value],
        publish_version: &Value,
        moment: Option<f64>,
    ) {
        if !self.enabled {
            return;
        }
        let stamp = k.to_string();
        let today = today_stamp(moment);
        let entries = self.read();
        let mut cleaned = Map::new();
        for (key, value) in entries {
            let Some(entry) = object(&value) else { continue };
            let entry_k = as_text(entry.get("k").unwrap_or(&Value::Null));
            if is_date_stamp(&entry_k) && entry_k < today {
                continue;
            }
            cleaned.insert(key, value);
        }
        let mut record = Map::new();
        record.insert("k".into(), json!(stamp));
        record.insert("publish_version".into(), publish_version.clone());
        record.insert(
            "ts".into(),
            json!(moment.unwrap_or_else(|| {
                SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
            }) as i64),
        );
        record.insert("items".into(), Value::Array(items.to_vec()));
        cleaned.insert(task_key(instance, node), Value::Object(record));
        if cleaned.len() > self.max_entries {
            let mut pairs: Vec<(String, Value)> = cleaned.into_iter().collect();
            pairs.sort_by_key(|(_, value)| {
                object(value)
                    .and_then(|m| m.get("ts"))
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0)
            });
            let start = pairs.len() - self.max_entries;
            cleaned = pairs.into_iter().skip(start).collect();
        }
        self.write(&cleaned);
    }

    pub fn clear(&self) -> bool {
        if !self.enabled {
            return false;
        }
        self.write(&Map::new());
        true
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

pub trait GetClient {
    fn get(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout: f64,
    ) -> Result<HttpResponse, String>;
}

fn code_message(code: i64) -> String {
    match code {
        0 => "成功",
        2 => "该任务没有答案记录（taskId 可能取成了祖先节点）",
        100100 => "用户不存在（openId 不是 32 位十六进制）",
        100200 => "请求参数无效（openId 为空）",
        _ => "未知错误",
    }
    .to_string()
}

pub fn fetch_answers<C: GetClient>(
    instance: &str,
    node: &str,
    open_id: &Value,
    secret: &str,
    host: &str,
    timeout: f64,
    client: &C,
    retries: usize,
    sleep: &dyn Fn(f64),
    log: &dyn Fn(&str),
) -> JsonMap {
    let instance = instance.trim();
    let node = node.trim();
    let mut result = Map::new();
    if instance.is_empty() || node.is_empty() {
        result.insert("ok".into(), json!(false));
        result.insert("code".into(), json!(-1));
        result.insert("message".into(), json!("课程实例或任务节点为空"));
        return result;
    }
    if !is_valid_instance(&Value::String(instance.into()))
        || !is_valid_node(&Value::String(node.into()))
    {
        result.insert("ok".into(), json!(false));
        result.insert("code".into(), json!(-1));
        result.insert("message".into(), json!("课程实例或任务节点格式非法"));
        return result;
    }
    let safe_host = match validate_answer_api_host(&Value::String(host.into()), false) {
        Ok(host) => host,
        Err(message) => {
            result.insert("ok".into(), json!(false));
            result.insert("code".into(), json!(-1));
            result.insert("message".into(), json!(message));
            return result;
        }
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let token = match build_token(open_id, secret, ISSUER, None, now) {
        Ok(token) => token,
        Err(exc) => {
            result.insert("ok".into(), json!(false));
            result.insert("code".into(), json!(-1));
            result.insert("message".into(), json!(exc.0));
            return result;
        }
    };
    let url = format!(
        "{}{}",
        safe_host,
        ANSWER_API_PATH
            .replace("{instance}", &urlencode(instance, ":-_.+"))
            .replace("{node}", &urlencode(node, "-_"))
    );
    let headers = vec![
        ("x-annotator-auth-token".to_string(), token.clone()),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    let attempts = retries + 1;
    let mut last_error = String::new();
    let secrets = [secret.to_string(), as_text(open_id), token.clone()];
    let secret_refs: Vec<&str> = secrets.iter().map(|s| s.as_str()).collect();
    for attempt in 0..attempts {
        match client.get(&url, &headers, timeout) {
            Err(exc) => {
                last_error = redact_error_text(&format!("Exception: {}", exc), &secret_refs);
            }
            Ok(response) => {
                let status = response.status;
                if status == 200 {
                    let body: Value = match serde_json::from_slice(&response.body) {
                        Ok(body) => body,
                        Err(_) => {
                            result.insert("ok".into(), json!(false));
                            result.insert("code".into(), json!(status));
                            result.insert("message".into(), json!("响应不是 JSON"));
                            return result;
                        }
                    };
                    let Some(body) = object(&body) else {
                        result.insert("ok".into(), json!(false));
                        result.insert("code".into(), json!(status));
                        result.insert("message".into(), json!("响应结构异常"));
                        return result;
                    };
                    let code = body.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
                    if code != 0 {
                        let message = body
                            .get("message")
                            .filter(|v| !matches!(v, Value::Null))
                            .map(as_text)
                            .unwrap_or_else(|| code_message(code));
                        result.insert("ok".into(), json!(false));
                        result.insert("code".into(), json!(code));
                        result.insert("message".into(), json!(message));
                        return result;
                    }
                    let k = as_text(body.get("k").unwrap_or(&Value::Null));
                    let data = as_text(body.get("data").unwrap_or(&Value::Null));
                    let items = match decrypt_answers(&data, &k) {
                        Ok(items) => items,
                        Err(exc) => {
                            result.insert("ok".into(), json!(false));
                            result.insert("code".into(), json!(code));
                            result.insert("message".into(), json!(exc.0));
                            result.insert("k".into(), json!(k));
                            return result;
                        }
                    };
                    let flat = flatten_items(&items);
                    result.insert("ok".into(), json!(true));
                    result.insert("code".into(), json!(0));
                    result.insert("k".into(), json!(k));
                    result.insert(
                        "publish_version".into(),
                        body.get("publish_version").cloned().unwrap_or(Value::Null),
                    );
                    result.insert("items".into(), Value::Array(items));
                    result.insert(
                        "flat".into(),
                        Value::Array(flat.into_iter().map(|v| v.map(Value::String).unwrap_or(Value::Null)).collect()),
                    );
                    return result;
                }
                last_error = format!("HTTP {}", status);
                if (300..400).contains(&status) {
                    result.insert("ok".into(), json!(false));
                    result.insert("code".into(), json!(status));
                    result.insert("http_status".into(), json!(status));
                    result.insert(
                        "message".into(),
                        json!(format!("HTTP {}（答案接口拒绝重定向）", status)),
                    );
                    return result;
                }
                if matches!(status, 400 | 401 | 403 | 404) {
                    result.insert("ok".into(), json!(false));
                    result.insert("code".into(), json!(status));
                    result.insert("http_status".into(), json!(status));
                    result.insert(
                        "message".into(),
                        json!(format!("HTTP {}（签名、iss 或任务标识不正确）", status)),
                    );
                    return result;
                }
                if status < 500 {
                    result.insert("ok".into(), json!(false));
                    result.insert("code".into(), json!(status));
                    result.insert("http_status".into(), json!(status));
                    result.insert("message".into(), json!(last_error.clone()));
                    return result;
                }
            }
        }
        if attempt + 1 < attempts {
            let delay = RETRY_DELAYS[attempt.min(RETRY_DELAYS.len() - 1)];
            log(&format!("    答案接口请求失败（{}），{:.0}s 后重试", last_error, delay));
            sleep(delay);
        }
    }
    result.insert("ok".into(), json!(false));
    result.insert("code".into(), json!(-1));
    result.insert("message".into(), json!(format!("请求失败：{}", last_error)));
    result
}

fn urlencode(text: &str, safe: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || safe.contains(ch) {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct ProviderStats {
    pub requests: usize,
    pub cache_hits: usize,
    pub used: usize,
    pub fallback: usize,
}

pub struct OfficialAnswerProvider<C: GetClient> {
    pub enabled: bool,
    pub secret: String,
    pub host: String,
    pub timeout: f64,
    pub cache: AnswerCache,
    client: C,
    log: Box<dyn Fn(&str)>,
    sleep: Box<dyn Fn(f64)>,
    clock: Box<dyn Fn() -> f64>,
    configured_open_id: String,
    pub instance: String,
    pub node: String,
    pub task_url: String,
    pub k: String,
    pub publish_version: Value,
    pub items: Vec<Value>,
    pub flat: Vec<Option<String>>,
    pub open_id: String,
    pub open_id_source: String,
    pub active: bool,
    pub abandoned: bool,
    pub reason: String,
    pub stats: ProviderStats,
    cursor: usize,
    last_request: f64,
}

impl<C: GetClient> OfficialAnswerProvider<C> {
    pub fn new(
        config: &JsonMap,
        cache: AnswerCache,
        client: C,
        log: Box<dyn Fn(&str)>,
        sleep: Box<dyn Fn(f64)>,
        clock: Box<dyn Fn() -> f64>,
    ) -> Self {
        let enabled = truthy(config.get("answer_api_enabled"), true);
        let secret = as_text(config.get("answer_api_secret").unwrap_or(&Value::Null)).trim().to_string();
        let secret = if secret.is_empty() { DEFAULT_SECRET.to_string() } else { secret };
        let host = as_text(config.get("answer_api_host").unwrap_or(&Value::Null)).trim().to_string();
        let host = if host.is_empty() { DEFAULT_HOST.to_string() } else { host };
        let timeout = config
            .get("answer_api_timeout")
            .and_then(|v| v.as_f64())
            .unwrap_or(30.0);
        let timeout = timeout.min(120.0).max(5.0);
        let configured_open_id =
            as_text(config.get("answer_api_open_id").unwrap_or(&Value::Null)).trim().to_string();
        let reason = if enabled {
            "尚未准备".to_string()
        } else {
            "已在配置里关闭官方答案接口".to_string()
        };
        Self {
            enabled,
            secret,
            host,
            timeout,
            cache,
            client,
            log,
            sleep,
            clock,
            configured_open_id,
            instance: String::new(),
            node: String::new(),
            task_url: String::new(),
            k: String::new(),
            publish_version: Value::Null,
            items: Vec::new(),
            flat: Vec::new(),
            open_id: String::new(),
            open_id_source: String::new(),
            active: false,
            abandoned: false,
            reason,
            stats: ProviderStats {
                requests: 0,
                cache_hits: 0,
                used: 0,
                fallback: 0,
            },
            cursor: 0,
            last_request: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.instance.clear();
        self.node.clear();
        self.task_url.clear();
        self.k.clear();
        self.publish_version = Value::Null;
        self.items.clear();
        self.flat.clear();
        self.open_id.clear();
        self.open_id_source.clear();
        self.active = false;
        self.abandoned = false;
        self.cursor = 0;
    }

    fn resolve_open_id(&mut self, cookie_token: Option<&str>) {
        if is_valid_open_id(&Value::String(self.configured_open_id.clone())) {
            self.open_id = self.configured_open_id.trim().to_string();
            self.open_id_source = "config".to_string();
            return;
        }
        if let Some(token) = cookie_token.and_then(open_id_from_token) {
            self.open_id = token;
            self.open_id_source = "cookie".to_string();
            return;
        }
        self.open_id = PLACEHOLDER_OPEN_ID.to_string();
        self.open_id_source = "placeholder".to_string();
    }

    fn throttle(&mut self) {
        let now = (self.clock)();
        let elapsed = now - self.last_request;
        if elapsed > 0.0 && elapsed < MIN_REQUEST_INTERVAL {
            (self.sleep)(MIN_REQUEST_INTERVAL - elapsed);
        }
        self.last_request = (self.clock)();
    }

    pub fn prepare(
        &mut self,
        url: Option<&str>,
        cookie_token: Option<&str>,
        candidates: &[String],
    ) -> bool {
        self.reset();
        if !self.enabled {
            self.reason = "已在配置里关闭官方答案接口".to_string();
            return false;
        }
        let mut urls = vec![url.unwrap_or("").trim().to_string()];
        urls.extend(candidates.iter().map(|s| s.trim().to_string()));
        let mut instance = String::new();
        let mut node = String::new();
        let mut raw_url = String::new();
        let mut parse_error = String::new();
        for candidate in urls {
            if candidate.is_empty() {
                continue;
            }
            match parse_player_url(&candidate) {
                Ok((i, n)) => {
                    instance = i;
                    node = n;
                    raw_url = candidate;
                    break;
                }
                Err(exc) => {
                    if parse_error.is_empty() {
                        parse_error = exc;
                    }
                }
            }
        }
        if instance.is_empty() || node.is_empty() {
            self.reason = format!(
                "未能从当前地址解析任务：{}",
                if parse_error.is_empty() { "地址为空" } else { &parse_error }
            );
            return false;
        }
        self.instance = instance.clone();
        self.node = node.clone();
        self.task_url = raw_url;
        self.resolve_open_id(cookie_token);
        if let Some(cached) = self.cache.get(&instance, &node, None, None) {
            self.items = cached
                .get("items")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            self.flat = flatten_items(&self.items);
            self.k = as_text(cached.get("k").unwrap_or(&Value::Null));
            self.publish_version = cached.get("publish_version").cloned().unwrap_or(Value::Null);
            self.active = !self.items.is_empty();
            self.reason = if self.active { "命中本地缓存".to_string() } else { "缓存内容为空".to_string() };
            self.stats.cache_hits += 1;
            if self.active {
                (self.log)(&format!(
                    "    官方答案已就绪（命中缓存）：{} 个大题 / {} 个小题",
                    self.items.len(),
                    self.flat.len()
                ));
            }
            return self.active;
        }
        self.throttle();
        self.stats.requests += 1;
        let result = fetch_answers(
            &instance,
            &node,
            &Value::String(self.open_id.clone()),
            &self.secret,
            &self.host,
            self.timeout,
            &self.client,
            2,
            &*self.sleep,
            &*self.log,
        );
        if !truthy(result.get("ok"), false) {
            self.reason = as_text(result.get("message").unwrap_or(&Value::Null));
            self.active = false;
            return false;
        }
        self.items = result
            .get("items")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        self.flat = result
            .get("flat")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().map(|v| v.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        self.k = as_text(result.get("k").unwrap_or(&Value::Null));
        self.publish_version = result.get("publish_version").cloned().unwrap_or(Value::Null);
        self.active = !self.items.is_empty();
        self.reason = if self.active { "已取到答案".to_string() } else { "接口返回空答案".to_string() };
        if self.active {
            self.cache.put(
                &instance,
                &node,
                &self.k,
                &self.items,
                &self.publish_version,
                None,
            );
            (self.log)(&format!(
                "    官方答案已就绪：{} 个大题 / {} 个小题",
                self.items.len(),
                self.flat.len()
            ));
        }
        self.active
    }

    pub fn answers_at(&self, index: usize) -> Option<Vec<Vec<String>>> {
        if !self.active || index >= self.items.len() {
            return None;
        }
        child_answers(&self.items[index])
    }

    pub fn peek_aligned(&self, child_count: usize, lookahead: usize) -> Option<(usize, Vec<Vec<String>>)> {
        if !self.active || self.abandoned || child_count == 0 {
            return None;
        }
        let limit = self.items.len().min(self.cursor + lookahead + 1);
        for index in self.cursor..limit {
            let Some(values) = child_answers(&self.items[index]) else { continue };
            if values.len() == child_count {
                return Some((index, values));
            }
        }
        None
    }

    pub fn answers_for(
        &self,
        group_index: Option<usize>,
        child_count: usize,
        lookahead: usize,
    ) -> Option<(usize, Vec<Vec<String>>)> {
        if !self.active || self.abandoned || child_count == 0 {
            return None;
        }
        if let Some(index) = group_index {
            if let Some(values) = self.answers_at(index) {
                if values.len() == child_count && is_objective_answers(&values) {
                    return Some((index, values));
                }
                return None;
            }
        }
        self.peek_aligned(child_count, lookahead)
    }

    pub fn consume(&mut self, index: usize) {
        self.cursor = self.cursor.max(index + 1);
        self.stats.used += 1;
    }

    pub fn mark_fallback(&mut self) {
        self.stats.fallback += 1;
    }

    pub fn abandon(&mut self, reason: &str) {
        self.abandoned = true;
        if !reason.is_empty() {
            self.reason = reason.to_string();
            (self.log)(&format!("    官方答案接口本任务停用：{}；剩余题目交回 AI", reason));
        }
    }

    pub fn snapshot(&self) -> JsonMap {
        let mut map = Map::new();
        map.insert("enabled".into(), json!(self.enabled));
        map.insert("active".into(), json!(self.active));
        map.insert("abandoned".into(), json!(self.abandoned));
        map.insert("reason".into(), json!(self.reason.clone()));
        map.insert("instance".into(), json!(self.instance.clone()));
        map.insert("node".into(), json!(self.node.clone()));
        map.insert("k".into(), json!(self.k.clone()));
        map.insert("items".into(), json!(self.items.len()));
        map.insert("flat".into(), json!(self.flat.len()));
        map.insert("cursor".into(), json!(self.cursor));
        map.insert("open_id".into(), json!(mask_open_id(&Value::String(self.open_id.clone()))));
        map.insert("open_id_source".into(), json!(self.open_id_source.clone()));
        let mut stats = Map::new();
        stats.insert("requests".into(), json!(self.stats.requests));
        stats.insert("cache_hits".into(), json!(self.stats.cache_hits));
        stats.insert("used".into(), json!(self.stats.used));
        stats.insert("fallback".into(), json!(self.stats.fallback));
        map.insert("stats".into(), Value::Object(stats));
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jwt_structure_and_signature() {
        let token = build_token(
            &Value::String("a".repeat(32)),
            "test-signing-secret",
            ISSUER,
            Some(1000),
            1700000000.0,
        )
        .unwrap();
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        let header: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
        assert_eq!(header["typ"], "JWT");
        assert_eq!(header["alg"], "HS256");
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(b"test-signing-secret").unwrap();
        mac.update(format!("{}.{}", parts[0], parts[1]).as_bytes());
        assert_eq!(parts[2], URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()));
    }

    #[test]
    fn validates_host_rules() {
        assert_eq!(
            validate_answer_api_host(&Value::String("https://example.test/".into()), false).unwrap(),
            "https://example.test"
        );
        assert!(validate_answer_api_host(&Value::String("http://example.test".into()), false).is_err());
        assert!(validate_answer_api_host(&Value::String("https://user@example.test".into()), false).is_err());
        assert!(validate_answer_api_host(&Value::String("https://example.test/path".into()), false).is_err());
        assert!(validate_answer_api_host(&Value::String("https://evil.example.test".into()), true).is_err());
    }

    #[test]
    fn parses_player_url_variants() {
        let instance = "course-v2:demo+book+20260101";
        let node = "abcdef0123456789";
        let url = format!(
            "https://ucontent.unipus.cn/pc.html#/{}/courseware/111111111111/{}",
            instance, node
        );
        assert_eq!(parse_player_url(&url).unwrap(), (instance.to_string(), node.to_string()));
    }

    #[test]
    fn today_stamp_matches_beijing_time() {
        assert_eq!(today_stamp(Some(1_700_000_000.0)), "20231115");
        assert_eq!(today_stamp(Some(0.0)), "19700101");
        assert!(is_date_stamp("20240229"));
        assert!(!is_date_stamp("20230229"));
    }

    #[test]
    fn flattens_child_answers() {
        let item = json!({
            "answer": json!({"children": [{"answers": ["D"]}, {"answers": ["C"]}]}).to_string()
        });
        assert_eq!(child_answers(&item).unwrap(), vec![vec!["D"], vec!["C"]]);
        assert_eq!(flatten_items(&[item]), vec![Some("D".to_string()), Some("C".to_string())]);
    }
}
