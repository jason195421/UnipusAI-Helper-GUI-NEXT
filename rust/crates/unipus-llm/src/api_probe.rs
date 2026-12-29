//! OpenAI 兼容接口的连通性检测（`unipus_helper/native_ui.py`）。
//!
//! 先请求 `/models` 获取模型列表。服务未实现该端点时，再以最小聊天请求探活，
//! 并兼容只接受 `max_completion_tokens` 的模型。网络和 HTTP 错误统一转换为工作台
//! 可直接显示的中文说明，避免 UI 层重复实现协议细节。

use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use url::Url;

use crate::client::is_region_blocked_text;
use crate::client::rejects_max_tokens_field;
use crate::http::HttpSession;

/// `/models` 和聊天探活的超时时间（Python `API_PROBE_TIMEOUT`）。
pub const API_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_MODELS_BODY_BYTES: usize = 2 * 1024 * 1024;
const ERROR_SUMMARY_CHARS: usize = 160;

/// 连通性检测成功信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiProbeSuccess {
    /// 从首次请求开始到成功响应的耗时。
    pub elapsed: Duration,
    /// `/models` 可用时返回模型数量，聊天回退时可能为空。
    pub model_count: Option<usize>,
}

impl ApiProbeSuccess {
    /// 工作台展示用的状态文案。
    pub fn status(&self) -> String {
        let mut status = format!("连接正常 · {:.1} s", self.elapsed.as_secs_f64());
        if let Some(count) = self.model_count {
            status.push_str(&format!(" · {count} 个模型"));
        }
        status
    }
}

/// 连通性检测失败信息，可直接展示在设置页面。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ApiProbeError {
    pub message: String,
}

impl ApiProbeError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// 拉取模型清单的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiModelList {
    pub ids: Vec<String>,
    pub status: String,
}

/// 兼容 `{"data":[{"id":"…"}]}` 与直接数组两种模型清单结构。
///
/// 返回 `None` 表示响应 JSON 结构不受支持，调用方可以继续尝试聊天探活。
pub fn parse_model_ids(payload: &Value) -> Option<Vec<String>> {
    let items = match payload {
        Value::Object(object) => object.get("data")?.as_array()?,
        Value::Array(items) => items,
        _ => return None,
    };
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let value = match item {
            Value::Object(object) => object.get("id"),
            _ => Some(item),
        };
        let Some(Value::String(value)) = value else {
            continue;
        };
        let value = value.trim();
        if !value.is_empty() && seen.insert(value.to_owned()) {
            ids.push(value.to_owned());
        }
    }
    Some(ids)
}

/// 从兼容服务的 `/models` 端点获取模型名称。
pub async fn fetch_models(
    session: &dyn HttpSession,
    base_url: &str,
    api_key: &str,
) -> Result<ApiModelList, ApiProbeError> {
    let base_url = base_url.trim().trim_end_matches('/');
    if base_url.is_empty() {
        return Err(ApiProbeError::new("请先填写 API 地址"));
    }
    validate_base_url(base_url)?;
    let headers = api_headers(api_key, false);
    let (status, body) = session
        .get(&format!("{base_url}/models"), &headers, API_PROBE_TIMEOUT)
        .await
        .map_err(|error| model_fetch_error(network_reason(&error)))?;
    if !(200..300).contains(&status) {
        let message = match status {
            401 | 403 => {
                format!("拉取失败：API Key 无效或未授权（HTTP {status}），可手动填写模型名")
            }
            404 => "拉取失败：接口不支持 /models（HTTP 404），可手动填写模型名".to_owned(),
            _ => format!("拉取失败：接口异常（HTTP {status}），可手动填写模型名"),
        };
        return Err(ApiProbeError::new(message));
    }
    let payload = if body.len() <= MAX_MODELS_BODY_BYTES {
        serde_json::from_slice::<Value>(&body).ok()
    } else {
        None
    };
    let ids = payload
        .as_ref()
        .and_then(parse_model_ids)
        .ok_or_else(|| model_fetch_error("返回格式无法识别".to_owned()))?;
    let status = if ids.is_empty() {
        "拉取成功但模型列表为空，可手动填写模型名".to_owned()
    } else {
        format!("已获取 {} 个模型，选择后自动填入模型名称", ids.len())
    };
    Ok(ApiModelList { ids, status })
}

fn model_fetch_error(reason: String) -> ApiProbeError {
    ApiProbeError::new(format!("拉取失败：{reason}，可手动填写模型名"))
}

/// 检测 OpenAI 兼容服务是否可用。
pub async fn probe_api(
    session: &dyn HttpSession,
    base_url: &str,
    api_key: &str,
    model: &str,
) -> Result<ApiProbeSuccess, ApiProbeError> {
    let base_url = base_url.trim().trim_end_matches('/');
    let model = model.trim();
    if base_url.is_empty() {
        return Err(ApiProbeError::new("请先填写 API 地址"));
    }
    validate_base_url(base_url)?;

    let started = Instant::now();
    let headers = api_headers(api_key, false);
    let models_url = format!("{base_url}/models");
    let mut model_count = None;
    match session.get(&models_url, &headers, API_PROBE_TIMEOUT).await {
        Ok((status, body)) if (200..300).contains(&status) => {
            if body.len() <= MAX_MODELS_BODY_BYTES {
                let payload = serde_json::from_slice::<Value>(&body).ok();
                if let Some(ids) = payload.as_ref().and_then(parse_model_ids) {
                    model_count = Some(ids.len());
                    if model.is_empty() || ids.iter().any(|id| id == model) {
                        return Ok(ApiProbeSuccess {
                            elapsed: started.elapsed(),
                            model_count,
                        });
                    }
                }
            }
        }
        Ok((404 | 405, _)) => {}
        Ok((status, body)) => {
            return Err(http_error_status(status, &body));
        }
        Err(error) => return Err(ApiProbeError::new(network_reason(&error))),
    }

    if model.is_empty() {
        return Err(ApiProbeError::new(
            "接口不支持 /models 检测，请填写模型名后重试",
        ));
    }

    chat_probe(session, base_url, api_key, model).await?;
    Ok(ApiProbeSuccess {
        elapsed: started.elapsed(),
        model_count,
    })
}

async fn chat_probe(
    session: &dyn HttpSession,
    base_url: &str,
    api_key: &str,
    model: &str,
) -> Result<(), ApiProbeError> {
    let url = format!("{base_url}/chat/completions");
    let headers = api_headers(api_key, true);
    let requests = [("max_tokens", 1_u64), ("max_completion_tokens", 16_u64)];
    for (index, (field, tokens)) in requests.into_iter().enumerate() {
        let mut payload = serde_json::Map::new();
        payload.insert("model".to_owned(), Value::String(model.to_owned()));
        payload.insert(
            "messages".to_owned(),
            json!([{"role": "user", "content": "ping"}]),
        );
        payload.insert(field.to_owned(), Value::from(tokens));
        let body = serde_json::to_vec(&Value::Object(payload))
            .map_err(|error| ApiProbeError::new(format!("检测失败：{error}")))?;
        let (status, response_body) = session
            .post(&url, &headers, &body, API_PROBE_TIMEOUT)
            .await
            .map_err(|error| ApiProbeError::new(network_reason(&error)))?;
        if (200..300).contains(&status) {
            return Ok(());
        }
        if index == 0 && status == 400 && rejects_max_tokens_field(&body_text(&response_body)) {
            continue;
        }
        return Err(http_error_status(status, &response_body));
    }
    Err(ApiProbeError::new("接口异常"))
}

fn validate_base_url(base_url: &str) -> Result<(), ApiProbeError> {
    let parsed = Url::parse(base_url).map_err(|_| {
        ApiProbeError::new("API 地址无效，请填写以 http:// 或 https:// 开头的完整地址")
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ApiProbeError::new(
            "API 地址无效，请填写以 http:// 或 https:// 开头的完整地址",
        ));
    }
    Ok(())
}

fn api_headers(api_key: &str, json_body: bool) -> Vec<(&'static str, String)> {
    let mut headers = vec![("Accept", "application/json".to_owned())];
    let api_key = api_key.trim();
    if !api_key.is_empty() {
        headers.push(("Authorization", format!("Bearer {api_key}")));
    }
    if json_body {
        headers.push(("Content-Type", "application/json".to_owned()));
    }
    headers
}

fn http_error_status(status: u16, body: &[u8]) -> ApiProbeError {
    let body = body_text(body);
    if status == 403 && is_region_blocked_text(&body) {
        return ApiProbeError::new("当前网络/代理地区不受支持（HTTP 403）");
    }
    if matches!(status, 401 | 403) {
        return ApiProbeError::new(format!("鉴权失败（API Key 无效或未授权 · HTTP {status}）"));
    }
    let lowered = body.to_lowercase();
    let model_missing = [
        "model_not_found",
        "does not exist",
        "not found",
        "unknown model",
        "invalid model",
        "模型不存在",
    ]
    .iter()
    .any(|hint| lowered.contains(hint));
    if matches!(status, 400 | 404 | 422) && !rejects_max_tokens_field(&body) && model_missing {
        return ApiProbeError::new(format!("模型名不存在（HTTP {status}）"));
    }
    if status == 404 {
        return ApiProbeError::new("接口地址错误（HTTP 404）");
    }
    let summary = if matches!(status, 401 | 403 | 404) {
        String::new()
    } else {
        error_summary(&body)
    };
    if summary.is_empty() {
        ApiProbeError::new(format!("接口异常（HTTP {status}）"))
    } else {
        ApiProbeError::new(format!("接口异常（HTTP {status}）：{summary}"))
    }
}

fn error_summary(body: &str) -> String {
    let trimmed = body.trim_start();
    let summary = if trimmed.starts_with('<') {
        String::new()
    } else if let Ok(payload) = serde_json::from_str::<Value>(body) {
        api_error_message(&payload)
    } else {
        body.to_owned()
    };
    collapse_whitespace(&summary)
        .chars()
        .take(ERROR_SUMMARY_CHARS)
        .collect()
}

fn api_error_message(payload: &Value) -> String {
    let Some(object) = payload.as_object() else {
        return String::new();
    };
    for key in ["message", "detail"] {
        if let Some(value) = object.get(key).and_then(Value::as_str) {
            if !value.trim().is_empty() {
                return value.trim().to_owned();
            }
        }
    }
    object
        .get("error")
        .map(api_error_message)
        .unwrap_or_default()
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn body_text(body: &[u8]) -> String {
    String::from_utf8_lossy(body).into_owned()
}

fn network_reason(error: &str) -> String {
    let lowered = error.to_lowercase();
    if lowered.contains("timed out") || lowered.contains("timeout") {
        "网络不通（连接超时）".to_owned()
    } else if lowered.contains("getaddrinfo")
        || lowered.contains("dns error")
        || lowered.contains("name or service")
    {
        "网络不通（无法解析域名）".to_owned()
    } else {
        "网络不通".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;

    type FakeResponse = Result<(u16, Vec<u8>), String>;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        Get(String, Vec<(String, String)>),
        Post(String, Vec<(String, String)>, Vec<u8>),
    }

    #[derive(Default)]
    struct FakeSession {
        responses: Mutex<VecDeque<FakeResponse>>,
        calls: Mutex<Vec<Call>>,
    }

    impl FakeSession {
        fn new(responses: impl IntoIterator<Item = FakeResponse>) -> Self {
            Self {
                responses: Mutex::new(responses.into_iter().collect()),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }

        fn response(&self) -> Result<(u16, Vec<u8>), String> {
            self.responses.lock().unwrap().pop_front().unwrap()
        }
    }

    #[async_trait::async_trait]
    impl HttpSession for FakeSession {
        async fn get(
            &self,
            url: &str,
            headers: &[(&str, String)],
            _timeout: Duration,
        ) -> Result<(u16, Vec<u8>), String> {
            self.calls.lock().unwrap().push(Call::Get(
                url.to_owned(),
                headers
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), value.clone()))
                    .collect(),
            ));
            self.response()
        }

        async fn post(
            &self,
            url: &str,
            headers: &[(&str, String)],
            body: &[u8],
            _timeout: Duration,
        ) -> Result<(u16, Vec<u8>), String> {
            self.calls.lock().unwrap().push(Call::Post(
                url.to_owned(),
                headers
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), value.clone()))
                    .collect(),
                body.to_vec(),
            ));
            self.response()
        }
    }

    fn response(status: u16, body: impl Into<Vec<u8>>) -> Result<(u16, Vec<u8>), String> {
        Ok((status, body.into()))
    }

    #[test]
    fn parses_both_model_shapes_and_deduplicates_ids() {
        let object = json!({"data": [{"id": " a "}, {"id": "a"}, {"id": 4}, " b "]});
        let array = json!([{"id": "gpt"}, {"id": "gpt"}]);
        assert_eq!(parse_model_ids(&object), Some(vec!["a".into(), "b".into()]));
        assert_eq!(parse_model_ids(&array), Some(vec!["gpt".into()]));
        assert_eq!(parse_model_ids(&json!({"items": []})), None);
    }

    #[tokio::test]
    async fn fetch_models_reports_ids_empty_lists_and_errors() {
        let session = FakeSession::new([
            response(200, br#"{"data":[{"id":"m1"},{"id":"m2"}]}"#.to_vec()),
            response(200, br#"{"data":[]}"#.to_vec()),
            response(401, br#"{"error":"unauthorized"}"#.to_vec()),
            response(200, b"<html>invalid</html>".to_vec()),
            Err("dns error".to_owned()),
        ]);
        let populated = fetch_models(&session, "https://api.example/v1", "sk-test")
            .await
            .unwrap();
        assert_eq!(populated.ids, ["m1", "m2"]);
        assert_eq!(populated.status, "已获取 2 个模型，选择后自动填入模型名称");
        let empty = fetch_models(&session, "https://api.example/v1", "")
            .await
            .unwrap();
        assert!(empty.ids.is_empty());
        assert_eq!(empty.status, "拉取成功但模型列表为空，可手动填写模型名");
        assert_eq!(
            fetch_models(&session, "https://api.example/v1", "")
                .await
                .unwrap_err()
                .message,
            "拉取失败：API Key 无效或未授权（HTTP 401），可手动填写模型名"
        );
        assert_eq!(
            fetch_models(&session, "https://api.example/v1", "")
                .await
                .unwrap_err()
                .message,
            "拉取失败：返回格式无法识别，可手动填写模型名"
        );
        assert_eq!(
            fetch_models(&session, "https://api.example/v1", "")
                .await
                .unwrap_err()
                .message,
            "拉取失败：网络不通（无法解析域名），可手动填写模型名"
        );
    }

    #[tokio::test]
    async fn models_success_reports_count_without_chat_call() {
        let session = FakeSession::new([response(
            200,
            br#"{"data":[{"id":"m1"},{"id":"m2"}]}"#.to_vec(),
        )]);
        let result = probe_api(&session, "https://api.example/v1///", "sk-test", "m2")
            .await
            .unwrap();
        assert_eq!(result.model_count, Some(2));
        assert!(result.status().starts_with("连接正常 · "));
        assert!(
            matches!(session.calls().as_slice(), [Call::Get(url, headers)] if
            url == "https://api.example/v1/models"
                && headers.iter().any(|(name, value)| name == "Authorization" && value == "Bearer sk-test"))
        );
    }

    #[tokio::test]
    async fn unknown_model_falls_back_to_minimal_chat_probe() {
        let session = FakeSession::new([
            response(200, br#"{"data":[{"id":"available"}]}"#.to_vec()),
            response(
                200,
                br#"{"choices":[{"message":{"content":"pong"}}]}"#.to_vec(),
            ),
        ]);
        let result = probe_api(&session, "https://api.example/v1", "", "other")
            .await
            .unwrap();
        assert_eq!(result.model_count, Some(1));
        let calls = session.calls();
        assert_eq!(calls.len(), 2);
        let Call::Post(url, headers, body) = &calls[1] else {
            panic!("expected chat probe")
        };
        assert_eq!(url, "https://api.example/v1/chat/completions");
        assert!(headers
            .iter()
            .any(|(name, value)| name == "Content-Type" && value == "application/json"));
        let payload: Value = serde_json::from_slice(body).unwrap();
        assert_eq!(payload["model"], "other");
        assert_eq!(payload["messages"][0]["content"], "ping");
        assert_eq!(payload["max_tokens"], 1);
    }

    #[tokio::test]
    async fn unsupported_models_endpoint_uses_completion_token_fallback() {
        let session = FakeSession::new([
            response(405, Vec::new()),
            response(
                400,
                br#"{"error":{"message":"Unsupported parameter: max_tokens is not supported"}}"#
                    .to_vec(),
            ),
            response(204, Vec::new()),
        ]);
        probe_api(&session, "https://api.example/v1", "sk-x", "model")
            .await
            .unwrap();
        let calls = session.calls();
        let payloads: Vec<Value> = calls
            .iter()
            .filter_map(|call| match call {
                Call::Post(_, _, body) => serde_json::from_slice(body).ok(),
                Call::Get(_, _) => None,
            })
            .collect();
        assert_eq!(payloads.len(), 2);
        assert_eq!(payloads[0]["max_tokens"], 1);
        assert!(payloads[0].get("max_completion_tokens").is_none());
        assert_eq!(payloads[1]["max_completion_tokens"], 16);
        assert!(payloads[1].get("max_tokens").is_none());
    }

    #[tokio::test]
    async fn malformed_models_response_requires_model_name_for_fallback() {
        let session = FakeSession::new([response(200, b"not json".to_vec())]);
        let error = probe_api(&session, "https://api.example/v1", "", "")
            .await
            .unwrap_err();
        assert_eq!(error.message, "接口不支持 /models 检测，请填写模型名后重试");
        assert_eq!(session.calls().len(), 1);
    }

    #[tokio::test]
    async fn maps_auth_model_region_and_server_errors() {
        let blocked = http_error_status(
            403,
            br#"{"error":{"message":"unsupported_country_region_territory"}}"#,
        );
        assert_eq!(blocked.message, "当前网络/代理地区不受支持（HTTP 403）");
        assert_eq!(
            http_error_status(401, b"bad key").message,
            "鉴权失败（API Key 无效或未授权 · HTTP 401）"
        );
        let parameter_error = http_error_status(
            400,
            br#"{"error":{"message":"Unsupported parameter: max_tokens is not supported"}}"#,
        );
        assert!(parameter_error
            .message
            .starts_with("接口异常（HTTP 400）："));
        assert!(!parameter_error.message.contains("模型名不存在"));
        assert_eq!(
            http_error_status(404, b"").message,
            "接口地址错误（HTTP 404）"
        );
        assert_eq!(
            http_error_status(400, br#"{"error":{"message":"model_not_found"}}"#).message,
            "模型名不存在（HTTP 400）"
        );
        assert_eq!(
            http_error_status(500, br#"{"error":{"message":"upstream   timeout"}}"#).message,
            "接口异常（HTTP 500）：upstream timeout"
        );
        assert_eq!(
            http_error_status(500, b"<html>bad gateway</html>").message,
            "接口异常（HTTP 500）"
        );
    }

    #[tokio::test]
    async fn maps_network_and_invalid_url_failures() {
        let timeout = FakeSession::new([Err("request timed out".to_owned())]);
        assert_eq!(
            probe_api(&timeout, "https://api.example/v1", "", "")
                .await
                .unwrap_err()
                .message,
            "网络不通（连接超时）"
        );
        let invalid = FakeSession::default();
        assert!(probe_api(&invalid, "api.example/v1", "", "m")
            .await
            .unwrap_err()
            .message
            .starts_with("API 地址无效"));
        assert!(invalid.calls().is_empty());
    }
}
