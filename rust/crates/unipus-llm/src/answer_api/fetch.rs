//! 拉取官方答案（fetch_answers 状态机）。
//!
//! 对应 Python unipus_helper/answer_api.py:487-584：只对 5xx 与网络错误重试，
//! 3xx / 400 / 401 / 403 / 404 / 其它 <500 立即失败；成功后解密并展平。

use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tracing::warn;

use super::{
    code_message, flatten_items, is_valid_instance, is_valid_node, validate_answer_api_host,
    AnswerApiError,
};
use crate::answer_api::jwt::build_token;
use crate::http::HttpSession;

/// 调用参数。
#[derive(Debug, Clone)]
pub struct FetchOptions {
    pub open_id: String,
    pub secret: String,
    pub host: String,
    pub timeout: f64,
    /// 额外重试次数；总尝试次数 = retries + 1。
    pub retries: u32,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            open_id: super::PLACEHOLDER_OPEN_ID.to_owned(),
            secret: super::DEFAULT_SECRET.to_owned(),
            host: super::DEFAULT_HOST.to_owned(),
            timeout: 30.0,
            retries: 2,
        }
    }
}

/// 拉取结果。
#[derive(Debug, Clone, PartialEq)]
pub enum FetchOutcome {
    Success {
        k: String,
        publish_version: Option<Value>,
        items: Vec<Value>,
        flat: Vec<Option<String>>,
    },
    Failure {
        code: i64,
        message: String,
        http_status: Option<u16>,
        k: Option<String>,
        missing_dependency: bool,
    },
}

impl FetchOutcome {
    pub fn ok(&self) -> bool {
        matches!(self, FetchOutcome::Success { .. })
    }

    pub fn message(&self) -> &str {
        match self {
            FetchOutcome::Success { .. } => "成功",
            FetchOutcome::Failure { message, .. } => message,
        }
    }

    fn fail(code: i64, message: impl Into<String>) -> Self {
        FetchOutcome::Failure {
            code,
            message: message.into(),
            http_status: None,
            k: None,
            missing_dependency: false,
        }
    }
}

/// 重试等待与日志，测试里替换成可控实现。
#[async_trait]
pub trait FetchHooks: Send + Sync {
    async fn sleep(&self, seconds: f64);
    fn log(&self, message: &str);
}

/// 生产实现：tokio 休眠 + tracing 日志。
pub struct DefaultFetchHooks;

#[async_trait]
impl FetchHooks for DefaultFetchHooks {
    async fn sleep(&self, seconds: f64) {
        tokio::time::sleep(Duration::from_secs_f64(seconds.max(0.0))).await;
    }

    fn log(&self, message: &str) {
        warn!("{message}");
    }
}

/// 请求地址：{host}/course/api/v3/answer/{instance}/{node}/default。
pub fn answer_url(host: &str, instance: &str, node: &str) -> String {
    const INSTANCE_SAFE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b':')
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'+');
    const NODE_SAFE: &percent_encoding::AsciiSet =
        &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'_');
    let instance = percent_encoding::utf8_percent_encode(instance, INSTANCE_SAFE);
    let node = percent_encoding::utf8_percent_encode(node, NODE_SAFE);
    format!("{host}{}/{instance}/{node}/default", super::ANSWER_API_PATH)
}

pub async fn fetch_answers<S, H>(
    session: &S,
    hooks: &H,
    instance: &str,
    node: &str,
    opts: &FetchOptions,
) -> FetchOutcome
where
    S: HttpSession + ?Sized,
    H: FetchHooks + ?Sized,
{
    let instance = instance.trim();
    let node = node.trim();
    if instance.is_empty() || node.is_empty() {
        return FetchOutcome::fail(-1, "课程实例或任务节点为空");
    }
    if !is_valid_instance(instance) || !is_valid_node(node) {
        return FetchOutcome::fail(-1, "课程实例或任务节点格式非法");
    }
    let safe_host = match validate_answer_api_host(&opts.host, false) {
        Ok(host) => host,
        Err(message) => return FetchOutcome::fail(-1, message),
    };
    let token = match build_token(&opts.open_id, &opts.secret, super::ISSUER, None, None) {
        Ok(token) => token,
        Err(AnswerApiError::Message(message)) => return FetchOutcome::fail(-1, message),
        Err(AnswerApiError::Dependency(message)) => return FetchOutcome::fail(-1, message),
    };
    let url = answer_url(&safe_host, instance, node);
    let headers: Vec<(&str, String)> = vec![
        ("x-annotator-auth-token", token.clone()),
        ("Accept", "application/json".to_owned()),
    ];
    let secrets: Vec<&str> = vec![opts.secret.as_str(), opts.open_id.as_str(), token.as_str()];
    let attempts = opts.retries as usize + 1;
    let mut last_error = String::new();

    for attempt in 0..attempts {
        match session
            .get(
                &url,
                &headers,
                Duration::from_secs_f64(opts.timeout.max(0.0)),
            )
            .await
        {
            Err(exc) => {
                let class = error_class(&exc);
                last_error = super::redact_error_text(&format!("{class}: {exc}"), &secrets);
            }
            Ok((status, body)) => {
                let status = status as u16;
                if status == 200 {
                    return match parse_success_body(&body, &secrets) {
                        Ok(outcome) => outcome,
                        Err(outcome) => outcome,
                    };
                }
                last_error = format!("HTTP {status}");
                if (300..400).contains(&status) {
                    return FetchOutcome::Failure {
                        code: status as i64,
                        message: format!("HTTP {status}（答案接口拒绝重定向）"),
                        http_status: Some(status),
                        k: None,
                        missing_dependency: false,
                    };
                }
                if matches!(status, 400 | 401 | 403 | 404) {
                    return FetchOutcome::Failure {
                        code: status as i64,
                        message: format!("HTTP {status}（签名、iss 或任务标识不正确）"),
                        http_status: Some(status),
                        k: None,
                        missing_dependency: false,
                    };
                }
                if status < 500 {
                    return FetchOutcome::Failure {
                        code: status as i64,
                        message: format!("HTTP {status}"),
                        http_status: Some(status),
                        k: None,
                        missing_dependency: false,
                    };
                }
                // 仅 5xx 落到这里继续重试
            }
        }
        if attempt + 1 < attempts {
            let delay = super::RETRY_DELAYS[attempt.min(super::RETRY_DELAYS.len() - 1)];
            hooks.log(&format!(
                "    答案接口请求失败（{last_error}），{delay:.0}s 后重试"
            ));
            hooks.sleep(delay).await;
        }
    }
    FetchOutcome::fail(-1, format!("请求失败：{last_error}"))
}

/// Python 用 type(exc).__name__ 作为异常类名；reqwest 的错误串本身已含类别，这里统一标注。
fn error_class(message: &str) -> &'static str {
    if message.contains("timed out") || message.contains("deadline") {
        "Timeout"
    } else if message.contains("connect") {
        "ConnectionError"
    } else {
        "RequestError"
    }
}

/// 解析 200 响应体。Err 里已经是构造好的失败结果。
fn parse_success_body(body: &[u8], secrets: &[&str]) -> Result<FetchOutcome, FetchOutcome> {
    let text = std::str::from_utf8(body).map_err(|_| FetchOutcome::fail(200, "响应不是 JSON"))?;
    let value: Value =
        serde_json::from_str(text).map_err(|_| FetchOutcome::fail(200, "响应不是 JSON"))?;
    let Some(object) = value.as_object() else {
        return Err(FetchOutcome::fail(200, "响应结构异常"));
    };
    let code = object.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let message = object
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| code_message(code).to_owned());
        return Err(FetchOutcome::fail(code, message));
    }
    let k = object
        .get("k")
        .map(value_to_plain_string)
        .unwrap_or_default();
    let data = object
        .get("data")
        .map(value_to_plain_string)
        .unwrap_or_default();
    let publish_version = object.get("publish_version").cloned();
    let failure = |message: String| FetchOutcome::Failure {
        code: 0,
        message,
        http_status: None,
        k: Some(k.clone()),
        missing_dependency: false,
    };
    let _ = secrets; // 解密错误文案由 core 给出，不含敏感串
    let items =
        unipus_core::crypto::decrypt_answers(&data, &k).map_err(|e| failure(e.to_string()))?;
    let flat = flatten_items(&items);
    Ok(FetchOutcome::Success {
        k,
        publish_version,
        items,
        flat,
    })
}

/// Python 的 str() 对 None 给 "None"，但这里 data/k 缺省应为空串，与 or "" 语义一致。
fn value_to_plain_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::answer_api::child_answers;
    use crate::answer_api::AnswerApiError;
    use std::sync::Mutex;

    /// 假会话：按顺序返回预设响应，并记录请求次数。
    struct FakeSession {
        responses: Mutex<Vec<Result<(u16, Vec<u8>), String>>>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeSession {
        fn new(responses: Vec<Result<(u16, Vec<u8>), String>>) -> Self {
            Self {
                responses: Mutex::new(responses),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl HttpSession for FakeSession {
        async fn get(
            &self,
            url: &str,
            _headers: &[(&str, String)],
            _timeout: Duration,
        ) -> Result<(u16, Vec<u8>), String> {
            self.calls.lock().unwrap().push(url.to_owned());
            self.responses.lock().unwrap().remove(0)
        }
    }

    struct RecordingHooks {
        sleeps: Mutex<Vec<f64>>,
        logs: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl FetchHooks for RecordingHooks {
        async fn sleep(&self, seconds: f64) {
            self.sleeps.lock().unwrap().push(seconds);
        }
        fn log(&self, message: &str) {
            self.logs.lock().unwrap().push(message.to_owned());
        }
    }

    fn hooks() -> RecordingHooks {
        RecordingHooks {
            sleeps: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
        }
    }

    fn encrypted(k: &str, items: &[Value]) -> String {
        // 与 core 的 crypto 约定一致：明文 JSON、零填充、AES-ECB、unipus.+hex
        let plain = serde_json::to_string(items).unwrap();
        unipus_core::crypto::encrypt_answers_for_test(plain.as_bytes(), k).unwrap()
    }

    fn body(status_json: Value) -> Vec<u8> {
        serde_json::to_vec(&status_json).unwrap()
    }

    #[tokio::test]
    async fn success_decrypts_and_flattens() {
        let k = "20250101";
        let data = encrypted(
            k,
            &[serde_json::json!({"answer": {"children": [{"answers": ["A"]}, {"answers": [""]}]}})],
        );
        let session = FakeSession::new(vec![Ok((
            200,
            body(serde_json::json!({
                "code": 0, "k": k, "publish_version": 7, "data": data
            })),
        ))]);
        let hooks = hooks();
        let outcome = fetch_answers(
            &session,
            &hooks,
            "course-v2:a",
            "abcdefabcdefabcdef",
            &FetchOptions::default(),
        )
        .await;
        let FetchOutcome::Success {
            k,
            publish_version,
            items,
            flat,
        } = outcome
        else {
            panic!("{outcome:?}")
        };
        assert_eq!(k, "20250101");
        assert_eq!(publish_version, Some(serde_json::json!(7)));
        assert_eq!(items.len(), 1);
        assert_eq!(flat, vec![Some("A".to_owned()), None]);
    }

    #[tokio::test]
    async fn retries_only_on_5xx_and_network_errors() {
        let k = "20250101";
        let data = encrypted(k, &[]);
        let session = FakeSession::new(vec![
            Err("connection refused".into()),
            Ok((503, b"{}".to_vec())),
            Ok((
                200,
                body(serde_json::json!({"code": 0, "k": k, "data": data})),
            )),
        ]);
        let hooks = hooks();
        let outcome = fetch_answers(
            &session,
            &hooks,
            "course-v2:a",
            "abcdefabcdefabcdef",
            &FetchOptions::default(),
        )
        .await;
        assert!(outcome.ok(), "{outcome:?}");
        assert_eq!(*hooks.sleeps.lock().unwrap(), vec![1.0, 3.0]);
        assert_eq!(hooks.logs.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn gives_up_after_retries() {
        let session = FakeSession::new(vec![
            Ok((500, b"".to_vec())),
            Ok((502, b"".to_vec())),
            Ok((504, b"".to_vec())),
        ]);
        let hooks = hooks();
        let outcome = fetch_answers(
            &session,
            &hooks,
            "course-v2:a",
            "abcdefabcdefabcdef",
            &FetchOptions::default(),
        )
        .await;
        let FetchOutcome::Failure { code, message, .. } = outcome else {
            panic!()
        };
        assert_eq!(code, -1);
        assert_eq!(message, "请求失败：HTTP 504");
        assert_eq!(*hooks.sleeps.lock().unwrap(), vec![1.0, 3.0]);
    }

    #[tokio::test]
    async fn non_5xx_statuses_fail_immediately() {
        let cases: Vec<(u16, &str)> = vec![
            (302, "HTTP 302（答案接口拒绝重定向）"),
            (401, "HTTP 401（签名、iss 或任务标识不正确）"),
            (403, "HTTP 403（签名、iss 或任务标识不正确）"),
            (404, "HTTP 404（签名、iss 或任务标识不正确）"),
            (418, "HTTP 418"),
        ];
        for (status, message) in cases {
            let session =
                FakeSession::new(vec![Ok((status, b"".to_vec())), Ok((200, b"{}".to_vec()))]);
            let hooks = hooks();
            let outcome = fetch_answers(
                &session,
                &hooks,
                "course-v2:a",
                "abcdefabcdefabcdef",
                &FetchOptions::default(),
            )
            .await;
            let FetchOutcome::Failure {
                code, http_status, ..
            } = &outcome
            else {
                panic!()
            };
            assert_eq!(*code, status as i64);
            assert_eq!(*http_status, Some(status));
            assert_eq!(outcome.message(), message);
            assert!(hooks.sleeps.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn validation_errors_do_not_touch_network() {
        let session = FakeSession::new(vec![]);
        let hooks = hooks();
        let opts = FetchOptions::default();
        let empty = fetch_answers(&session, &hooks, " ", "node", &opts).await;
        assert_eq!(empty.message(), "课程实例或任务节点为空");
        let bad = fetch_answers(&session, &hooks, "course-v2:a", "x", &opts).await;
        assert_eq!(bad.message(), "课程实例或任务节点格式非法");
        let mut opts = opts;
        opts.host = "http://insecure".into();
        let insecure =
            fetch_answers(&session, &hooks, "course-v2:a", "abcdefabcdefabcdef", &opts).await;
        assert_eq!(insecure.message(), "答案接口仅允许使用 https:// 协议");
        assert!(session.calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn business_error_uses_code_message() {
        let session = FakeSession::new(vec![Ok((200, body(serde_json::json!({"code": 2}))))]);
        let hooks = hooks();
        let outcome = fetch_answers(
            &session,
            &hooks,
            "course-v2:a",
            "abcdefabcdefabcdef",
            &FetchOptions::default(),
        )
        .await;
        assert_eq!(
            outcome.message(),
            "该任务没有答案记录（taskId 可能取成了祖先节点）"
        );
        let session = FakeSession::new(vec![Ok((
            200,
            body(serde_json::json!({"code": 100100, "message": "用户不存在"})),
        ))]);
        let outcome = fetch_answers(
            &session,
            &hooks,
            "course-v2:a",
            "abcdefabcdefabcdef",
            &FetchOptions::default(),
        )
        .await;
        assert_eq!(outcome.message(), "用户不存在");
    }

    #[tokio::test]
    async fn non_json_body_is_reported() {
        let session = FakeSession::new(vec![Ok((200, b"<html>".to_vec()))]);
        let hooks = hooks();
        let outcome = fetch_answers(
            &session,
            &hooks,
            "course-v2:a",
            "abcdefabcdefabcdef",
            &FetchOptions::default(),
        )
        .await;
        assert_eq!(outcome.message(), "响应不是 JSON");
    }

    #[tokio::test]
    async fn answer_url_quotes_only_unsafe_characters() {
        assert_eq!(
            answer_url("https://h.example", "course-v2:a+b.c-d_e", "abc_DEF-12"),
            "https://h.example/course/api/v3/answer/course-v2:a+b.c-d_e/abc_DEF-12/default"
        );
    }

    #[tokio::test]
    async fn child_answers_and_error_shape() {
        // answer 是字符串但不是 JSON → None（Python json.loads 失败返回 None）
        assert_eq!(
            child_answers(&serde_json::json!({"answer": "not json"})),
            None
        );
        assert_eq!(
            child_answers(&serde_json::json!({"answer": {}})),
            Some(vec![])
        );
        assert!(matches!(
            AnswerApiError::message("x"),
            AnswerApiError::Message(_)
        ));
    }
}
