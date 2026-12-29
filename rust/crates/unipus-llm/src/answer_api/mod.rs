//! 官方答案接口（`unipus_helper/answer_api.py`）。
//!
//! 子模块按职责拆分：`jwt`（自签令牌 / openId）、`host`（主机白名单与脱敏）、`url`（播放器地址解析）、
//! `fetch`（拉取状态机）、`cache`（本地缓存）、`provider`（与主流程对接的 Provider）。

pub mod cache;
pub mod fetch;
pub mod host;
pub mod jwt;
pub mod provider;
pub mod url;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

pub use host::{redact_error_text, validate_answer_api_host};
pub use provider::OfficialAnswerProvider;
pub use url::parse_player_url;

/// 默认签名密钥（源码内置，公开可知）。
pub const DEFAULT_SECRET: &str = "a824b379f126b8b7aa5e33dee83fb0a05aa7462c";
/// JWT 的 `iss`。
pub const ISSUER: &str = "c4f772063dcfa98e9c50";
/// 默认接口基地址。
pub const DEFAULT_HOST: &str = "https://ucontent.unipus.cn";
/// 32 个 `0`：拿不到真实 openId 时的占位值。
pub const PLACEHOLDER_OPEN_ID: &str = "00000000000000000000000000000000";
/// 两次请求之间的最小间隔（秒）。
pub const MIN_REQUEST_INTERVAL: f64 = 0.8;
/// 拉取失败后的重试退避（秒）。
pub const RETRY_DELAYS: &[f64] = &[1.0, 3.0];
/// 本地缓存最多保留的任务数。
pub const MAX_CACHE_ENTRIES: usize = 500;
/// 接口路径前缀，后面拼 `/{instance}/{node}/default`。
pub const ANSWER_API_PATH: &str = "/course/api/v3/answer";
/// 服务器按北京时间计算日期串 k。
pub const CN_TZ_OFFSET_SECS: i32 = 8 * 3600;

/// 本机侧错误（签名、解密、地址解析等），区别于服务端返回的业务码。
#[derive(Debug, thiserror::Error)]
pub enum AnswerApiError {
    #[error("{0}")]
    Message(String),
    /// 缺少运行时依赖。Rust 版把 AES 内置了，正常不会出现，保留以兼容旧契约。
    #[error("{0}")]
    Dependency(String),
}

impl AnswerApiError {
    pub fn message(msg: impl Into<String>) -> Self {
        Self::Message(msg.into())
    }
}

pub type Result<T> = std::result::Result<T, AnswerApiError>;

static HEX32: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-fA-F]{32}$").unwrap());
static INSTANCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^course-[A-Za-z0-9:._+-]{1,180}$").unwrap());
static NODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{2,128}$").unwrap());

/// 业务码 → 提示文案。
/// 任务键：实例 ID + 节点 ID，缓存与日志统一用它标识一个任务。
pub fn task_key(instance: &str, node: &str) -> String {
    format!("{instance}|{node}")
}

pub fn code_message(code: i64) -> &'static str {
    match code {
        0 => "成功",
        2 => "该任务没有答案记录（taskId 可能取成了祖先节点）",
        100100 => "用户不存在（openId 不是 32 位十六进制）",
        100200 => "请求参数无效（openId 为空）",
        _ => "未知错误",
    }
}

pub fn is_valid_open_id(value: &str) -> bool {
    HEX32.is_match(value.trim())
}

/// 合法的 openId 原样返回，否则退回占位值。
pub fn normalize_open_id(value: &str) -> String {
    let text = value.trim();
    if is_valid_open_id(text) {
        text.to_owned()
    } else {
        PLACEHOLDER_OPEN_ID.to_owned()
    }
}

/// 日志用：只露出前 4 位。
pub fn mask_open_id(value: &str) -> String {
    if value.is_empty() {
        return "(空)".to_owned();
    }
    let head: String = value.chars().take(4).collect();
    if value.chars().count() > 4 {
        format!("{head}…")
    } else {
        "…".to_owned()
    }
}

fn is_valid_segment(text: &str, pattern: &Regex) -> bool {
    !text.is_empty() && !text.contains("..") && pattern.is_match(text)
}

pub fn is_valid_instance(value: &str) -> bool {
    is_valid_segment(value.trim(), &INSTANCE)
}

pub fn is_valid_node(value: &str) -> bool {
    is_valid_segment(value.trim(), &NODE)
}

/// 从一个大题的答案结构中取出各小题的答案列表；结构不合法返回 `None`。
///
/// `None` 表示"这道大题没法用"（调用方跳过），`Some(vec![])` 表示"没有小题"。
pub fn child_answers(item: &Value) -> Option<Vec<Vec<String>>> {
    let item = item.as_object()?;
    let raw = item.get("answer");
    let parsed: Value = match raw {
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
        Some(dict @ Value::Object(_)) => dict.clone(),
        _ => Value::Object(serde_json::Map::new()),
    };
    let payload = parsed.as_object()?;
    let children = match payload.get("children") {
        None | Some(Value::Null) => return Some(Vec::new()),
        Some(Value::Array(children)) => children,
        Some(_) => return None,
    };
    let mut result = Vec::with_capacity(children.len());
    for child in children {
        let child = child.as_object()?;
        let values = match child.get("answers") {
            None => Vec::new(),
            Some(Value::String(text)) => {
                if text.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![text.trim().to_owned()]
                }
            }
            Some(Value::Array(list)) => list
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_owned()))
                .filter(|s| !s.is_empty())
                .collect(),
            Some(Value::Null) => Vec::new(),
            Some(other) => {
                let text = scalar_to_string(other);
                if text.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![text.trim().to_owned()]
                }
            }
        };
        result.push(values);
    }
    Some(result)
}

/// Python 里 `str(v)` 对 dict/list 会变成 repr；这里只对标量做合理转换。
fn scalar_to_string(value: &Value) -> String {
    match value {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

/// 把大题列表压平成"每个小题一个答案（取小题组的第一项）"。
pub fn flatten_items(items: &[Value]) -> Vec<Option<String>> {
    let mut flat = Vec::new();
    for item in items {
        let Some(groups) = child_answers(item) else {
            continue;
        };
        for group in groups {
            flat.push(group.into_iter().next());
        }
    }
    flat
}

/// 小题组里每一项都非空才算客观题答案。
pub fn is_objective_answers(values: &[String]) -> bool {
    !values.is_empty() && values.iter().all(|v| !v.is_empty())
}
