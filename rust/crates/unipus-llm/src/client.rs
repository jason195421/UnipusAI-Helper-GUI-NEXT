//! OpenAI 兼容大模型客户端（对应 UnipusAI_Helper.py:1172-1581 的
//! OpenAICompatibleClient 及其辅助函数）。
//!
//! 行为与 Python 版保持一致：错误文案、降级顺序、预算边界（32768 / 4096）、
//! 历史保留条数（20）、阅读材料最短字符数（50）、材料指纹（md5 前 16 位）、
//! 退避（2^attempt + random）。
//!
//! 网络访问通过可注入的 ChatTransport 抽象；消息构造、降级判定、预算调整等
//! 纯逻辑均为可单测的自由函数。
//!
//! 与 Python 的已知差异（均为源码未定义或不可观察的部分）：
//! * Python 的 print 对应 tracing::info!，logger.error 对应 tracing::error!，
//!   DEBUG_MODE 打印以 config.debug_mode 为开关走 tracing::debug!。
//! * 错误响应体为 JSON 时的文本形式：Python 用 json.dumps(ensure_ascii=False)
//!   （键按出现顺序、分隔符为 ", " / ": "），这里用 serde_json 紧凑输出；
//!   该文本只用于子串特征判定与重新解析，不影响任何判定结果。
//! * Config.temperature 在 Rust 侧恒为 f64（Python 可能为 None 并发送 null）。
//! * 响应结构不合法（choices 为空、content 非字符串等）时按 Python 访问路径
//!   产生等价错误并进入重试；错误文案仅用于日志。

use std::collections::HashSet;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine;
use rand::Rng;
use reqwest::Client as HttpClient;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use unipus_core::Config;
use url::Url;

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// 错误摘要默认上限（MAX_AI_ERROR_SUMMARY）。
pub const MAX_AI_ERROR_SUMMARY: usize = 160;

/// ask() 打印失败摘要时的上限（_ai_error_summary(e, limit=200)）。
pub const ASK_ERROR_SUMMARY_LIMIT: usize = 200;

/// 预算下限：减半后不得低于此值（request_tokens > 4096 才继续减半）。
pub const MIN_BUDGET_TOKENS: u64 = 4096;

/// 预算上限，同时是 ask() 的起始预算下限（max(config.max_tokens, 32768)）。
pub const MAX_BUDGET_TOKENS: u64 = 32_768;

/// 对话历史只保留最近这么多条。
pub const MAX_CONVERSATION_HISTORY: usize = 20;

/// 阅读材料进入上下文所需的最短字符数。
pub const MIN_READING_PASSAGE_CHARS: usize = 50;

/// 材料指纹长度：md5 十六进制前 16 位。
pub const PASSAGE_HASH_LEN: usize = 16;

/// HTTP 超时（秒）。OpenAI SDK 默认 600 秒（源码未显式设置）。
pub const DEFAULT_HTTP_TIMEOUT_SECS: u64 = 600;

/// 字段级参数不支持的文本特征（_PARAM_FIELD_HINTS）。
pub const PARAM_FIELD_HINTS: [&str; 6] = [
    "max_completion_tokens",
    "unsupported parameter",
    "not supported",
    "unrecognized",
    "unknown parameter",
    "extra_forbidden",
];

/// temperature 不支持的文本特征（_TEMPERATURE_HINTS）。
pub const TEMPERATURE_HINTS: [&str; 8] = [
    "unsupported",
    "not supported",
    "only the default",
    "does not support",
    "not allowed",
    "cannot be",
    "must be 1",
    "invalid_value",
];

/// 预算数值超限的文本特征（_BUDGET_LIMIT_HINTS）。
pub const BUDGET_LIMIT_HINTS: [&str; 7] = [
    "max_tokens",
    "max_completion_tokens",
    "max output",
    "too large",
    "maximum context",
    "must be <=",
    "at most",
];

/// 地区受限的文本特征（_REGION_BLOCKED_HINTS）。
pub const REGION_BLOCKED_HINTS: [&str; 2] = [
    "unsupported_country_region_territory",
    "country, region, or territory not supported",
];

/// 接口无法识别图片的文本特征（_is_image_unsupported_error）。
pub const IMAGE_UNSUPPORTED_HINTS: [&str; 8] = [
    "image",
    "vision",
    "multimodal",
    "image_url",
    "unsupported content",
    "expected a string",
    "must be a string",
    "cannot unmarshal array",
];

/// 重试时追加到提示词末尾的简化要求（attempt > 0）。
pub const RETRY_PROMPT_SUFFIX: &str =
    "\n\n【重要】请直接给出最终答案，不要输出推理过程，不要解释。";

/// 系统提示词（逐字对应 SYSTEM_PROMPT）。
pub const SYSTEM_PROMPT: &str = r##"你是一个专业的英语教学助手，擅长分析英语题目。
请根据题目要求给出准确答案，注意区分不同题型：
- 词汇匹配题：根据英文选中文，或根据中文选英文
- 选词填空：选择最合适的单词填入
- 阅读理解：基于文章内容作答
- 听力选择题：基于音频转写内容作答
- 视频选择题：基于视频转写内容作答
- 排序题：根据材料出现顺序返回选项字母序列"##;

// ---------------------------------------------------------------------------
// 错误模型
// ---------------------------------------------------------------------------

/// 异常携带的响应体（对应 OpenAI SDK 异常的 body 属性）。
#[derive(Debug, Clone, PartialEq)]
pub enum ErrorBody {
    /// 解析成功的 JSON（Python 侧为 dict，经 json.dumps 转文本）。
    Json(Value),
    /// 无法解析为 JSON 的原始文本。
    Text(String),
}

/// 一次接口调用失败的完整信息，等价于 Python 捕获的异常对象。
///
/// * message — str(exc)，即异常的原始消息。
/// * status — HTTP 状态码（exc.status_code / exc.response.status_code）。
/// * body — exc.body。
/// * response_text — exc.response.text。
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct ChatError {
    pub message: String,
    pub status: Option<u16>,
    pub body: Option<ErrorBody>,
    pub response_text: Option<String>,
}

impl ChatError {
    /// 仅有消息文本的错误（如连接失败、响应解析失败）。
    pub fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: None,
            body: None,
            response_text: None,
        }
    }

    /// 带状态码但无响应体的错误（对应 SDK 抛出的 BadRequestError 等）。
    pub fn with_status(status: u16, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: Some(status),
            body: None,
            response_text: None,
        }
    }

    /// 由非 2xx HTTP 响应构造。消息格式与 OpenAI SDK 一致：
    /// "Error code: {status} - {响应体}"。
    pub fn http(status: u16, raw_body: &[u8]) -> Self {
        let text = String::from_utf8_lossy(raw_body).into_owned();
        let body = match serde_json::from_slice::<Value>(raw_body) {
            Ok(value) => ErrorBody::Json(value),
            Err(_) => ErrorBody::Text(text.clone()),
        };
        Self {
            message: format!("Error code: {status} - {text}"),
            status: Some(status),
            body: Some(body),
            response_text: Some(text),
        }
    }
}

/// 从错误 JSON 取 error.message / message / detail 文本（_ai_error_message）。
pub fn ai_error_message(payload: &Value) -> String {
    let Value::Object(map) = payload else {
        return String::new();
    };
    for key in ["message", "detail"] {
        if let Some(Value::String(value)) = map.get(key) {
            if !value.trim().is_empty() {
                return value.trim().to_string();
            }
        }
    }
    ai_error_message(map.get("error").unwrap_or(&Value::Null))
}

/// 尽力取出异常携带的响应体文本（_ai_error_body）：
/// body（JSON / 非空文本）> response.text（非空）> 空串。
pub fn ai_error_body(error: &ChatError) -> String {
    let body_text = match &error.body {
        Some(ErrorBody::Json(value)) if !value.is_null() => {
            Some(serde_json::to_string(value).unwrap_or_default())
        }
        Some(ErrorBody::Text(text)) if !text.trim().is_empty() => Some(text.clone()),
        _ => None,
    };
    if let Some(text) = body_text {
        return text;
    }
    if let Some(text) = &error.response_text {
        if !text.trim().is_empty() {
            return text.clone();
        }
    }
    String::new()
}

/// 异常全文 = 原始消息 + 响应体，非空部分以换行连接（_ai_error_text）。
pub fn ai_error_text(error: &ChatError) -> String {
    let body = ai_error_body(error);
    let mut parts: Vec<&str> = Vec::new();
    if !error.message.is_empty() {
        parts.push(&error.message);
    }
    if !body.is_empty() {
        parts.push(&body);
    }
    parts.join("\n")
}

/// 压缩空白后的单行错误摘要（_ai_error_summary）：
/// 优先 error.message，其次响应体原文，再次异常消息；按字符数截断到 limit。
pub fn ai_error_summary(error: &ChatError, limit: usize) -> String {
    let body = ai_error_body(error);
    let mut summary = String::new();
    if !body.is_empty() {
        summary = match serde_json::from_str::<Value>(&body) {
            Ok(payload) => ai_error_message(&payload),
            Err(_) => body,
        };
    }
    if summary.is_empty() {
        summary = error.message.clone();
    }
    collapse_whitespace(&summary).chars().take(limit).collect()
}

/// Python str.split() + join 的等价物：连续空白折叠为单个空格并去掉首尾空白。
fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 模型不支持 max_tokens 字段名（需改用 max_completion_tokens）。
pub fn rejects_max_tokens_field(text: &str) -> bool {
    let lowered = text.to_lowercase();
    lowered.contains("max_tokens") && contains_any(&lowered, &PARAM_FIELD_HINTS)
}

/// 模型不支持自定义 temperature（只接受默认值）。
pub fn rejects_temperature_field(text: &str) -> bool {
    let lowered = text.to_lowercase();
    lowered.contains("temperature") && contains_any(&lowered, &TEMPERATURE_HINTS)
}

/// 预算数值超限（字段名本身被支持），可减半后重试。
pub fn rejects_budget_value(text: &str) -> bool {
    let lowered = text.to_lowercase();
    if rejects_max_tokens_field(&lowered) {
        return false;
    }
    contains_any(&lowered, &BUDGET_LIMIT_HINTS)
}

/// 地区受限特征（HTTP 403 场景）。
pub fn is_region_blocked_text(text: &str) -> bool {
    contains_any(&text.to_lowercase(), &REGION_BLOCKED_HINTS)
}

/// 接口无法识别图片（_is_image_unsupported_error）：
/// 消息含图片特征词，且状态码缺失或属于 400/404/413/415/422。
pub fn is_image_unsupported_error(error: &ChatError) -> bool {
    let text = error.message.to_lowercase();
    if !contains_any(&text, &IMAGE_UNSUPPORTED_HINTS) {
        return false;
    }
    match error.status {
        None => true,
        Some(status) => matches!(status, 400 | 404 | 413 | 415 | 422),
    }
}

fn contains_any(lowered: &str, hints: &[&str]) -> bool {
    hints.iter().any(|hint| lowered.contains(hint))
}

// ---------------------------------------------------------------------------
// 消息与请求
// ---------------------------------------------------------------------------

/// 一条对话消息：role + content（纯文本或多模态片段列表）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: MessageContent,
}

/// 消息内容：字符串，或带图片的结构化片段列表。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

/// 多模态内容片段（type 标签取自 Python 字典的 "type" 键）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text { text: String },
    ImageUrl { image_url: ImageUrl },
}

/// 图片引用（data URL 或 http URL）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageUrl {
    pub url: String,
}

impl Message {
    pub fn new(role: &str, content: impl Into<MessageContent>) -> Self {
        Self {
            role: role.to_string(),
            content: content.into(),
        }
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self::new("system", MessageContent::Text(content.into()))
    }

    pub fn user_text(content: impl Into<String>) -> Self {
        Self::new("user", MessageContent::Text(content.into()))
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new("assistant", MessageContent::Text(content.into()))
    }

    /// 纯文本内容（多模态消息返回 None）。
    pub fn text(&self) -> Option<&str> {
        match &self.content {
            MessageContent::Text(text) => Some(text),
            MessageContent::Parts(_) => None,
        }
    }
}

impl MessageContent {
    /// 纯文本内容。
    pub fn text(content: impl Into<String>) -> Self {
        MessageContent::Text(content.into())
    }

    /// 文本 + 题目截图（PNG，base64 data URL）。
    pub fn with_image(text: impl Into<String>, png: &[u8]) -> Self {
        let url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(png)
        );
        MessageContent::Parts(vec![
            ContentPart::Text { text: text.into() },
            ContentPart::ImageUrl {
                image_url: ImageUrl { url },
            },
        ])
    }

    /// 调试预览（对应 Python 的 content[:300] + "..."）。
    pub fn preview(&self, limit: usize) -> String {
        match self {
            MessageContent::Text(text) => head(text, limit),
            MessageContent::Parts(parts) => {
                head(&serde_json::to_string(parts).unwrap_or_default(), limit)
            }
        }
    }
}

impl From<String> for MessageContent {
    fn from(value: String) -> Self {
        MessageContent::Text(value)
    }
}

impl From<&str> for MessageContent {
    fn from(value: &str) -> Self {
        MessageContent::Text(value.to_string())
    }
}

/// chat.completions 请求体（字段顺序与 Python 字典一致：
/// model, messages, max_tokens | max_completion_tokens, temperature）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<Message>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_completion_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
}

/// 按已记忆的降级策略构造请求参数（_chat_request_kwargs）。
pub fn chat_request_kwargs(
    model: &str,
    messages: Vec<Message>,
    temperature: f64,
    max_tokens: u64,
    use_max_completion_tokens: bool,
    omit_temperature: bool,
) -> ChatRequest {
    ChatRequest {
        model: model.to_string(),
        messages,
        max_tokens: (!use_max_completion_tokens).then_some(max_tokens),
        max_completion_tokens: use_max_completion_tokens.then_some(max_tokens),
        temperature: (!omit_temperature).then_some(temperature),
    }
}

/// chat.completions 成功响应（只建模本模块用到的字段）。
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ChatResponse {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub choices: Vec<Choice>,
    #[serde(default)]
    pub usage: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Choice {
    #[serde(default)]
    pub finish_reason: Option<String>,
    #[serde(default)]
    pub message: Option<ResponseMessage>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ResponseMessage {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub content: Option<Value>,
}

/// 解析后的回答：已 strip 的文本 + finish_reason。
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedAnswer {
    pub text: String,
    pub finish_reason: Option<String>,
}

impl ParsedAnswer {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

/// 解析 chat.completions 响应（对应 response.choices[0] 的访问路径）。
pub fn decode_chat_response(bytes: &[u8]) -> Result<ParsedAnswer, ChatError> {
    let response: ChatResponse = serde_json::from_slice(bytes).map_err(|error| {
        ChatError::message(format!("响应不是合法的 chat.completions JSON: {error}"))
    })?;
    let choice = response
        .choices
        .first()
        .ok_or_else(|| ChatError::message("list index out of range"))?;
    let finish_reason = choice.finish_reason.clone();
    let message = choice
        .message
        .as_ref()
        .ok_or_else(|| ChatError::message("'NoneType' object has no attribute 'message'"))?;
    let text = match &message.content {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.trim().to_string(),
        Some(other) => {
            return Err(ChatError::message(format!(
                "'{}' object has no attribute 'strip'",
                python_type_name(other)
            )))
        }
    };
    Ok(ParsedAnswer {
        text,
        finish_reason,
    })
}

fn python_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

// ---------------------------------------------------------------------------
// 传输层
// ---------------------------------------------------------------------------

/// 传输层返回的原始 HTTP 响应。
#[derive(Debug, Clone, PartialEq)]
pub struct ChatHttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl ChatHttpResponse {
    /// 由 JSON 值构造的响应体（测试与假传输使用）。
    pub fn json(status: u16, body: &Value) -> Self {
        Self {
            status,
            body: serde_json::to_vec(body).unwrap_or_default(),
        }
    }
}

/// chat.completions 传输抽象：网络层失败返回 Err，任何 HTTP 状态都作为 Ok 返回，
/// 由客户端统一分类（与 Python 在 ask 内捕获 SDK 异常的位置一致）。
#[async_trait]
pub trait ChatTransport: Send + Sync {
    async fn send(
        &self,
        api_key: &str,
        base_url: &str,
        request: &ChatRequest,
    ) -> Result<ChatHttpResponse, ChatError>;
}

/// 拼接 chat/completions 地址：与 OpenAI SDK 一致，base_url 补齐末尾斜杠后再做相对解析。
pub fn chat_completions_url(base_url: &str) -> Result<String, ChatError> {
    let mut base = Url::parse(base_url)
        .map_err(|error| ChatError::message(format!("无效的 base_url: {error}")))?;
    if !base.path().ends_with('/') {
        let path = format!("{}/", base.path());
        base.set_path(&path);
    }
    base.join("chat/completions")
        .map(|url| url.to_string())
        .map_err(|error| ChatError::message(format!("无效的 base_url: {error}")))
}

/// 基于 reqwest 的传输实现：Bearer 鉴权、JSON 请求体、native-tls。
#[derive(Debug, Clone)]
pub struct ReqwestChatTransport {
    http: HttpClient,
    timeout: Duration,
}

impl ReqwestChatTransport {
    pub fn new(timeout: Duration) -> Self {
        let http = HttpClient::builder()
            .timeout(timeout)
            .build()
            .expect("初始化 reqwest 客户端失败");
        Self { http, timeout }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

impl Default for ReqwestChatTransport {
    fn default() -> Self {
        Self::new(Duration::from_secs(DEFAULT_HTTP_TIMEOUT_SECS))
    }
}

#[async_trait]
impl ChatTransport for ReqwestChatTransport {
    async fn send(
        &self,
        api_key: &str,
        base_url: &str,
        request: &ChatRequest,
    ) -> Result<ChatHttpResponse, ChatError> {
        let url = chat_completions_url(base_url)?;
        let response = self
            .http
            .post(&url)
            .bearer_auth(api_key)
            .header(reqwest::header::ACCEPT, "application/json")
            .json(request)
            .send()
            .await
            .map_err(transport_error)?;
        let status = response.status().as_u16();
        let body = response.bytes().await.map_err(transport_error)?;
        Ok(ChatHttpResponse {
            status,
            body: body.to_vec(),
        })
    }
}

fn transport_error(error: reqwest::Error) -> ChatError {
    // 不带 URL：避免地址中的字样误触发图片特征词判定。
    ChatError::message(error.without_url().to_string())
}

/// 停止信号（对应 threading.Event）。
pub trait StopSignal: Send + Sync {
    fn is_set(&self) -> bool;
}

/// 基于原子布尔的停止信号。
#[derive(Debug, Default, Clone)]
pub struct StopFlag {
    set: Arc<AtomicBool>,
}

impl StopFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self) {
        self.set.store(true, Ordering::SeqCst);
    }

    pub fn clear(&self) {
        self.set.store(false, Ordering::SeqCst);
    }

    pub fn is_set(&self) -> bool {
        self.set.load(Ordering::SeqCst)
    }
}

impl StopSignal for StopFlag {
    fn is_set(&self) -> bool {
        StopFlag::is_set(self)
    }
}

/// 重试退避等待抽象（对应 time.sleep / Event.wait）。
#[async_trait]
pub trait RetryWaiter: Send + Sync {
    /// 等待 delay 秒；若 stop 在等待期间被置位则提前返回 true（对应 Event.wait(delay)）。
    async fn wait(&self, delay: f64, stop: Option<&dyn StopSignal>) -> bool;
}

/// 默认等待器：每 50ms 轮询一次停止信号。
#[derive(Debug, Default, Clone, Copy)]
pub struct TokioRetryWaiter;

#[async_trait]
impl RetryWaiter for TokioRetryWaiter {
    async fn wait(&self, delay: f64, stop: Option<&dyn StopSignal>) -> bool {
        let deadline = Instant::now() + Duration::from_secs_f64(delay.max(0.0));
        loop {
            if let Some(stop) = stop {
                if stop.is_set() {
                    return true;
                }
            }
            if Instant::now() >= deadline {
                return false;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            tokio::time::sleep(remaining.min(Duration::from_millis(50))).await;
        }
    }
}

/// 测试用等待器：不等待，直接返回停止信号当前状态。
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopRetryWaiter;

#[async_trait]
impl RetryWaiter for NoopRetryWaiter {
    async fn wait(&self, _delay: f64, stop: Option<&dyn StopSignal>) -> bool {
        stop.map(|signal| signal.is_set()).unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// 纯逻辑：降级记忆、预算、消息构造
// ---------------------------------------------------------------------------

/// 同一次 ask() 内各字段降级是否已用过（每类最多一次）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DowngradeFlags {
    pub max_tokens: bool,
    pub temperature: bool,
}

/// 参数兼容记忆（_use_max_completion_tokens / _omit_temperature / _param_signature）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParamMemory {
    pub use_max_completion_tokens: bool,
    pub omit_temperature: bool,
    signature: Option<(String, String)>,
}

impl ParamMemory {
    pub fn signature(&self) -> Option<&(String, String)> {
        self.signature.as_ref()
    }

    /// 接口地址或模型变更后清空参数降级记忆（_sync_param_policy）；返回是否发生重置。
    pub fn sync(&mut self, base_url: &str, model: &str) -> bool {
        let signature = (base_url.to_string(), model.to_string());
        if self.signature.as_ref() == Some(&signature) {
            return false;
        }
        self.use_max_completion_tokens = false;
        self.omit_temperature = false;
        self.signature = Some(signature);
        true
    }
}

/// 字段级参数降级的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamDowngrade {
    MaxTokensField,
    Temperature,
}

impl ParamDowngrade {
    /// Python 在记忆降级策略时打印的提示。
    pub fn message(self) -> &'static str {
        match self {
            ParamDowngrade::MaxTokensField => {
                "    接口不支持 max_tokens，改用 max_completion_tokens 重试"
            }
            ParamDowngrade::Temperature => "    接口不支持自定义 temperature，省略该参数重试",
        }
    }
}

/// 字段级参数不支持时记忆策略（_apply_param_downgrade），同一请求中每类最多降级一次。
pub fn apply_param_downgrade(
    error_text: &str,
    downgraded: &mut DowngradeFlags,
    memory: &mut ParamMemory,
) -> Option<ParamDowngrade> {
    if !downgraded.max_tokens && rejects_max_tokens_field(error_text) {
        downgraded.max_tokens = true;
        memory.use_max_completion_tokens = true;
        return Some(ParamDowngrade::MaxTokensField);
    }
    if !downgraded.temperature && rejects_temperature_field(error_text) {
        downgraded.temperature = true;
        memory.omit_temperature = true;
        return Some(ParamDowngrade::Temperature);
    }
    None
}

/// 请求阶段对一次失败的处理决定（ask 内层 while 循环的分支）。
#[derive(Debug, Clone, PartialEq)]
pub enum ErrorAction {
    /// 接口拒绝图片，改用纯文本重试。
    ImageDowngraded,
    /// 图片为必需但接口无法识别，停止作答。
    Abort,
    ParamDowngraded(ParamDowngrade),
    BudgetHalved {
        from: u64,
        to: u64,
    },
    Fail(ChatError),
}

/// 按与 Python 相同的顺序分类请求错误：图片 > 字段降级 > 预算减半 > 抛出。
pub fn classify_request_error(
    error: ChatError,
    screenshot_present: bool,
    require_image: bool,
    downgraded: &mut DowngradeFlags,
    memory: &mut ParamMemory,
    request_tokens: u64,
) -> ErrorAction {
    if screenshot_present && is_image_unsupported_error(&error) {
        return if require_image {
            ErrorAction::Abort
        } else {
            ErrorAction::ImageDowngraded
        };
    }
    let error_text = ai_error_text(&error);
    if let Some(kind) = apply_param_downgrade(&error_text, downgraded, memory) {
        return ErrorAction::ParamDowngraded(kind);
    }
    if rejects_budget_value(&error_text) && request_tokens > MIN_BUDGET_TOKENS {
        return ErrorAction::BudgetHalved {
            from: request_tokens,
            to: request_tokens / 2,
        };
    }
    ErrorAction::Fail(error)
}

/// ask() 的起始预算：max(config.max_tokens, 32768)。
pub fn initial_max_tokens(config_max_tokens: i64) -> u64 {
    config_max_tokens.max(MAX_BUDGET_TOKENS as i64) as u64
}

/// 空答案且 finish_reason=length 时的预算翻倍：min(max_tokens * 2, 32768)。
pub fn grow_budget(max_tokens: u64) -> u64 {
    max_tokens.saturating_mul(2).min(MAX_BUDGET_TOKENS)
}

/// 退避时长：2^attempt + jitter（jitter 取 [0, 1) 随机数）。
pub fn backoff_delay(attempt: usize, jitter: f64) -> f64 {
    let exponent = attempt.min(62) as u32;
    (1u64 << exponent) as f64 + jitter
}

/// 第 attempt 次尝试（从 0 起）使用的提示词；attempt > 0 追加简化要求。
pub fn retry_prompt(prompt: &str, attempt: usize) -> String {
    if attempt > 0 {
        format!("{prompt}{RETRY_PROMPT_SUFFIX}")
    } else {
        prompt.to_string()
    }
}

/// 构造本轮 user 消息；有截图时为 [text, image_url] 片段列表。
pub fn build_user_message(ask_prompt: &str, screenshot: Option<&[u8]>) -> Message {
    match screenshot {
        Some(png) if !png.is_empty() => {
            Message::new("user", MessageContent::with_image(ask_prompt, png))
        }
        _ => Message::user_text(ask_prompt),
    }
}

/// 拼装请求消息：system、材料、历史、本轮 user。
pub fn assemble_messages(
    system_prompt: &str,
    material: &[Message],
    history: &[Message],
    user: Message,
) -> Vec<Message> {
    let mut messages = Vec::with_capacity(2 + material.len() + history.len());
    messages.push(Message::system(system_prompt));
    messages.extend(material.iter().cloned());
    messages.extend(history.iter().cloned());
    messages.push(user);
    messages
}

/// 历史只保留最近 MAX_CONVERSATION_HISTORY 条。
pub fn retain_recent_history(history: &mut Vec<Message>) {
    if history.len() > MAX_CONVERSATION_HISTORY {
        let drop = history.len() - MAX_CONVERSATION_HISTORY;
        history.drain(..drop);
    }
}

/// 材料指纹：md5(content) 十六进制前 16 位。
pub fn passage_hash(content: &str) -> String {
    use md5::{Digest, Md5};
    let digest = Md5::digest(content.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex[..PASSAGE_HASH_LEN].to_string()
}

/// 材料是否进入上下文：非空、非纯空白；阅读材料还需 >= 50 个字符。
pub fn context_accepted(content: &str, label: &str) -> bool {
    !(content.is_empty()
        || content.trim().is_empty()
        || (label == "阅读材料" && content.chars().count() < MIN_READING_PASSAGE_CHARS))
}

/// 新材料对应的两条消息（user 材料正文 + assistant 确认）。
pub fn context_messages(
    label: &str,
    ack_label: &str,
    material_index: usize,
    content: &str,
) -> [Message; 2] {
    [
        Message::user_text(format!(
            "【{label} {material_index}】\n\n{content}\n\n请理解以上内容，等待后续问题。"
        )),
        Message::assistant(format!(
            "我已理解{ack_label} {material_index}。请提出问题。"
        )),
    ]
}

/// 按字符数截取前 limit 个字符，超长时追加 "..."（对应 Python 切片）。
pub fn head(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

fn finish_reason_text(finish_reason: &Option<String>) -> &str {
    finish_reason.as_deref().unwrap_or("None")
}

// ---------------------------------------------------------------------------
// 客户端
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct ClientState {
    config: Config,
    enabled: bool,
    conversation_history: Vec<Message>,
    material_messages: Vec<Message>,
    current_chapter_id: Option<String>,
    accumulated_passages: HashSet<String>,
    memory: ParamMemory,
}

/// 一次 ask() 内各次尝试共享的上下文快照。
struct AttemptContext<'a> {
    model: String,
    base_url: String,
    api_key: String,
    temperature: f64,
    debug: bool,
    stop: Option<&'a dyn StopSignal>,
    memory: ParamMemory,
}

#[derive(Debug, Clone, PartialEq)]
enum AttemptOutcome {
    Answer(String),
    /// 空答案且 finish_reason 不是 length。
    Empty(Option<String>),
    /// 空答案、finish_reason=length，且已是最后一次尝试。
    LengthExhausted,
    /// 空答案、finish_reason=length，以更大预算重试。
    LengthRetry(u64),
    /// 停止作答（用户取消或必需的图片被接口拒绝）。
    Abort,
}

/// ask() 的可选参数，默认值与 Python 签名一致。
pub struct AskOptions<'a> {
    pub prompt: &'a str,
    pub retry_count: usize,
    pub stop: Option<&'a dyn StopSignal>,
    pub screenshot: Option<&'a [u8]>,
    pub remember: bool,
    pub require_image: bool,
}

impl<'a> AskOptions<'a> {
    pub fn new(prompt: &'a str) -> Self {
        Self {
            prompt,
            retry_count: 3,
            stop: None,
            screenshot: None,
            remember: true,
            require_image: false,
        }
    }

    pub fn retry_count(mut self, retry_count: usize) -> Self {
        self.retry_count = retry_count;
        self
    }

    pub fn stop(mut self, stop: &'a dyn StopSignal) -> Self {
        self.stop = Some(stop);
        self
    }

    pub fn screenshot(mut self, screenshot: Option<&'a [u8]>) -> Self {
        self.screenshot = screenshot;
        self
    }

    pub fn remember(mut self, remember: bool) -> Self {
        self.remember = remember;
        self
    }

    pub fn require_image(mut self, require_image: bool) -> Self {
        self.require_image = require_image;
        self
    }
}

impl fmt::Debug for AskOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AskOptions")
            .field("prompt", &self.prompt)
            .field("retry_count", &self.retry_count)
            .field("stop", &self.stop.is_some())
            .field("screenshot", &self.screenshot.map(<[u8]>::len))
            .field("remember", &self.remember)
            .field("require_image", &self.require_image)
            .finish()
    }
}

/// OpenAI 兼容客户端（OpenAICompatibleClient）。
pub struct OpenAICompatibleClient {
    state: Mutex<ClientState>,
    transport: Arc<dyn ChatTransport>,
    waiter: Arc<dyn RetryWaiter>,
}

impl OpenAICompatibleClient {
    /// 使用默认 reqwest 传输创建客户端。
    pub fn new(config: Config) -> Self {
        Self::with_deps(
            config,
            Arc::new(ReqwestChatTransport::default()),
            Arc::new(TokioRetryWaiter),
        )
    }

    /// 注入传输实现（单测用假传输），等待器为默认的轮询实现。
    pub fn with_transport(config: Config, transport: Arc<dyn ChatTransport>) -> Self {
        Self::with_deps(config, transport, Arc::new(TokioRetryWaiter))
    }

    /// 同时注入传输与退避等待器。
    pub fn with_deps(
        config: Config,
        transport: Arc<dyn ChatTransport>,
        waiter: Arc<dyn RetryWaiter>,
    ) -> Self {
        let enabled = Self::enabled_from_config(&config);
        Self {
            state: Mutex::new(ClientState {
                enabled,
                config,
                conversation_history: Vec::new(),
                material_messages: Vec::new(),
                current_chapter_id: None,
                accumulated_passages: HashSet::new(),
                memory: ParamMemory::default(),
            }),
            transport,
            waiter,
        }
    }

    /// 是否已配置 AI 接口（api_key / base_url / model 去空白后均非空）。
    pub fn enabled_from_config(config: &Config) -> bool {
        !(config.api_key.trim().is_empty()
            || config.base_url.trim().is_empty()
            || config.model.trim().is_empty())
    }

    fn lock(&self) -> MutexGuard<'_, ClientState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn config(&self) -> Config {
        self.lock().config.clone()
    }

    /// 替换配置。enabled 在构造时已确定，与 Python 一致，不随之重算。
    pub fn set_config(&self, config: Config) {
        self.lock().config = config;
    }

    pub fn enabled(&self) -> bool {
        self.lock().enabled
    }

    pub fn conversation_history(&self) -> Vec<Message> {
        self.lock().conversation_history.clone()
    }

    pub fn set_conversation_history(&self, history: Vec<Message>) {
        self.lock().conversation_history = history;
    }

    pub fn material_messages(&self) -> Vec<Message> {
        self.lock().material_messages.clone()
    }

    pub fn accumulated_passages(&self) -> HashSet<String> {
        self.lock().accumulated_passages.clone()
    }

    pub fn current_chapter_id(&self) -> Option<String> {
        self.lock().current_chapter_id.clone()
    }

    pub fn param_memory(&self) -> ParamMemory {
        self.lock().memory.clone()
    }

    /// 记录章节 id（不清空任何上下文）。
    pub fn start_new_chapter(&self, chapter_id: &str) {
        self.lock().current_chapter_id = Some(chapter_id.to_string());
        info!(" 记录章节: {}", head(chapter_id, 50));
    }

    /// 强制重置：清空历史、材料与材料指纹，并切换章节。
    pub fn force_reset(&self, chapter_id: &str) {
        {
            let mut state = self.lock();
            state.conversation_history = Vec::new();
            state.material_messages = Vec::new();
            state.current_chapter_id = Some(chapter_id.to_string());
            state.accumulated_passages = HashSet::new();
        }
        info!(" 强制重置章节: {}", head(chapter_id, 50));
    }

    /// 新增阅读材料（少于 50 字符的材料跳过）。
    pub fn add_passage_if_new(&self, passage: &str) -> bool {
        self.add_context_if_new(passage, "阅读材料", "材料")
    }

    /// 新增听力音频转写。
    pub fn add_audio_transcript_if_new(&self, transcript: &str) -> bool {
        self.add_context_if_new(transcript, "听力音频转写", "音频转写")
    }

    /// 新增视频转写。
    pub fn add_video_transcript_if_new(&self, transcript: &str) -> bool {
        self.add_context_if_new(transcript, "视频转写", "视频转写")
    }

    /// 去重地加入上下文材料（_add_context_if_new）。
    pub fn add_context_if_new(&self, content: &str, label: &str, ack_label: &str) -> bool {
        if !context_accepted(content, label) {
            return false;
        }
        let hash = passage_hash(content);
        let mut state = self.lock();
        if state.accumulated_passages.contains(&hash) {
            info!("    {ack_label}已存在，跳过");
            return false;
        }
        state.accumulated_passages.insert(hash);
        let material_index = state.accumulated_passages.len();
        let [user, assistant] = context_messages(label, ack_label, material_index, content);
        state.material_messages.push(user);
        state.material_messages.push(assistant);
        info!(
            "    新增{ack_label}（{}字符），当前共{}份上下文",
            content.chars().count(),
            state.accumulated_passages.len()
        );
        true
    }

    /// 以默认参数向大模型提问：重试 3 次、记住历史、不要求截图。
    pub async fn ask(&self, prompt: &str) -> Option<String> {
        self.ask_with(AskOptions::new(prompt)).await
    }

    /// 完整提问状态机（对应 Python ask）。
    pub async fn ask_with(&self, options: AskOptions<'_>) -> Option<String> {
        let (enabled, history_len) = {
            let state = self.lock();
            (state.enabled, state.conversation_history.len())
        };
        if !enabled {
            info!("    未配置 AI 接口，无法调用大模型作答");
            return None;
        }
        // Python 的 if screenshot 对空字节串同样为假。
        let mut screenshot = options.screenshot.filter(|png| !png.is_empty());
        if options.require_image && screenshot.is_none() {
            info!("   需要题目图片上下文但截图不可用，停止作答");
            return None;
        }
        info!("当前ai对话历史共{history_len}条");
        let (mut ctx, config_max_tokens) = {
            let mut state = self.lock();
            let (base_url, model, api_key) = (
                state.config.base_url.clone(),
                state.config.model.clone(),
                state.config.api_key.clone(),
            );
            state.memory.sync(&base_url, &model);
            let ctx = AttemptContext {
                model,
                base_url,
                api_key,
                temperature: state.config.temperature,
                debug: state.config.debug_mode,
                stop: options.stop,
                memory: state.memory.clone(),
            };
            (ctx, state.config.max_tokens)
        };
        let mut max_tokens = initial_max_tokens(config_max_tokens);
        let mut downgraded = DowngradeFlags::default();
        let retry_count = options.retry_count;
        for attempt in 0..retry_count {
            if let Some(stop) = options.stop {
                if stop.is_set() {
                    return None;
                }
            }
            let outcome = self
                .attempt(
                    &mut ctx,
                    attempt,
                    retry_count,
                    options.prompt,
                    options.require_image,
                    &mut screenshot,
                    &mut max_tokens,
                    &mut downgraded,
                )
                .await;
            self.lock().memory = ctx.memory.clone();
            match outcome {
                Ok(AttemptOutcome::Answer(answer)) => {
                    if options.remember {
                        let mut state = self.lock();
                        state
                            .conversation_history
                            .push(Message::user_text(options.prompt));
                        state.conversation_history.push(Message::assistant(&answer));
                        retain_recent_history(&mut state.conversation_history);
                    }
                    info!("AI回答: {answer}");
                    return Some(answer);
                }
                Ok(AttemptOutcome::Abort) => return None,
                Ok(AttemptOutcome::Empty(finish_reason)) => {
                    info!(
                        "模型返回空内容（finish_reason={}）",
                        finish_reason_text(&finish_reason)
                    );
                    return None;
                }
                Ok(AttemptOutcome::LengthExhausted) => {
                    info!("推理耗尽 token，已达到最大重试次数");
                    return None;
                }
                Ok(AttemptOutcome::LengthRetry(tokens)) => {
                    info!(
                        "推理耗尽 token（finish_reason=length），使用 max_tokens={tokens} 和简化问法重试"
                    );
                }
                Err(error) => {
                    if ctx.debug {
                        debug!(" [DEBUG] API 调用异常详情: {error:?}");
                    }
                    if attempt + 1 < retry_count {
                        let delay = backoff_delay(attempt, rand::rng().random::<f64>());
                        if self.waiter.wait(delay, options.stop).await {
                            return None;
                        }
                    }
                    if is_region_blocked_text(&ai_error_text(&error)) {
                        info!(
                            "   当前网络/代理地区不受支持（HTTP 403），请更换网络或代理节点后重试"
                        );
                    }
                    info!(
                        "AI调用失败: {}",
                        ai_error_summary(&error, ASK_ERROR_SUMMARY_LIMIT)
                    );
                    error!("详细错误: {}", error.message);
                }
            }
        }
        None
    }

    /// 一次尝试：构造消息、发送请求（含图片 / 字段 / 预算降级的内层重试）、解析回答。
    #[allow(clippy::too_many_arguments)]
    async fn attempt<'a>(
        &self,
        ctx: &mut AttemptContext<'a>,
        attempt: usize,
        retry_count: usize,
        prompt: &str,
        require_image: bool,
        screenshot: &mut Option<&'a [u8]>,
        max_tokens: &mut u64,
        downgraded: &mut DowngradeFlags,
    ) -> Result<AttemptOutcome, ChatError> {
        let ask_prompt = retry_prompt(prompt, attempt);
        let user_message = build_user_message(&ask_prompt, *screenshot);
        let mut messages = {
            let state = self.lock();
            assemble_messages(
                SYSTEM_PROMPT,
                &state.material_messages,
                &state.conversation_history,
                user_message,
            )
        };
        if ctx.debug {
            let separator = "=".repeat(60);
            debug!("{separator}");
            debug!(" [DEBUG] API 请求详情");
            debug!("   base_url: {}", ctx.base_url);
            debug!("   model:    {}", ctx.model);
            debug!("   temperature: {}", ctx.temperature);
            debug!("   max_tokens:  {max_tokens}");
            debug!("   消息条数: {}", messages.len());
            for (index, message) in messages.iter().enumerate() {
                debug!(
                    "   [{index}] {}: {}",
                    message.role,
                    message.content.preview(300)
                );
            }
            debug!("{separator}");
        }
        let shot = screenshot
            .map(|png| format!("，附截图 {} KB", png.len() / 1024))
            .unwrap_or_default();
        info!(
            "【请求】已向 AI 发送请求（{} 字{shot}，max_tokens={max_tokens}，第 {}/{} 次），等待 {} 返回...",
            ask_prompt.chars().count(),
            attempt + 1,
            retry_count,
            ctx.model
        );
        let request_started = Instant::now();
        let mut request_tokens = *max_tokens;
        let parsed = loop {
            if let Some(stop) = ctx.stop {
                if stop.is_set() {
                    return Ok(AttemptOutcome::Abort);
                }
            }
            let request = chat_request_kwargs(
                &ctx.model,
                messages.clone(),
                ctx.temperature,
                request_tokens,
                ctx.memory.use_max_completion_tokens,
                ctx.memory.omit_temperature,
            );
            let result = match self
                .transport
                .send(&ctx.api_key, &ctx.base_url, &request)
                .await
            {
                Ok(http) if (200..300).contains(&http.status) => decode_chat_response(&http.body),
                Ok(http) => Err(ChatError::http(http.status, &http.body)),
                Err(error) => Err(error),
            };
            match result {
                Ok(parsed) => break parsed,
                Err(error) => {
                    match classify_request_error(
                        error,
                        screenshot.is_some(),
                        require_image,
                        downgraded,
                        &mut ctx.memory,
                        request_tokens,
                    ) {
                        ErrorAction::Abort => {
                            info!("   接口无法识别题目图片，停止作答");
                            return Ok(AttemptOutcome::Abort);
                        }
                        ErrorAction::ImageDowngraded => {
                            *screenshot = None;
                            if let Some(last) = messages.last_mut() {
                                *last = Message::user_text(&ask_prompt);
                            }
                            info!("   接口拒绝图片，改用纯文本重试");
                        }
                        ErrorAction::ParamDowngraded(kind) => {
                            info!("{}", kind.message());
                        }
                        ErrorAction::BudgetHalved { from, to } => {
                            info!("    模型不接受 max_tokens={from}，减半到 {to} 重试");
                            request_tokens = to;
                        }
                        ErrorAction::Fail(error) => return Err(error),
                    }
                }
            }
        };
        *max_tokens = request_tokens;
        let elapsed = request_started.elapsed().as_secs_f64();
        info!(
            "【返回】AI 已返回（耗时 {elapsed:.1}s，finish_reason={}，{} 字）",
            finish_reason_text(&parsed.finish_reason),
            parsed.text.chars().count()
        );
        if ctx.debug {
            let separator = "=".repeat(60);
            debug!("{separator}");
            debug!(" [DEBUG] API 响应详情");
            debug!(
                "   finish_reason: {}",
                finish_reason_text(&parsed.finish_reason)
            );
            debug!("   answer:       {}", head(&parsed.text, 500));
            debug!("{separator}");
        }
        if parsed.is_empty() {
            if parsed.finish_reason.as_deref() == Some("length") {
                if attempt + 1 == retry_count {
                    return Ok(AttemptOutcome::LengthExhausted);
                }
                let grown = grow_budget(*max_tokens);
                *max_tokens = grown;
                return Ok(AttemptOutcome::LengthRetry(grown));
            }
            return Ok(AttemptOutcome::Empty(parsed.finish_reason));
        }
        Ok(AttemptOutcome::Answer(parsed.text))
    }
}

impl fmt::Debug for OpenAICompatibleClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.lock();
        f.debug_struct("OpenAICompatibleClient")
            .field("enabled", &state.enabled)
            .field("base_url", &state.config.base_url)
            .field("model", &state.config.model)
            .field("history_len", &state.conversation_history.len())
            .field("material_len", &state.material_messages.len())
            .field("passages", &state.accumulated_passages.len())
            .field("memory", &state.memory)
            .finish()
    }
}

// 以下两个导入只在宏路径里使用（保持 use 列表完整）。
use tracing::{debug, error, info};

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::VecDeque;

    /// tests/test_issue152_fixes.py 中的两条固定错误文案。
    const MAX_TOKENS_FIELD_MESSAGE: &str = r#"Error code: 400 - {'error': {'message': "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.", 'code': 'unsupported_parameter' }}"#;
    const TEMPERATURE_MESSAGE: &str = r#"Error code: 400 - {'error': {'message': "Unsupported value: 'temperature' does not support 0.3 with this model. Only the default (1) value is supported.", 'code': 'invalid_value' }}"#;

    fn test_config() -> Config {
        let mut config = Config::default();
        config.api_key = "sk-test".into();
        config.base_url = "https://example.test/v1".into();
        config.model = "test-model".into();
        config.temperature = 0.3;
        config.max_tokens = 4096;
        config
    }

    /// 记录每次请求、按序返回预设结果的假传输。
    struct FakeTransport {
        outcomes: Mutex<VecDeque<Result<ChatHttpResponse, ChatError>>>,
        requests: Mutex<Vec<ChatRequest>>,
    }

    impl FakeTransport {
        fn new(outcomes: Vec<Result<ChatHttpResponse, ChatError>>) -> Arc<Self> {
            Arc::new(Self {
                outcomes: Mutex::new(outcomes.into()),
                requests: Mutex::new(Vec::new()),
            })
        }

        fn requests(&self) -> Vec<ChatRequest> {
            self.requests.lock().unwrap().clone()
        }

        fn ok(content: &str, finish_reason: &str) -> Result<ChatHttpResponse, ChatError> {
            Ok(ChatHttpResponse::json(
                200,
                &json!({
                    "choices": [{"finish_reason": finish_reason, "message": {"role": "assistant", "content": content}}],
                    "model": "test-model",
                    "usage": null,
                }),
            ))
        }

        fn bad_request(message: &str) -> Result<ChatHttpResponse, ChatError> {
            Err(ChatError::with_status(400, message))
        }

        fn ok_transport(content: &str) -> Arc<Self> {
            FakeTransport::new(vec![FakeTransport::ok(content, "stop")])
        }
    }

    #[async_trait]
    impl ChatTransport for FakeTransport {
        async fn send(
            &self,
            _api_key: &str,
            _base_url: &str,
            request: &ChatRequest,
        ) -> Result<ChatHttpResponse, ChatError> {
            self.requests.lock().unwrap().push(request.clone());
            self.outcomes
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| panic!("超出预设的调用次数"))
        }
    }

    /// 记录退避时长、不实际等待的等待器（用于断言“未 sleep”）。
    #[derive(Debug, Default)]
    struct RecordingWaiter {
        waits: Mutex<Vec<f64>>,
    }

    impl RecordingWaiter {
        fn waits(&self) -> Vec<f64> {
            self.waits.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl RetryWaiter for RecordingWaiter {
        async fn wait(&self, delay: f64, _stop: Option<&dyn StopSignal>) -> bool {
            self.waits.lock().unwrap().push(delay);
            false
        }
    }

    fn make_client(
        config: Config,
        transport: Arc<FakeTransport>,
    ) -> (OpenAICompatibleClient, Arc<RecordingWaiter>) {
        let waiter = Arc::new(RecordingWaiter::default());
        (
            OpenAICompatibleClient::with_deps(config, transport, waiter.clone()),
            waiter,
        )
    }

    fn last_user_text(request: &ChatRequest) -> &Message {
        request.messages.last().unwrap()
    }

    // ---- 固定文案与谓词 -------------------------------------------------

    #[test]
    fn system_prompt_matches_python_verbatim() {
        let expected = [
            "你是一个专业的英语教学助手，擅长分析英语题目。",
            "请根据题目要求给出准确答案，注意区分不同题型：",
            "- 词汇匹配题：根据英文选中文，或根据中文选英文",
            "- 选词填空：选择最合适的单词填入",
            "- 阅读理解：基于文章内容作答",
            "- 听力选择题：基于音频转写内容作答",
            "- 视频选择题：基于视频转写内容作答",
            "- 排序题：根据材料出现顺序返回选项字母序列",
        ]
        .join("\n");
        assert_eq!(SYSTEM_PROMPT, expected);
        assert_eq!(MAX_AI_ERROR_SUMMARY, 160);
        assert_eq!(ASK_ERROR_SUMMARY_LIMIT, 200);
    }

    #[test]
    fn issue152_predicates() {
        let lowered_field = MAX_TOKENS_FIELD_MESSAGE.to_lowercase();
        let lowered_temperature = TEMPERATURE_MESSAGE.to_lowercase();
        assert!(rejects_max_tokens_field(&lowered_field));
        assert!(!rejects_budget_value(MAX_TOKENS_FIELD_MESSAGE));
        assert!(rejects_budget_value("max_tokens too large for this model"));
        assert!(rejects_temperature_field(&lowered_temperature));
        assert!(!rejects_temperature_field("temperature=0.3"));
        assert!(is_region_blocked_text(
            "unsupported_country_region_territory"
        ));
        assert!(!is_region_blocked_text("invalid api key"));
    }

    #[test]
    fn issue152_error_summary() {
        let error = ChatError {
            message: "Error code: 400 - bad model".into(),
            status: Some(400),
            body: Some(ErrorBody::Json(
                json!({"error": {"message": "bad   model"}}),
            )),
            response_text: None,
        };
        assert_eq!(ai_error_summary(&error, MAX_AI_ERROR_SUMMARY), "bad model");
        let long = ChatError {
            message: "Error code: 400 - too long".into(),
            status: Some(400),
            body: Some(ErrorBody::Json(json!({"message": "y".repeat(400)}))),
            response_text: None,
        };
        assert_eq!(
            ai_error_summary(&long, MAX_AI_ERROR_SUMMARY)
                .chars()
                .count(),
            160
        );
    }

    #[test]
    fn error_summary_falls_back_to_body_then_message() {
        let text_body = ChatError {
            message: "Error code: 502 - Bad Gateway".into(),
            status: Some(502),
            body: Some(ErrorBody::Text("<html>oops</html>".into())),
            response_text: Some("<html>oops</html>".into()),
        };
        assert_eq!(ai_error_summary(&text_body, 200), "<html>oops</html>");
        let bare = ChatError::with_status(500, "   Error code: 500  ");
        assert_eq!(ai_error_body(&bare), "");
        assert_eq!(ai_error_text(&bare), "   Error code: 500  ");
        assert_eq!(ai_error_summary(&bare, 200), "Error code: 500");
        let blank_body = ChatError {
            message: "m".into(),
            status: Some(400),
            body: Some(ErrorBody::Text("   ".into())),
            response_text: Some("fallback text".into()),
        };
        assert_eq!(ai_error_body(&blank_body), "fallback text");
    }

    #[test]
    fn error_text_joins_message_and_body_with_newline() {
        let error = ChatError::http(400, br#"{"error":{"message":"bad"}}"#);
        assert_eq!(error.status, Some(400));
        assert_eq!(
            error.message,
            "Error code: 400 - {\"error\":{\"message\":\"bad\"}}"
        );
        let text = ai_error_text(&error);
        assert_eq!(text.matches(char::from(10)).count(), 1);
        assert_eq!(ai_error_summary(&error, 160), "bad");
        let nested = ChatError::http(400, br#"{"detail":"  detailed  "}"#);
        assert_eq!(ai_error_summary(&nested, 160), "detailed");
    }

    #[test]
    fn image_unsupported_requires_hint_and_allowed_status() {
        let rejected = "Error code: 400 - unknown variant `image_url`, expected `text`";
        let error = ChatError::with_status(400, rejected);
        assert!(is_image_unsupported_error(&error));
        assert!(!is_image_unsupported_error(&ChatError::with_status(
            500, rejected
        )));
        assert!(!is_image_unsupported_error(&ChatError::with_status(
            403, rejected
        )));
        assert!(!is_image_unsupported_error(&ChatError::with_status(
            400,
            "invalid api key"
        )));
        assert!(is_image_unsupported_error(&ChatError::message(
            "image could not be processed"
        )));
    }

    #[test]
    fn chat_request_kwargs_selects_fields() {
        let messages = vec![Message::user_text("hi")];
        let request = chat_request_kwargs("m", messages.clone(), 0.3, 32768, false, false);
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({"model": "m", "messages": [{"role": "user", "content": "hi"}], "max_tokens": 32768, "temperature": 0.3})
        );
        let request = chat_request_kwargs("m", messages.clone(), 0.3, 32768, true, false);
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({"model": "m", "messages": [{"role": "user", "content": "hi"}], "max_completion_tokens": 32768, "temperature": 0.3})
        );
        let request = chat_request_kwargs("m", messages, 0.3, 32768, false, true);
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"model":"m","messages":[{"role":"user","content":"hi"}],"max_tokens":32768}"#
        );
    }

    // ---- 消息与材料 -----------------------------------------------------

    #[test]
    fn user_message_attaches_png_as_data_url() {
        let png: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 0x01, 0x02];
        let message = build_user_message("q", Some(png));
        let MessageContent::Parts(parts) = &message.content else {
            panic!("应为多模态片段列表");
        };
        assert_eq!(parts.len(), 2);
        assert!(matches!(&parts[0], ContentPart::Text { text } if text == "q"));
        let ContentPart::ImageUrl { image_url } = &parts[1] else {
            panic!("第二个片段应为 image_url");
        };
        assert!(image_url.url.starts_with("data:image/png;base64,iVBORwEC"));
        let value = serde_json::to_value(&message).unwrap();
        assert_eq!(value["content"][1]["type"], "image_url");
        assert_eq!(
            value["content"][1]["image_url"]["url"],
            image_url.url.as_str()
        );
        assert_eq!(build_user_message("q", None), Message::user_text("q"));
        assert_eq!(build_user_message("q", Some(b"")), Message::user_text("q"));
    }

    #[test]
    fn retry_prompt_appends_suffix_from_second_attempt() {
        assert_eq!(retry_prompt("p", 0), "p");
        assert_eq!(retry_prompt("p", 1), format!("p{RETRY_PROMPT_SUFFIX}"));
        assert_eq!(RETRY_PROMPT_SUFFIX.as_bytes()[0], 10);
        assert_eq!(RETRY_PROMPT_SUFFIX.as_bytes()[1], 10);
        assert!(RETRY_PROMPT_SUFFIX.ends_with("不要解释。"));
    }

    #[test]
    fn budget_and_backoff_arithmetic() {
        assert_eq!(initial_max_tokens(4096), 32768);
        assert_eq!(initial_max_tokens(65536), 65536);
        assert_eq!(initial_max_tokens(-1), 32768);
        assert_eq!(grow_budget(16384), 32768);
        assert_eq!(grow_budget(20000), 32768);
        assert_eq!(grow_budget(32768), 32768);
        assert_eq!(grow_budget(u64::MAX), 32768);
        assert_eq!(backoff_delay(0, 0.5), 1.5);
        assert_eq!(backoff_delay(2, 0.25), 4.25);
    }

    #[test]
    fn head_truncates_by_characters() {
        assert_eq!(head("abc", 5), "abc");
        assert_eq!(head("abcdef", 3), "abc...");
        assert_eq!(head("中文中文中文", 2), "中文...");
    }

    #[test]
    fn passage_hash_is_16_lowercase_hex_chars_of_md5() {
        assert_eq!(passage_hash("hello"), "5d41402abc4b2a76");
        assert_eq!(passage_hash("hello").len(), PASSAGE_HASH_LEN);
        assert_ne!(passage_hash("hello"), passage_hash("hello "));
    }

    #[test]
    fn context_rules_match_python() {
        assert_eq!(context_accepted("short", "阅读材料"), false);
        assert!(context_accepted(&"p".repeat(50), "阅读材料"));
        assert_eq!(context_accepted(&"p".repeat(49), "阅读材料"), false);
        assert!(context_accepted("short", "听力音频转写"));
        assert_eq!(context_accepted("   ", "听力音频转写"), false);
        assert_eq!(context_accepted("", "视频转写"), false);
        let [user, assistant] = context_messages("阅读材料", "材料", 1, "body");
        assert_eq!(user.role, "user");
        assert_eq!(
            user.content,
            MessageContent::Text("【阅读材料 1】\n\nbody\n\n请理解以上内容，等待后续问题。".into())
        );
        assert_eq!(
            assistant,
            Message::assistant("我已理解材料 1。请提出问题。")
        );
    }

    #[test]
    fn retain_recent_history_keeps_last_twenty() {
        let mut history: Vec<Message> = (0..25)
            .map(|i| Message::user_text(format!("m{i}")))
            .collect();
        retain_recent_history(&mut history);
        assert_eq!(history.len(), 20);
        assert_eq!(history[0], Message::user_text("m5"));
        let mut exact: Vec<Message> = (0..20)
            .map(|i| Message::user_text(format!("m{i}")))
            .collect();
        retain_recent_history(&mut exact);
        assert_eq!(exact.len(), 20);
    }

    // ---- 参数降级记忆 ---------------------------------------------------

    #[test]
    fn param_downgrade_applies_each_kind_once_per_request() {
        let mut downgraded = DowngradeFlags::default();
        let mut memory = ParamMemory::default();
        assert_eq!(
            apply_param_downgrade(MAX_TOKENS_FIELD_MESSAGE, &mut downgraded, &mut memory),
            Some(ParamDowngrade::MaxTokensField)
        );
        assert!(memory.use_max_completion_tokens);
        assert_eq!(
            apply_param_downgrade(MAX_TOKENS_FIELD_MESSAGE, &mut downgraded, &mut memory),
            None
        );
        assert_eq!(
            apply_param_downgrade(TEMPERATURE_MESSAGE, &mut downgraded, &mut memory),
            Some(ParamDowngrade::Temperature)
        );
        assert!(memory.omit_temperature);
        assert_eq!(
            apply_param_downgrade(TEMPERATURE_MESSAGE, &mut downgraded, &mut memory),
            None
        );
        assert_eq!(
            ParamDowngrade::MaxTokensField.message(),
            "    接口不支持 max_tokens，改用 max_completion_tokens 重试"
        );
        assert_eq!(
            ParamDowngrade::Temperature.message(),
            "    接口不支持自定义 temperature，省略该参数重试"
        );
    }

    #[test]
    fn param_memory_resets_when_endpoint_or_model_changes() {
        let mut memory = ParamMemory::default();
        memory.use_max_completion_tokens = true;
        memory.omit_temperature = true;
        assert!(memory.sync("https://a", "m1"));
        assert!(!memory.use_max_completion_tokens && !memory.omit_temperature);
        memory.use_max_completion_tokens = true;
        assert!(!memory.sync("https://a", "m1"));
        assert!(memory.use_max_completion_tokens);
        assert_eq!(
            memory.signature(),
            Some(&(String::from("https://a"), String::from("m1")))
        );
        assert!(memory.sync("https://a", "m2"));
        assert!(!memory.use_max_completion_tokens);
    }

    #[test]
    fn classify_request_error_orders_image_then_params_then_budget() {
        let mut downgraded = DowngradeFlags::default();
        let mut memory = ParamMemory::default();
        let image_text = "Error code: 400 - unknown variant `image_url`, expected `text`";
        let image = ChatError::with_status(400, image_text);
        assert_eq!(
            classify_request_error(
                image.clone(),
                true,
                false,
                &mut downgraded,
                &mut memory,
                32768
            ),
            ErrorAction::ImageDowngraded
        );
        assert_eq!(
            classify_request_error(
                image.clone(),
                true,
                true,
                &mut downgraded,
                &mut memory,
                32768
            ),
            ErrorAction::Abort
        );
        assert_eq!(
            classify_request_error(
                image.clone(),
                false,
                true,
                &mut downgraded,
                &mut memory,
                32768
            ),
            ErrorAction::Fail(image)
        );
        let budget = ChatError::with_status(
            400,
            "Error code: 400 - max_tokens too large: max output must be <= 16384",
        );
        assert_eq!(
            classify_request_error(
                budget.clone(),
                false,
                false,
                &mut downgraded,
                &mut memory,
                32768
            ),
            ErrorAction::BudgetHalved {
                from: 32768,
                to: 16384
            }
        );
        assert_eq!(
            classify_request_error(
                budget.clone(),
                false,
                false,
                &mut downgraded,
                &mut memory,
                4096
            ),
            ErrorAction::Fail(budget.clone())
        );
        assert_eq!(
            classify_request_error(budget, false, false, &mut downgraded, &mut memory, 4097),
            ErrorAction::BudgetHalved {
                from: 4097,
                to: 2048
            }
        );
        // 字段不支持优先于预算减半，且 rejects_budget_value 对字段错误返回 False。
        assert_eq!(
            classify_request_error(
                ChatError::with_status(400, MAX_TOKENS_FIELD_MESSAGE),
                false,
                false,
                &mut downgraded,
                &mut memory,
                32768
            ),
            ErrorAction::ParamDowngraded(ParamDowngrade::MaxTokensField)
        );
    }

    // ---- 响应解析与地址 -------------------------------------------------

    #[test]
    fn decode_chat_response_replicates_sdk_access() {
        let parsed = decode_chat_response(br#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"  B  "}}]}"#).unwrap();
        assert_eq!(parsed.text, "B");
        assert_eq!(parsed.finish_reason.as_deref(), Some("stop"));
        let empty = decode_chat_response(
            br#"{"choices":[{"finish_reason":"length","message":{"content":null}}]}"#,
        )
        .unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.finish_reason.as_deref(), Some("length"));
        let none_content = decode_chat_response(br#"{"choices":[{"message":{}}]}"#).unwrap();
        assert!(none_content.is_empty());
        assert_eq!(none_content.finish_reason, None);
        assert_eq!(
            decode_chat_response(br#"{"choices":[]}"#)
                .unwrap_err()
                .message,
            "list index out of range"
        );
        assert_eq!(
            decode_chat_response(br#"{"choices":[{"message":null}]}"#)
                .unwrap_err()
                .message,
            "'NoneType' object has no attribute 'message'"
        );
        assert_eq!(
            decode_chat_response(br#"{"choices":[{"message":{"content":["a"]}}]}"#)
                .unwrap_err()
                .message,
            "'list' object has no attribute 'strip'"
        );
        assert!(decode_chat_response(b"not json").is_err());
    }

    #[test]
    fn chat_completions_url_follows_sdk_join_rules() {
        assert_eq!(
            chat_completions_url("https://api.openai.com/v1").unwrap(),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("https://api.openai.com/v1/").unwrap(),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("http://localhost:8080").unwrap(),
            "http://localhost:8080/chat/completions"
        );
        assert!(chat_completions_url("").is_err());
        assert!(chat_completions_url("not a url").is_err());
    }

    #[test]
    fn client_construction_and_enabled() {
        let mut config = test_config();
        assert!(OpenAICompatibleClient::enabled_from_config(&config));
        config.api_key = "  ".into();
        assert!(!OpenAICompatibleClient::enabled_from_config(&config));
        config.api_key = "k".into();
        config.base_url = String::new();
        assert!(!OpenAICompatibleClient::enabled_from_config(&config));
        let transport = ReqwestChatTransport::default();
        assert_eq!(
            transport.timeout(),
            Duration::from_secs(DEFAULT_HTTP_TIMEOUT_SECS)
        );
        let client = OpenAICompatibleClient::new(test_config());
        assert!(client.enabled());
        assert!(format!("{client:?}").contains("test-model"));
        assert!(client.current_chapter_id().is_none());
        assert!(client.accumulated_passages().is_empty());
    }

    #[test]
    fn ask_options_defaults_match_python_signature() {
        let options = AskOptions::new("p");
        assert_eq!(options.retry_count, 3);
        assert!(options.remember);
        assert!(!options.require_image);
        assert!(options.screenshot.is_none());
        assert!(options.stop.is_none());
        assert!(format!("{options:?}").contains("AskOptions"));
    }

    #[test]
    fn material_management_matches_python() {
        let (client, _) = make_client(test_config(), FakeTransport::ok_transport("unused"));
        assert!(!client.add_passage_if_new("short"));
        assert!(client.material_messages().is_empty());
        assert!(client.add_passage_if_new(&"p".repeat(50)));
        assert!(!client.add_passage_if_new(&"p".repeat(50)));
        assert_eq!(client.accumulated_passages().len(), 1);
        assert_eq!(client.material_messages().len(), 2);
        assert_eq!(
            client.material_messages()[0]
                .text()
                .unwrap()
                .chars()
                .count(),
            50 + "【阅读材料 1】".chars().count()
                + "请理解以上内容，等待后续问题。".chars().count()
                + 4
        );
        assert_eq!(
            client.material_messages()[1],
            Message::assistant("我已理解材料 1。请提出问题。")
        );
        client.start_new_chapter("chapter-2");
        assert_eq!(client.current_chapter_id().as_deref(), Some("chapter-2"));
        assert_eq!(client.material_messages().len(), 2);
        client.force_reset("chapter-3");
        assert!(client.material_messages().is_empty());
        assert!(client.accumulated_passages().is_empty());
        assert!(client.conversation_history().is_empty());
        assert!(client.add_passage_if_new(&"p".repeat(50)));
        assert_eq!(client.current_chapter_id().as_deref(), Some("chapter-3"));
        assert!(client.add_video_transcript_if_new("v"));
        assert!(!client.add_video_transcript_if_new("v"));
        assert_eq!(client.material_messages().len(), 4);
        assert_eq!(client.accumulated_passages().len(), 2);
    }

    // ---- ask 状态机（假传输） -------------------------------------------

    #[tokio::test]
    async fn ask_returns_none_without_credentials_or_required_image() {
        let transport = FakeTransport::ok_transport("A");
        let (client, _) = make_client(Config::default(), transport.clone());
        assert!(!client.enabled());
        assert!(client.ask("q").await.is_none());
        assert!(transport.requests().is_empty());

        let transport = FakeTransport::new(vec![]);
        let (client, _) = make_client(test_config(), transport.clone());
        let answer = client
            .ask_with(AskOptions::new("q").require_image(true).screenshot(None))
            .await;
        assert!(answer.is_none());
        assert!(transport.requests().is_empty());
        let answer = client
            .ask_with(
                AskOptions::new("q")
                    .require_image(true)
                    .screenshot(Some(b"")),
            )
            .await;
        assert!(answer.is_none());
        assert!(transport.requests().is_empty());
    }

    #[tokio::test]
    async fn ask_plain_text_records_history_and_strips_answer() {
        let transport = FakeTransport::ok_transport("  B  ");
        let (client, waiter) = make_client(test_config(), transport.clone());
        assert_eq!(client.ask("Q1").await.as_deref(), Some("B"));
        let requests = transport.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].model, "test-model");
        assert_eq!(requests[0].max_tokens, Some(32768));
        assert_eq!(requests[0].temperature, Some(0.3));
        assert_eq!(
            requests[0].messages,
            vec![Message::system(SYSTEM_PROMPT), Message::user_text("Q1")]
        );
        assert_eq!(
            client.conversation_history(),
            vec![Message::user_text("Q1"), Message::assistant("B")]
        );
        assert!(waiter.waits().is_empty());
    }

    #[tokio::test]
    async fn ask_sends_image_when_screenshot_available() {
        let png: &[u8] = &[0x89, 0x50, 0x4e, 0x47];
        let transport = FakeTransport::ok_transport("1. photosynthesis");
        let (client, _) = make_client(test_config(), transport.clone());
        let answer = client
            .ask_with(
                AskOptions::new("Complete diagram (1)")
                    .retry_count(1)
                    .screenshot(Some(png)),
            )
            .await;
        assert_eq!(answer.as_deref(), Some("1. photosynthesis"));
        let requests = transport.requests();
        assert_eq!(requests.len(), 1);
        assert!(matches!(
            last_user_text(&requests[0]).content,
            MessageContent::Parts(_)
        ));
    }

    #[tokio::test]
    async fn ask_required_image_hard_blocks_on_rejection() {
        let png: &[u8] = &[0x89, 0x50];
        let outcomes = vec![
            FakeTransport::bad_request(
                "Error code: 400 - unknown variant `image_url`, expected `text`",
            ),
            FakeTransport::ok("ok", "stop"),
        ];
        let transport = FakeTransport::new(outcomes);
        let (client, waiter) = make_client(test_config(), transport.clone());
        let answer = client
            .ask_with(
                AskOptions::new("Which picture?")
                    .screenshot(Some(png))
                    .require_image(true),
            )
            .await;
        assert!(answer.is_none());
        assert_eq!(transport.requests().len(), 1);
        assert!(waiter.waits().is_empty());
        assert!(client.conversation_history().is_empty());
    }

    #[tokio::test]
    async fn ask_optional_image_falls_back_to_text_without_retry_delay() {
        let png: &[u8] = &[0x89, 0x50];
        for err_msg in [
            "Error code: 400 - unknown variant `image_url`, expected `text`",
            "Error code: 400 - messages[1].content must be a string",
        ] {
            let transport = FakeTransport::new(vec![
                FakeTransport::bad_request(err_msg),
                FakeTransport::ok("1. photosynthesis", "stop"),
            ]);
            let (client, waiter) = make_client(test_config(), transport.clone());
            let answer = client
                .ask_with(
                    AskOptions::new("Complete diagram (1)")
                        .retry_count(1)
                        .screenshot(Some(png)),
                )
                .await;
            assert_eq!(answer.as_deref(), Some("1. photosynthesis"), "{err_msg}");
            let requests = transport.requests();
            assert_eq!(requests.len(), 2, "{err_msg}");
            assert!(
                matches!(
                    last_user_text(&requests[0]).content,
                    MessageContent::Parts(_)
                ),
                "{err_msg}"
            );
            assert_eq!(
                last_user_text(&requests[1]),
                &Message::user_text("Complete diagram (1)"),
                "{err_msg}"
            );
            assert_eq!(requests[0].max_tokens, Some(32768));
            assert!(waiter.waits().is_empty(), "{err_msg}");
        }
    }

    #[tokio::test]
    async fn ask_retries_with_budget_halving_then_length_doubling() {
        let outcomes = vec![
            FakeTransport::bad_request(
                "Error code: 400 - max_tokens too large: max output must be <= 16384",
            ),
            FakeTransport::ok("", "length"),
            FakeTransport::ok("answer", "stop"),
        ];
        let transport = FakeTransport::new(outcomes);
        let (client, _) = make_client(test_config(), transport.clone());
        assert_eq!(client.ask("Q").await.as_deref(), Some("answer"));
        let requests = transport.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].max_tokens, Some(32768));
        assert_eq!(requests[1].max_tokens, Some(16384));
        assert_eq!(requests[2].max_tokens, Some(32768));
        assert_eq!(last_user_text(&requests[1]), &Message::user_text("Q"));
        assert_eq!(
            last_user_text(&requests[2]),
            &Message::user_text(format!("Q{RETRY_PROMPT_SUFFIX}"))
        );
    }

    #[tokio::test]
    async fn ask_length_exhausted_on_last_attempt_returns_none() {
        let transport = FakeTransport::new(vec![FakeTransport::ok("", "length")]);
        let (client, waiter) = make_client(test_config(), transport.clone());
        assert!(client
            .ask_with(AskOptions::new("Q").retry_count(1))
            .await
            .is_none());
        assert!(waiter.waits().is_empty());
        assert!(client.conversation_history().is_empty());
    }

    #[tokio::test]
    async fn ask_empty_answer_with_other_finish_reason_returns_none() {
        let transport = FakeTransport::new(vec![FakeTransport::ok("   ", "stop")]);
        let (client, waiter) = make_client(test_config(), transport.clone());
        assert!(client
            .ask_with(AskOptions::new("Q").retry_count(3))
            .await
            .is_none());
        assert_eq!(transport.requests().len(), 1);
        assert!(waiter.waits().is_empty());
    }

    #[tokio::test]
    async fn ask_issue152_max_tokens_field_downgrade_is_remembered_across_asks() {
        let outcomes = vec![
            FakeTransport::bad_request(MAX_TOKENS_FIELD_MESSAGE),
            FakeTransport::ok("first", "stop"),
            FakeTransport::bad_request(MAX_TOKENS_FIELD_MESSAGE),
            FakeTransport::ok("second", "stop"),
            FakeTransport::bad_request(MAX_TOKENS_FIELD_MESSAGE),
            FakeTransport::ok("third", "stop"),
        ];
        let transport = FakeTransport::new(outcomes);
        let (client, _) = make_client(test_config(), transport.clone());
        assert_eq!(client.ask("1").await.as_deref(), Some("first"));
        let requests = transport.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            (requests[0].max_tokens, requests[0].max_completion_tokens),
            (Some(32768), None)
        );
        assert_eq!(
            (requests[1].max_tokens, requests[1].max_completion_tokens),
            (None, Some(32768))
        );
        assert!(client.param_memory().use_max_completion_tokens);
        assert_eq!(client.ask("2").await.as_deref(), Some("second"));
        let requests = transport.requests();
        assert_eq!(requests.len(), 4);
        assert_eq!(
            (requests[2].max_tokens, requests[2].max_completion_tokens),
            (None, Some(32768))
        );
        assert_eq!(
            (requests[3].max_tokens, requests[3].max_completion_tokens),
            (None, Some(32768))
        );
        assert_eq!(client.ask("3").await.as_deref(), Some("third"));
    }

    #[tokio::test]
    async fn ask_issue152_temperature_downgrade() {
        let outcomes = vec![
            FakeTransport::bad_request(TEMPERATURE_MESSAGE),
            FakeTransport::ok("a", "stop"),
            FakeTransport::ok("b", "stop"),
        ];
        let transport = FakeTransport::new(outcomes);
        let (client, _) = make_client(test_config(), transport.clone());
        assert_eq!(client.ask("1").await.as_deref(), Some("a"));
        let requests = transport.requests();
        assert_eq!(
            (requests[0].temperature, requests[0].max_tokens),
            (Some(0.3), Some(32768))
        );
        assert_eq!(
            (requests[1].temperature, requests[1].max_tokens),
            (None, Some(32768))
        );
        assert!(client.param_memory().omit_temperature);
        assert_eq!(client.ask("2").await.as_deref(), Some("b"));
        assert_eq!(transport.requests()[2].temperature, None);
    }

    #[tokio::test]
    async fn ask_issue152_budget_halving_with_completion_tokens_field() {
        let outcomes = vec![
            FakeTransport::bad_request(MAX_TOKENS_FIELD_MESSAGE),
            FakeTransport::bad_request(
                "Error code: 400 - max_completion_tokens is too large, at most 8192",
            ),
            FakeTransport::ok("a", "stop"),
        ];
        let transport = FakeTransport::new(outcomes);
        let (client, _) = make_client(test_config(), transport.clone());
        assert_eq!(client.ask("1").await.as_deref(), Some("a"));
        let requests = transport.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            (requests[0].max_tokens, requests[0].max_completion_tokens),
            (Some(32768), None)
        );
        assert_eq!(
            (requests[1].max_tokens, requests[1].max_completion_tokens),
            (None, Some(32768))
        );
        assert_eq!(
            (requests[2].max_tokens, requests[2].max_completion_tokens),
            (None, Some(16384))
        );
    }

    #[tokio::test]
    async fn ask_issue152_single_retry_with_persistent_field_error_makes_two_calls() {
        let transport = FakeTransport::new(vec![
            FakeTransport::bad_request(MAX_TOKENS_FIELD_MESSAGE),
            FakeTransport::bad_request(MAX_TOKENS_FIELD_MESSAGE),
        ]);
        let (client, waiter) = make_client(test_config(), transport.clone());
        assert!(client
            .ask_with(AskOptions::new("Q").retry_count(1))
            .await
            .is_none());
        assert_eq!(transport.requests().len(), 2);
        assert!(waiter.waits().is_empty());
    }

    #[tokio::test]
    async fn ask_retries_transport_errors_with_backoff_and_gives_up() {
        let transport = FakeTransport::new(vec![
            Err(ChatError::message("error sending request")),
            Err(ChatError::message("error sending request")),
            Err(ChatError::message("unsupported_country_region_territory")),
        ]);
        let (client, waiter) = make_client(test_config(), transport.clone());
        assert!(client
            .ask_with(AskOptions::new("Q").retry_count(3))
            .await
            .is_none());
        assert_eq!(transport.requests().len(), 3);
        let waits = waiter.waits();
        assert_eq!(waits.len(), 2);
        assert!((1.0..2.0).contains(&waits[0]), "{waits:?}");
        assert!((2.0..3.0).contains(&waits[1]), "{waits:?}");
        assert!(client.conversation_history().is_empty());
    }

    #[tokio::test]
    async fn ask_second_attempt_appends_retry_suffix_and_keeps_original_prompt_in_history() {
        let transport = FakeTransport::new(vec![
            Err(ChatError::message("boom")),
            FakeTransport::ok("ok", "stop"),
        ]);
        let (client, waiter) = make_client(test_config(), transport.clone());
        assert_eq!(client.ask("Q").await.as_deref(), Some("ok"));
        let requests = transport.requests();
        assert_eq!(last_user_text(&requests[0]), &Message::user_text("Q"));
        assert_eq!(
            last_user_text(&requests[1]),
            &Message::user_text(format!("Q{RETRY_PROMPT_SUFFIX}"))
        );
        assert_eq!(waiter.waits().len(), 1);
        assert_eq!(
            client.conversation_history(),
            vec![Message::user_text("Q"), Message::assistant("ok")]
        );
    }

    #[tokio::test]
    async fn ask_stops_before_sending_when_signal_is_set() {
        let transport = FakeTransport::ok_transport("late");
        let (client, _) = make_client(test_config(), transport.clone());
        let stop = StopFlag::new();
        stop.set();
        assert!(client
            .ask_with(AskOptions::new("Q").stop(&stop))
            .await
            .is_none());
        assert!(transport.requests().is_empty());
        stop.clear();
        assert!(!stop.is_set());
        assert_eq!(
            client
                .ask_with(AskOptions::new("Q").stop(&stop))
                .await
                .as_deref(),
            Some("late")
        );
    }

    #[tokio::test]
    async fn ask_without_remember_leaves_history_untouched_and_history_is_capped_at_twenty() {
        let transport = FakeTransport::ok_transport("x");
        let (client, _) = make_client(test_config(), transport.clone());
        client.set_conversation_history(
            (0..19)
                .map(|i| Message::user_text(format!("h{i}")))
                .collect(),
        );
        assert_eq!(
            client
                .ask_with(AskOptions::new("Q").remember(false))
                .await
                .as_deref(),
            Some("x")
        );
        assert_eq!(client.conversation_history().len(), 19);

        let transport = FakeTransport::ok_transport("y");
        let (client, _) = make_client(test_config(), transport.clone());
        client.set_conversation_history(
            (0..19)
                .map(|i| Message::user_text(format!("h{i}")))
                .collect(),
        );
        assert_eq!(client.ask("Q").await.as_deref(), Some("y"));
        let history = client.conversation_history();
        assert_eq!(history.len(), 20);
        assert_eq!(history[0], Message::user_text("h1"));
        assert_eq!(history[18], Message::user_text("Q"));
        assert_eq!(history[19], Message::assistant("y"));
    }

    #[tokio::test]
    async fn ask_places_material_messages_between_system_prompt_and_history() {
        let transport = FakeTransport::ok_transport("ok");
        let (client, _) = make_client(test_config(), transport.clone());
        assert!(client.add_audio_transcript_if_new("transcript one"));
        assert_eq!(client.param_memory().signature(), None);
        client.set_conversation_history(vec![
            Message::user_text("old q"),
            Message::assistant("old a"),
        ]);
        assert_eq!(client.ask("new q").await.as_deref(), Some("ok"));
        let messages = &transport.requests()[0].messages;
        assert_eq!(messages.len(), 6);
        assert_eq!(messages[0].role, "system");
        assert!(
            matches!(&messages[1].content, MessageContent::Text(text) if text.starts_with("【听力音频转写 1】"))
        );
        assert_eq!(
            messages[2],
            Message::assistant("我已理解音频转写 1。请提出问题。")
        );
        assert_eq!(messages[3], Message::user_text("old q"));
        assert_eq!(messages[4], Message::assistant("old a"));
        assert_eq!(messages[5], Message::user_text("new q"));
        assert_eq!(
            client.param_memory().signature().map(|s| s.1.clone()),
            Some("test-model".into())
        );
    }

    #[tokio::test]
    async fn param_memory_resets_after_config_model_change() {
        let transport = FakeTransport::new(vec![
            FakeTransport::bad_request(MAX_TOKENS_FIELD_MESSAGE),
            FakeTransport::ok("a", "stop"),
            FakeTransport::bad_request(MAX_TOKENS_FIELD_MESSAGE),
            FakeTransport::ok("b", "stop"),
        ]);
        let (client, _) = make_client(test_config(), transport.clone());
        client.ask("1").await;
        assert!(client.param_memory().use_max_completion_tokens);
        let mut config = test_config();
        config.model = "other-model".into();
        client.set_config(config);
        assert_eq!(client.config().model, "other-model");
        client.ask("2").await;
        let requests = transport.requests();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[2].model, "other-model");
        assert_eq!(
            (requests[2].max_tokens, requests[2].max_completion_tokens),
            (Some(32768), None)
        );
        assert_eq!(
            (requests[3].max_tokens, requests[3].max_completion_tokens),
            (None, Some(32768))
        );
    }

    #[tokio::test]
    async fn noop_waiter_reports_stop_state() {
        assert!(!NoopRetryWaiter.wait(1.0, None).await);
        let stop = StopFlag::new();
        assert!(!NoopRetryWaiter.wait(1.0, Some(&stop)).await);
        stop.set();
        assert!(NoopRetryWaiter.wait(1.0, Some(&stop)).await);
    }
}
