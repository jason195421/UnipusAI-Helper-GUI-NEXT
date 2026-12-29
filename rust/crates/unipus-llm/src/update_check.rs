//! 启动时的版本更新检查（`unipus_helper/update_check.py`）：只提示，不自动下载或安装。
//!
//! 版本来源按顺序尝试（`update_check.py:3-5`）：
//! 1. GitHub Releases API 的最新 Release 标签（今后发布 Release 后无需改结构）；
//! 2. 回退到 `main` 分支 `unipus_helper/version.py` 中的 `APP_VERSION`。
//!
//! 与 Python 的差异（规格 §6 第 4 条：`urllib` 默认行为属"源码未定义"，Rust 侧自定并记录）：
//! - 请求头由本模块自定：`User-Agent: UnipusAI-Helper`（GitHub API 要求必须带 UA）、
//!   Releases 请求 `Accept: application/vnd.github+json`、raw 请求 `Accept: text/plain`。
//!   Python 走的是 `urllib` 默认的 `Python-urllib/3.x`，且不发 Accept。
//! - HTTP 统一走 [`crate::http::HttpSession`]（不跟随重定向）。Python `urlopen` 对非 2xx
//!   抛 `HTTPError`；这里把任何非 2xx 状态（含 3xx）都按 `HTTPError` 的路径处理，
//!   传输层失败（`get` 返回 `Err`）对应 `urllib` 的 `URLError`。

use std::cmp::Ordering;
use std::fmt;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::http::HttpSession;

/// 仓库标识（`update_check.py:15`）。
pub const GITHUB_REPO: &str = "jason195421/UnipusAI-Helper-GUI-NEXT";
/// 仓库主页（`update_check.py:16`）。
pub const REPO_URL: &str = "https://github.com/jason195421/UnipusAI-Helper-GUI-NEXT";
/// Releases 最新版本接口（`update_check.py:17`）。
pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/jason195421/UnipusAI-Helper-GUI-NEXT/releases/latest";
/// `main` 分支中的应用版本源文件（`update_check.py:18`）。
pub const MAIN_RAW_URL: &str =
    "https://raw.githubusercontent.com/jason195421/UnipusAI-Helper-GUI-NEXT/main/unipus_helper/version.py";
/// 默认超时 5.0 秒（`update_check.py:20`）。
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
/// 远端临时故障时写进 debug 日志的文案（`update_check.py:21`）。
pub const UNAVAILABLE_MESSAGE: &str = "检查更新暂时不可用";

/// 请求头（Rust 侧自定，见模块文档）。
pub const USER_AGENT: &str = "UnipusAI-Helper";
/// Releases 接口的 Accept。
const RELEASES_ACCEPT: &str = "application/vnd.github+json";
/// raw 源码的 Accept。
const RAW_ACCEPT: &str = "text/plain";

static VERSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^\s*APP_VERSION\s*=\s*["']([^"']+)["']"#).expect("APP_VERSION 正则合法")
});
static NUMBER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d+(?:\.\d+)*").expect("版本号正则合法"));

/// 远端返回空 body / 非 JSON 等**可预期的临时故障**（Python `UpdateUnavailable`，`update_check.py:27-28`）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UpdateCheckError {
    /// 对应 Python `UpdateUnavailable`：可预期的临时故障；
    /// `check_for_update` 用 [`UNAVAILABLE_MESSAGE`] 开头记 debug 日志。
    #[error("{0}")]
    Unavailable(String),
    /// 其它失败（网络 / 解析），对应 Python 最终抛出的 `RuntimeError`。
    #[error("{0}")]
    Failed(String),
}

/// 版本号的来源（`update_check.py:104`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VersionSource {
    /// GitHub Releases 的最新标签。
    Releases,
    /// `main` 分支源码里的 `APP_VERSION`。
    Main,
}

impl VersionSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Releases => "releases",
            Self::Main => "main",
        }
    }
}

impl fmt::Display for VersionSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// [`fetch_latest_version`] 的结果：Python 的 `{"version": str, "source": "releases"|"main"}`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestVersion {
    /// 最新版本号（已 `normalize_version`）。
    pub version: String,
    /// 版本号来源。
    pub source: VersionSource,
}

/// 发现新版本时的提示信息（`update_check.py:138-144`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateInfo {
    /// 最新版本号。
    pub version: String,
    /// 版本号来源。
    pub source: VersionSource,
    /// 当前版本（`str(current_version)`）。
    pub current: String,
    /// 仓库主页。
    pub url: String,
    /// 提示文案：`发现新版本 v{latest}（当前 v{current}），请 git pull 更新：{url}`。
    pub message: String,
}

/// `check_for_update` 的日志出口。Python 的 `logger` 参数是鸭子类型，只用到 `debug` / `info`
/// （`update_check.py:124-137`）；生产环境用 [`TracingLogger`]，测试里注入记录器。
pub trait UpdateLogger: Send + Sync {
    fn debug(&self, message: &str);
    fn info(&self, message: &str);
}

/// 转发到 `tracing` 的 [`UpdateLogger`]。
#[derive(Debug, Default, Clone, Copy)]
pub struct TracingLogger;

impl UpdateLogger for TracingLogger {
    fn debug(&self, message: &str) {
        tracing::debug!("{message}");
    }

    fn info(&self, message: &str) {
        tracing::info!("{message}");
    }
}

/// 把版本号转换成整数向量，忽略前缀 `v` 和非数字后缀（`update_check.py:31-36`）。
///
/// 取 `\d+(?:\.\d+)*` 的首个匹配按 `.` 切分。与 Python 的差异：某一段溢出 `u64`、或不是
/// ASCII 数字时（Python `int()` 任意精度且接受 Unicode 数字）整段视为"无版本号"。
pub fn version_key(value: &str) -> Vec<u64> {
    let Some(found) = NUMBER_RE.find(value) else {
        return Vec::new();
    };
    found
        .as_str()
        .split('.')
        .map(|part| part.parse::<u64>().ok())
        .collect::<Option<Vec<u64>>>()
        .unwrap_or_default()
}

/// 按数字分段比较版本号；`3.9.9 < 3.9.20`。缺少的分段按 0 处理（`update_check.py:39-49`）。
///
/// 返回 `1`（left 新）、`-1`（left 旧）、`0`（相等）。
pub fn compare_versions(left: &str, right: &str) -> i32 {
    let mut left_key = version_key(left);
    let mut right_key = version_key(right);
    let width = left_key.len().max(right_key.len());
    left_key.resize(width, 0);
    right_key.resize(width, 0);
    match left_key.cmp(&right_key) {
        Ordering::Greater => 1,
        Ordering::Less => -1,
        Ordering::Equal => 0,
    }
}

/// `candidate` 是否比 `current` 新（`update_check.py:52-53`）。
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) > 0
}

/// 取第一个数字串作为版本号，没有则返回空串（`update_check.py:56-58`）。
pub fn normalize_version(value: &str) -> String {
    NUMBER_RE
        .find(value)
        .map(|found| found.as_str().to_owned())
        .unwrap_or_default()
}

/// 从应用版本源文件中提取 `APP_VERSION`（`update_check.py:61-64`）。
pub fn extract_app_version(source: &str) -> String {
    VERSION_RE
        .captures(source)
        .and_then(|caps| caps.get(1))
        .map(|group| group.as_str().trim().to_owned())
        .unwrap_or_default()
}

/// 抓取过程中某一步的失败，按 Python 会抛出的异常类别归类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FetchError {
    /// `UpdateUnavailable`：reason 里带完整文案（`update_check.py:108-109`）。
    Unavailable(&'static str),
    /// 其它异常：reason 只记异常类型名（`update_check.py:110-111`）。
    Other(PyException),
}

/// Python 异常类别 → 类型名（对应 `type(exc).__name__`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PyException {
    /// `ValueError`：油猴版 Release、没有可用版本号、`APP_VERSION` 解析失败。
    ValueError,
    /// `HTTPError`：`urlopen` 收到非 2xx 状态。
    HttpError,
    /// `URLError`：传输层失败（连接、DNS、超时等）。
    UrlError,
    /// `AttributeError`：Releases 返回的 JSON 不是对象却调用了 `.get`。
    AttributeError,
}

impl PyException {
    const fn name(self) -> &'static str {
        match self {
            Self::ValueError => "ValueError",
            Self::HttpError => "HTTPError",
            Self::UrlError => "URLError",
            Self::AttributeError => "AttributeError",
        }
    }
}

/// Python 真值判断（`update_check.py:82` 的 `or` 链依赖它）。
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|x| x != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Python `str()` 对 JSON 值的近似（只对真值调用）。数组 / 对象 Python 输出 repr，这里用 JSON 文本近似。
fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(number) => number.to_string(),
        other => other.to_string(),
    }
}

fn request_headers(accept: &str) -> Vec<(&'static str, String)> {
    vec![
        ("User-Agent", USER_AGENT.to_owned()),
        ("Accept", accept.to_owned()),
    ]
}

/// `_read`（`update_check.py:67-73`）：GET 后依次按 Python `urlopen` 的失败方式归类。
async fn read_body(
    session: &dyn HttpSession,
    url: &str,
    accept: &str,
    timeout: Duration,
) -> Result<Vec<u8>, FetchError> {
    let (status, body) = session
        .get(url, &request_headers(accept), timeout)
        .await
        .map_err(|_| FetchError::Other(PyException::UrlError))?;
    if !(200..300).contains(&status) {
        return Err(FetchError::Other(PyException::HttpError));
    }
    if body.is_empty() {
        // 正式环境偶发 status=0/空 body：属于可预期的临时故障，不能当意外异常
        return Err(FetchError::Unavailable("响应 body 为空"));
    }
    Ok(body)
}

/// Releases 载荷 → 版本号（`update_check.py:76-88`）。
fn release_version(payload: &Value) -> Result<String, FetchError> {
    let empty = serde_json::Map::new();
    let map: &serde_json::Map<String, Value> = match payload {
        Value::Object(map) => map,
        // `(payload or {})`：假值当空字典，真值非字典则 `.get` 抛 AttributeError
        _ if !is_truthy(payload) => &empty,
        _ => return Err(FetchError::Other(PyException::AttributeError)),
    };
    let tag = is_truthy_map(map, "tag_name")
        .map(py_str)
        .or_else(|| is_truthy_map(map, "name").map(py_str))
        .unwrap_or_default();
    let tag = tag.trim();
    if tag.to_lowercase().starts_with("userscript-") {
        return Err(FetchError::Other(PyException::ValueError));
    }
    let version = normalize_version(tag);
    if version.is_empty() {
        return Err(FetchError::Other(PyException::ValueError));
    }
    Ok(version)
}

/// `payload.get(key)` 的真值筛选（`or` 链：假值继续看下一个键）。
fn is_truthy_map<'a>(map: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a Value> {
    map.get(key).filter(|value| is_truthy(value))
}

async fn fetch_release_version(
    session: &dyn HttpSession,
    timeout: Duration,
) -> Result<String, FetchError> {
    let body = read_body(session, RELEASES_API_URL, RELEASES_ACCEPT, timeout).await?;
    // 先按 replace 解码再解析，与 `body.decode("utf-8", "replace")` 一致
    let text = String::from_utf8_lossy(&body);
    let payload: Value = serde_json::from_str(&text)
        .map_err(|_| FetchError::Unavailable("Releases 返回内容不是有效 JSON"))?;
    release_version(&payload)
}

async fn fetch_raw_version(
    session: &dyn HttpSession,
    timeout: Duration,
) -> Result<String, FetchError> {
    let body = read_body(session, MAIN_RAW_URL, RAW_ACCEPT, timeout).await?;
    let version = extract_app_version(&String::from_utf8_lossy(&body));
    if version.is_empty() {
        return Err(FetchError::Other(PyException::ValueError));
    }
    Ok(version)
}

/// 优先取 Releases，失败后回退到 `main` 分支源码；都失败时返回错误（`update_check.py:99-114`）。
pub async fn fetch_latest_version(
    session: &dyn HttpSession,
    timeout: Duration,
) -> Result<LatestVersion, UpdateCheckError> {
    let mut reasons: Vec<String> = Vec::new();
    let mut unavailable = false;
    for (label, source) in [
        ("releases", VersionSource::Releases),
        ("main", VersionSource::Main),
    ] {
        let attempt = match source {
            VersionSource::Releases => fetch_release_version(session, timeout).await,
            VersionSource::Main => fetch_raw_version(session, timeout).await,
        };
        match attempt {
            Ok(version) => return Ok(LatestVersion { version, source }),
            Err(FetchError::Unavailable(message)) => {
                unavailable = true;
                reasons.push(format!("{label}: {message}"));
            }
            Err(FetchError::Other(exception)) => {
                reasons.push(format!("{label}: {}", exception.name()));
            }
        }
    }
    let detail = reasons.join("；");
    if unavailable {
        return Err(UpdateCheckError::Unavailable(detail));
    }
    Err(UpdateCheckError::Failed(if detail.is_empty() {
        "无法获取最新版本".to_owned()
    } else {
        detail
    }))
}

/// 检查是否有新版本（`update_check.py:117-144`）。
///
/// * `enabled` 关闭时完全不发请求；任何失败返回 `None`。
/// * `logger` 存在时：临时故障记 `debug("{UNAVAILABLE_MESSAGE}：{原因}")`，
///   其它失败记 `debug("更新检查失败（已忽略）：{原因}")`，已是最新记
///   `debug("更新检查：当前 v{current} 已是最新")`，有新版本记 `info(message)`。
pub async fn check_for_update(
    current_version: &str,
    enabled: bool,
    session: &dyn HttpSession,
    timeout: Duration,
    logger: Option<&dyn UpdateLogger>,
) -> Option<UpdateInfo> {
    if !enabled {
        return None;
    }
    let latest = match fetch_latest_version(session, timeout).await {
        Ok(latest) => latest,
        Err(UpdateCheckError::Unavailable(detail)) => {
            if let Some(logger) = logger {
                logger.debug(&format!("{UNAVAILABLE_MESSAGE}：{detail}"));
            }
            return None;
        }
        Err(UpdateCheckError::Failed(detail)) => {
            if let Some(logger) = logger {
                logger.debug(&format!("更新检查失败（已忽略）：{detail}"));
            }
            return None;
        }
    };
    if !is_newer_version(&latest.version, current_version) {
        if let Some(logger) = logger {
            logger.debug(&format!("更新检查：当前 v{current_version} 已是最新"));
        }
        return None;
    }
    let message = format!(
        "发现新版本 v{}（当前 v{}），请 git pull 更新：{}",
        latest.version, current_version, REPO_URL
    );
    if let Some(logger) = logger {
        logger.info(&message);
    }
    Some(UpdateInfo {
        version: latest.version,
        source: latest.source,
        current: current_version.to_owned(),
        url: REPO_URL.to_owned(),
        message,
    })
}

/// 后台执行检查，不阻塞启动（`update_check.py:147-166`）。
///
/// Python 起守护线程，这里起一个分离的 tokio 任务（返回的 `JoinHandle` 丢弃即分离）。
/// `enabled` 关闭时记 `debug("更新检查已关闭，未发起请求")` 并返回 `None`；
/// 结果非空且提供了 `on_result` 时调用一次（回调 panic 只会结束该任务，不影响主流程）。
pub fn start_update_check(
    current_version: &str,
    enabled: bool,
    session: Arc<dyn HttpSession>,
    timeout: Duration,
    logger: Option<Arc<dyn UpdateLogger>>,
    on_result: Option<Arc<dyn Fn(UpdateInfo) + Send + Sync>>,
) -> Option<tokio::task::JoinHandle<()>> {
    if !enabled {
        if let Some(logger) = &logger {
            logger.debug("更新检查已关闭，未发起请求");
        }
        return None;
    }
    let current_version = current_version.to_owned();
    Some(tokio::spawn(async move {
        let result = check_for_update(
            &current_version,
            true,
            session.as_ref(),
            timeout,
            logger.as_deref(),
        )
        .await;
        if let (Some(info), Some(on_result)) = (result, on_result) {
            on_result(info);
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// 预设响应（对应 Python `FakeOpener` 的 responses）。
    enum Reply {
        Body(Vec<u8>),
        Status(u16, Vec<u8>),
        Fail(String),
    }

    #[derive(Clone)]
    struct Call {
        url: String,
        headers: Vec<(String, String)>,
        timeout: Duration,
    }

    /// 按顺序返回预设响应，并记录每次调用。
    #[derive(Default)]
    struct FakeSession {
        responses: Mutex<VecDeque<Reply>>,
        calls: Mutex<Vec<Call>>,
    }

    impl FakeSession {
        fn push_json(&self, value: Value) {
            self.responses
                .lock()
                .unwrap()
                .push_back(Reply::Body(value.to_string().into_bytes()));
        }

        fn push_str(&self, body: &str) {
            self.responses
                .lock()
                .unwrap()
                .push_back(Reply::Body(body.as_bytes().to_vec()));
        }

        fn push_bytes(&self, body: &[u8]) {
            self.responses
                .lock()
                .unwrap()
                .push_back(Reply::Body(body.to_vec()));
        }

        fn push_status(&self, status: u16, body: &str) {
            self.responses
                .lock()
                .unwrap()
                .push_back(Reply::Status(status, body.as_bytes().to_vec()));
        }

        fn push_fail(&self, message: &str) {
            self.responses
                .lock()
                .unwrap()
                .push_back(Reply::Fail(message.to_owned()));
        }

        fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }

        fn urls(&self) -> Vec<String> {
            self.calls().into_iter().map(|call| call.url).collect()
        }

        fn header(&self, index: usize, name: &str) -> Option<String> {
            self.calls()[index]
                .headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        }
    }

    #[async_trait]
    impl HttpSession for FakeSession {
        async fn get(
            &self,
            url: &str,
            headers: &[(&str, String)],
            timeout: Duration,
        ) -> Result<(u16, Vec<u8>), String> {
            self.calls.lock().unwrap().push(Call {
                url: url.to_owned(),
                headers: headers
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), value.clone()))
                    .collect(),
                timeout,
            });
            let reply = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("没有更多预设响应");
            match reply {
                Reply::Body(body) => Ok((200, body)),
                Reply::Status(status, body) => Ok((status, body)),
                Reply::Fail(message) => Err(message),
            }
        }
    }

    /// 对应 Python `RecordingLogger`。
    #[derive(Default)]
    struct RecordingLogger {
        records: Mutex<Vec<(&'static str, String)>>,
    }

    impl UpdateLogger for RecordingLogger {
        fn debug(&self, message: &str) {
            self.records
                .lock()
                .unwrap()
                .push(("debug", message.to_owned()));
        }

        fn info(&self, message: &str) {
            self.records
                .lock()
                .unwrap()
                .push(("info", message.to_owned()));
        }
    }

    impl RecordingLogger {
        fn records(&self) -> Vec<(&'static str, String)> {
            self.records.lock().unwrap().clone()
        }

        fn has_level(&self, level: &str) -> bool {
            self.records().iter().any(|(l, _)| *l == level)
        }

        fn has_message_containing(&self, needle: &str) -> bool {
            self.records()
                .iter()
                .any(|(_, message)| message.contains(needle))
        }

        fn messages(&self) -> Vec<String> {
            self.records()
                .into_iter()
                .map(|(_, message)| message)
                .collect()
        }
    }

    /// Python 用例里的 main 分支源码片段：`'APP_VERSION = "3.9.21"\\n'`。
    const MAIN_SOURCE: &str = r#"APP_VERSION = "3.9.21"
"#;
    /// `test_userscript_release_uses_desktop_main_version` 用的片段：`'APP_VERSION = "3.9.20"\n'`。
    const MAIN_SOURCE_3_9_20: &str = r#"APP_VERSION = "3.9.20"
"#;

    // ---- tests/test_update_check.py::VersionCompareTests ----

    #[test]
    fn test_numeric_segments_compare_correctly() {
        assert!(compare_versions("3.9.20", "3.9.9") > 0);
        assert!(compare_versions("3.9.9", "3.9.20") < 0);
        assert_eq!(compare_versions("3.9.20", "v3.9.20"), 0);
        assert_eq!(compare_versions("3.9", "3.9.0"), 0);
        assert!(is_newer_version("3.9.20", "3.9.9"));
        assert!(!is_newer_version("3.9.9", "3.9.20"));
    }

    #[test]
    fn test_extract_app_version_from_source() {
        let source = r#"APP_VERSION = "3.9.20"
OTHER = 1
"#;
        assert_eq!(extract_app_version(source), "3.9.20");
        assert_eq!(extract_app_version("APP_VERSION = '4.0.1'"), "4.0.1");
        assert_eq!(extract_app_version("no version here"), "");
    }

    #[test]
    fn version_helpers_follow_python_search_semantics() {
        assert_eq!(version_key("v3.9.20"), vec![3, 9, 20]);
        assert_eq!(version_key("3.9.20-beta.7"), vec![3, 9, 20]);
        assert_eq!(version_key("1..2"), vec![1]);
        assert!(version_key("").is_empty());
        assert!(version_key("no digits").is_empty());
        assert_eq!(normalize_version("userscript-v0.1.3"), "0.1.3");
        assert_eq!(normalize_version("3.9.20-beta.7"), "3.9.20");
        assert_eq!(normalize_version(""), "");
        // 缺少的分段按 0 补齐
        assert_eq!(compare_versions("", "0.0"), 0);
        assert_eq!(compare_versions("1.0.0.1", "1.0"), 1);
        assert_eq!(compare_versions("1.0", "1.0.0.1"), -1);
        // 多行模式下行首可带空白，引号内首尾空白被 strip
        assert_eq!(
            extract_app_version("# c\n\n  APP_VERSION = ' 4.0.1 ' \n"),
            "4.0.1"
        );
        assert_eq!(extract_app_version("XAPP_VERSION = \"9.9\""), "");
    }

    #[test]
    fn urls_derive_from_repo() {
        assert!(REPO_URL.ends_with(GITHUB_REPO));
        assert!(RELEASES_API_URL.contains(GITHUB_REPO));
        assert!(MAIN_RAW_URL.contains(GITHUB_REPO));
        assert_eq!(GITHUB_REPO, "jason195421/UnipusAI-Helper-GUI-NEXT");
        assert_eq!(
            MAIN_RAW_URL,
            "https://raw.githubusercontent.com/jason195421/UnipusAI-Helper-GUI-NEXT/main/unipus_helper/version.py"
        );
        assert_eq!(UNAVAILABLE_MESSAGE, "检查更新暂时不可用");
        assert_eq!(DEFAULT_TIMEOUT, Duration::from_secs(5));
    }

    // ---- tests/test_update_check.py::UpdateCheckTests ----

    #[tokio::test]
    async fn test_new_version_detected_from_releases() {
        let session = FakeSession::default();
        session.push_json(json!({"tag_name": "v3.9.21"}));
        let logger = RecordingLogger::default();
        let result = check_for_update("3.9.20", true, &session, DEFAULT_TIMEOUT, Some(&logger))
            .await
            .expect("应发现新版本");
        assert_eq!(result.version, "3.9.21");
        assert_eq!(result.source, VersionSource::Releases);
        assert!(result.message.contains("git pull"));
        assert_eq!(session.calls()[0].timeout, DEFAULT_TIMEOUT);
        assert!(logger.has_level("info"));

        // Python 未断言但由源码确定的字段
        assert_eq!(result.current, "3.9.20");
        assert_eq!(result.url, REPO_URL);
        assert_eq!(
            result.message,
            format!("发现新版本 v3.9.21（当前 v3.9.20），请 git pull 更新：{REPO_URL}")
        );
        assert_eq!(session.urls(), [RELEASES_API_URL]);
    }

    #[tokio::test]
    async fn test_same_version_is_not_an_update() {
        let session = FakeSession::default();
        session.push_json(json!({"tag_name": "v3.9.20"}));
        let logger = RecordingLogger::default();
        let result =
            check_for_update("3.9.20", true, &session, DEFAULT_TIMEOUT, Some(&logger)).await;
        assert!(result.is_none());
        assert_eq!(
            logger.messages(),
            [format!("更新检查：当前 v3.9.20 已是最新")]
        );
    }

    #[tokio::test]
    async fn test_userscript_release_uses_desktop_main_version() {
        let session = FakeSession::default();
        session.push_json(json!({"tag_name": "userscript-v0.1.3"}));
        session.push_str(MAIN_SOURCE_3_9_20);
        let result = check_for_update("3.9.19", true, &session, DEFAULT_TIMEOUT, None)
            .await
            .expect("应回退到 main 分支");
        assert_eq!(
            (result.source.as_str(), result.version.as_str()),
            ("main", "3.9.20")
        );
    }

    #[tokio::test]
    async fn test_falls_back_to_main_raw_when_releases_fail() {
        let session = FakeSession::default();
        session.push_fail("no releases");
        session.push_str(r#"APP_VERSION = "3.9.21""#);
        let result = check_for_update("3.9.20", true, &session, DEFAULT_TIMEOUT, None)
            .await
            .expect("应回退到 main 分支");
        assert_eq!(result.version, "3.9.21");
        assert_eq!(result.source, VersionSource::Main);
        assert_eq!(session.urls(), [RELEASES_API_URL, MAIN_RAW_URL]);
    }

    #[tokio::test]
    async fn test_remote_parse_failure_is_silent() {
        let session = FakeSession::default();
        session.push_fail("404");
        session.push_str("print('no version')");
        let logger = RecordingLogger::default();
        let result =
            check_for_update("3.9.20", true, &session, DEFAULT_TIMEOUT, Some(&logger)).await;
        assert!(result.is_none());
        assert!(logger.has_level("debug"));
        assert!(!logger.has_level("info"));
        assert_eq!(
            logger.messages(),
            [format!(
                "更新检查失败（已忽略）：releases: URLError；main: ValueError"
            )]
        );
    }

    #[tokio::test]
    async fn test_empty_body_reports_temporarily_unavailable() {
        let session = FakeSession::default();
        session.push_str("");
        session.push_str("");
        let logger = RecordingLogger::default();
        let result =
            check_for_update("3.9.20", true, &session, DEFAULT_TIMEOUT, Some(&logger)).await;
        assert!(result.is_none());
        assert!(logger.has_message_containing(UNAVAILABLE_MESSAGE));
        assert_eq!(
            logger.messages(),
            [format!(
                "{UNAVAILABLE_MESSAGE}：releases: 响应 body 为空；main: 响应 body 为空"
            )]
        );
    }

    #[tokio::test]
    async fn test_malformed_json_reports_temporarily_unavailable() {
        let session = FakeSession::default();
        session.push_bytes(b"{not-json");
        session.push_str("");
        let logger = RecordingLogger::default();
        let result =
            check_for_update("3.9.20", true, &session, DEFAULT_TIMEOUT, Some(&logger)).await;
        assert!(result.is_none());
        assert!(logger.has_message_containing(UNAVAILABLE_MESSAGE));
        assert_eq!(
            logger.messages(),
            [format!(
                "{UNAVAILABLE_MESSAGE}：releases: Releases 返回内容不是有效 JSON；main: 响应 body 为空"
            )]
        );
    }

    #[tokio::test]
    async fn test_timeout_is_silent() {
        let session = FakeSession::default();
        session.push_fail("timed out");
        session.push_fail("timed out");
        let logger = RecordingLogger::default();
        let result = check_for_update(
            "3.9.20",
            true,
            &session,
            Duration::from_secs(5),
            Some(&logger),
        )
        .await;
        assert!(result.is_none());
        assert_eq!(session.calls()[0].timeout, Duration::from_secs(5));
        assert!(logger.has_level("debug"));
    }

    #[tokio::test]
    async fn test_disabled_sends_no_request() {
        let session = FakeSession::default();
        session.push_json(json!({"tag_name": "v9.9.9"}));
        let logger = RecordingLogger::default();
        assert!(
            check_for_update("3.9.20", false, &session, DEFAULT_TIMEOUT, Some(&logger))
                .await
                .is_none()
        );
        // 关闭状态下 check_for_update 本身不记日志（update_check.py:118-119）
        assert!(logger.messages().is_empty());
        let thread_logger = Arc::new(RecordingLogger::default());
        let thread = start_update_check(
            "3.9.20",
            false,
            Arc::new(FakeSession::default()),
            DEFAULT_TIMEOUT,
            Some(thread_logger.clone()),
            Some(Arc::new(|_| {})),
        );
        assert!(thread.is_none());
        assert!(session.calls().is_empty());
        assert_eq!(thread_logger.messages(), ["更新检查已关闭，未发起请求"]);
    }

    #[tokio::test]
    async fn test_background_check_notifies_once() {
        let session = Arc::new(FakeSession::default());
        session.push_json(json!({"tag_name": "v3.9.21"}));
        let received: Arc<Mutex<Vec<UpdateInfo>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&received);
        let thread = start_update_check(
            "3.9.20",
            true,
            session,
            DEFAULT_TIMEOUT,
            None,
            Some(Arc::new(move |info| sink.lock().unwrap().push(info))),
        )
        .expect("应启动后台检查");
        thread.await.expect("后台任务不应 panic");
        let received = received.lock().unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].version, "3.9.21");
    }

    #[tokio::test]
    async fn test_background_check_without_result_does_not_notify() {
        let session = Arc::new(FakeSession::default());
        session.push_json(json!({"tag_name": "v3.9.20"}));
        let received: Arc<Mutex<Vec<UpdateInfo>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&received);
        let logger = Arc::new(RecordingLogger::default());
        let thread = start_update_check(
            "3.9.20",
            true,
            session,
            DEFAULT_TIMEOUT,
            Some(logger.clone()),
            Some(Arc::new(move |info| sink.lock().unwrap().push(info))),
        )
        .expect("应启动后台检查");
        thread.await.expect("后台任务不应 panic");
        assert!(received.lock().unwrap().is_empty());
        assert!(logger.has_message_containing("已是最新"));
    }

    // ---- Rust 侧自定行为的固定 ----

    #[tokio::test]
    async fn requests_carry_user_agent_and_accept() {
        let session = FakeSession::default();
        session.push_json(json!({"tag_name": "userscript-v0.1.3"}));
        session.push_str(MAIN_SOURCE);
        check_for_update("3.9.19", true, &session, DEFAULT_TIMEOUT, None)
            .await
            .expect("应回退到 main 分支");
        assert_eq!(session.header(0, "User-Agent").as_deref(), Some(USER_AGENT));
        assert_eq!(
            session.header(0, "Accept").as_deref(),
            Some("application/vnd.github+json")
        );
        assert_eq!(session.header(1, "User-Agent").as_deref(), Some(USER_AGENT));
        assert_eq!(session.header(1, "Accept").as_deref(), Some("text/plain"));
        assert_eq!(session.calls().len(), 2);
    }

    #[tokio::test]
    async fn non_2xx_status_falls_back_like_http_error() {
        let session = FakeSession::default();
        session.push_status(404, "Not Found");
        session.push_status(503, "");
        let logger = RecordingLogger::default();
        let result =
            check_for_update("3.9.20", true, &session, DEFAULT_TIMEOUT, Some(&logger)).await;
        assert!(result.is_none());
        assert_eq!(session.urls(), [RELEASES_API_URL, MAIN_RAW_URL]);
        // 非 2xx 走 HTTPError 路径，不会因为 body 为空变成"暂时不可用"
        assert_eq!(
            logger.messages(),
            ["更新检查失败（已忽略）：releases: HTTPError；main: HTTPError"]
        );
    }

    #[tokio::test]
    async fn release_payload_follows_python_or_chain() {
        // 没有可用版本号 → ValueError
        for payload in [
            json!(null),
            json!(0),
            json!([]),
            json!({}),
            json!({"tag_name": "beta"}),
            json!({"tag_name": "   "}),
        ] {
            let session = FakeSession::default();
            session.push_json(payload.clone());
            session.push_str("");
            let logger = RecordingLogger::default();
            let result =
                check_for_update("3.9.20", true, &session, DEFAULT_TIMEOUT, Some(&logger)).await;
            assert!(result.is_none());
            assert_eq!(
                logger.messages(),
                [format!(
                    "{UNAVAILABLE_MESSAGE}：releases: ValueError；main: 响应 body 为空"
                )],
                "payload={payload}"
            );
        }
        // 真值但不是对象 → .get 抛 AttributeError
        for payload in [json!([1]), json!("v1"), json!(1)] {
            let session = FakeSession::default();
            session.push_json(payload.clone());
            session.push_str("");
            let logger = RecordingLogger::default();
            let result =
                check_for_update("3.9.20", true, &session, DEFAULT_TIMEOUT, Some(&logger)).await;
            assert!(result.is_none());
            assert_eq!(
                logger.messages(),
                [format!(
                    "{UNAVAILABLE_MESSAGE}：releases: AttributeError；main: 响应 body 为空"
                )],
                "payload={payload}"
            );
        }
        // tag_name 为空时退到 name；大小写不敏感的 userscript- 前缀
        let session = FakeSession::default();
        session.push_json(json!({"name": "V3.9.22"}));
        let result = check_for_update("3.9.20", true, &session, DEFAULT_TIMEOUT, None)
            .await
            .expect("应从 name 取到版本");
        assert_eq!(result.version, "3.9.22");
        assert_eq!(result.source, VersionSource::Releases);

        let session = FakeSession::default();
        session.push_json(json!({"tag_name": "UserScript-V0.1.3"}));
        session.push_str(r#"APP_VERSION = "3.9.22""#);
        let result = check_for_update("3.9.20", true, &session, DEFAULT_TIMEOUT, None)
            .await
            .expect("油猴版 Release 应回退 main");
        assert_eq!(result.source, VersionSource::Main);
    }

    #[tokio::test]
    async fn invalid_utf8_is_replaced_before_json_parsing() {
        // b"{\"tag_name\":\"v\xff1.2\"}" 在 Python 里 replace 解码后仍是合法 JSON
        let session = FakeSession::default();
        session.push_bytes(b"{\"tag_name\":\"v\xff1.2\"}");
        let result = check_for_update("1.1", true, &session, DEFAULT_TIMEOUT, None)
            .await
            .expect("replace 解码后应能解析");
        assert_eq!(result.version, "1.2");
    }

    #[tokio::test]
    async fn fetch_latest_version_joins_reasons_with_fullwidth_semicolon() {
        let session = FakeSession::default();
        session.push_str("");
        session.push_bytes(b"[");
        assert_eq!(
            fetch_latest_version(&session, DEFAULT_TIMEOUT).await,
            Err(UpdateCheckError::Unavailable(
                // main 分支不解析 JSON，只对源码跑正则："[" 解析失败是 ValueError
                "releases: 响应 body 为空；main: ValueError".to_owned()
            ))
        );

        let session = FakeSession::default();
        session.push_fail("boom");
        session.push_str("no version");
        assert_eq!(
            fetch_latest_version(&session, DEFAULT_TIMEOUT).await,
            Err(UpdateCheckError::Failed(
                "releases: URLError；main: ValueError".to_owned()
            ))
        );

        // 任一来源是"暂时不可用"就整体按不可用处理（`unavailable` 标志）
        let session = FakeSession::default();
        session.push_fail("boom");
        session.push_str("");
        assert_eq!(
            fetch_latest_version(&session, DEFAULT_TIMEOUT).await,
            Err(UpdateCheckError::Unavailable(
                "releases: URLError；main: 响应 body 为空".to_owned()
            ))
        );
    }

    #[test]
    fn latest_version_source_serializes_like_python_string() {
        assert_eq!(VersionSource::Releases.to_string(), "releases");
        assert_eq!(VersionSource::Main.to_string(), "main");
        assert_eq!(json!(VersionSource::Main).to_string(), "\"main\"");
    }
}
