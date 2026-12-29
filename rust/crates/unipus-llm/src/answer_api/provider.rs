//! 与主流程对接的官方答案 Provider（OfficialAnswerProvider）。
//!
//! 对应 Python unipus_helper/answer_api.py:728-1036：负责地址解析、openId 来源、
//! 节流、缓存、拉取，以及按游标对齐小题组。

use std::sync::{Arc, LazyLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::cache::AnswerCache;
use super::fetch::{fetch_answers, DefaultFetchHooks, FetchHooks, FetchOptions, FetchOutcome};
use super::{
    child_answers, flatten_items, mask_open_id, parse_player_url, task_key, DEFAULT_HOST,
    DEFAULT_SECRET, MIN_REQUEST_INTERVAL, PLACEHOLDER_OPEN_ID,
};
use crate::http::{HttpSession, ReqwestSession};
use unipus_core::config::Config;

/// 整道大题每个小题都有答案才算客观题可用（Python is_objective_answers 对 list[list[str]]）。
fn all_groups_filled(values: &[Vec<String>]) -> bool {
    !values.is_empty() && values.iter().all(|group| !group.is_empty())
}

/// 页面上下文：当前地址与 jwt cookie（Python 版通过 driver 取）。
#[derive(Debug, Default, Clone)]
pub struct PageContext {
    pub current_url: Option<String>,
    pub jwt_cookie: Option<String>,
}

/// 统计计数。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ProviderStats {
    pub requests: u64,
    pub cache_hits: u64,
    pub used: u64,
    pub fallback: u64,
}

/// 用于 snapshot()/describe() 的只读状态。
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderSnapshot {
    pub enabled: bool,
    pub active: bool,
    pub abandoned: bool,
    pub reason: String,
    pub instance: String,
    pub node: String,
    pub k: String,
    pub items: usize,
    pub flat: usize,
    pub cursor: usize,
    pub open_id: String,
    pub open_id_source: String,
    pub stats: ProviderStats,
}

/// 构造参数，默认值与 Python 一致。
pub struct ProviderConfig {
    pub enabled: bool,
    pub secret: String,
    pub host: String,
    pub timeout: f64,
    pub configured_open_id: String,
}

impl ProviderConfig {
    /// 从应用配置读取，缺省规则与 Python 版相同（truthy、strip、超时夹到 5..120）。
    pub fn from_config(config: &Config) -> Self {
        Self {
            enabled: config.answer_api_enabled,
            secret: config.answer_api_secret.trim().to_owned(),
            host: config.answer_api_host.trim().to_owned(),
            timeout: config.answer_api_timeout.clamp(5.0, 120.0),
            configured_open_id: config.answer_api_open_id.trim().to_owned(),
        }
    }
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            secret: String::new(),
            host: String::new(),
            timeout: 30.0,
            configured_open_id: String::new(),
        }
    }
}

/// 日志回调。
pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;
/// 时钟回调（秒）。
pub type ClockFn = Arc<dyn Fn() -> f64 + Send + Sync>;

static NOOP_LOG: LazyLock<LogFn> = LazyLock::new(|| Arc::new(|_: &str| {}));
static SYSTEM_CLOCK: LazyLock<ClockFn> = LazyLock::new(|| Arc::new(|| now_seconds()));

fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// 官方答案 Provider。
pub struct OfficialAnswerProvider {
    cfg: ProviderConfig,
    session: Arc<dyn HttpSession>,
    hooks: Arc<dyn FetchHooks>,
    cache: AnswerCache,
    log: LogFn,
    clock: ClockFn,

    instance: String,
    node: String,
    task_url: String,
    k: String,
    publish_version: Option<Value>,
    items: Vec<Value>,
    flat: Vec<Option<String>>,
    open_id: String,
    open_id_source: String,
    active: bool,
    abandoned: bool,
    reason: String,
    cursor: usize,
    last_request: f64,
    disabled_reason: String,
    pub stats: ProviderStats,
}

impl OfficialAnswerProvider {
    /// 生产构造：reqwest 会话、默认节流时钟。
    pub fn new(config: &Config) -> Self {
        Self::with_parts(
            ProviderConfig::from_config(config),
            config.answer_api_cache,
            None,
            None,
            None,
            None,
        )
    }

    /// 完全可注入的构造，供测试使用。
    pub fn with_parts(
        cfg: ProviderConfig,
        cache_enabled: bool,
        cache_path: Option<std::path::PathBuf>,
        session: Option<Arc<dyn HttpSession>>,
        hooks: Option<Arc<dyn FetchHooks>>,
        log: Option<LogFn>,
    ) -> Self {
        let secret = if cfg.secret.is_empty() {
            DEFAULT_SECRET.to_owned()
        } else {
            cfg.secret.clone()
        };
        let host = if cfg.host.is_empty() {
            DEFAULT_HOST.to_owned()
        } else {
            cfg.host.clone()
        };
        let cfg = ProviderConfig {
            secret,
            host,
            ..cfg
        };
        let reason = if cfg.enabled {
            "尚未准备".to_owned()
        } else {
            "已在配置里关闭官方答案接口".to_owned()
        };
        Self {
            cfg,
            session: session.unwrap_or_else(|| Arc::new(ReqwestSession::new())),
            hooks: hooks.unwrap_or_else(|| Arc::new(DefaultFetchHooks)),
            cache: AnswerCache::new(cache_enabled, cache_path),
            log: log.unwrap_or_else(|| NOOP_LOG.clone()),
            clock: SYSTEM_CLOCK.clone(),
            instance: String::new(),
            node: String::new(),
            task_url: String::new(),
            k: String::new(),
            publish_version: None,
            items: Vec::new(),
            flat: Vec::new(),
            open_id: String::new(),
            open_id_source: String::new(),
            active: false,
            abandoned: false,
            reason,
            cursor: 0,
            last_request: 0.0,
            disabled_reason: String::new(),
            stats: ProviderStats::default(),
        }
    }

    // ----- 只读属性 -------------------------------------------------------

    pub fn enabled(&self) -> bool {
        self.cfg.enabled
    }

    pub fn active(&self) -> bool {
        self.active
    }

    pub fn abandoned(&self) -> bool {
        self.abandoned
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    pub fn remaining(&self) -> usize {
        if self.flat.is_empty() {
            0
        } else {
            self.flat.len().saturating_sub(self.cursor)
        }
    }

    pub fn remaining_items(&self) -> usize {
        if self.items.is_empty() {
            0
        } else {
            self.items.len().saturating_sub(self.cursor)
        }
    }

    pub fn task_key(&self) -> String {
        if self.instance.is_empty() || self.node.is_empty() {
            String::new()
        } else {
            task_key(&self.instance, &self.node)
        }
    }

    pub fn snapshot(&self) -> ProviderSnapshot {
        ProviderSnapshot {
            enabled: self.cfg.enabled,
            active: self.active,
            abandoned: self.abandoned,
            reason: self.reason.clone(),
            instance: self.instance.clone(),
            node: self.node.clone(),
            k: self.k.clone(),
            items: self.items.len(),
            flat: self.flat.len(),
            cursor: self.cursor,
            open_id: mask_open_id(&self.open_id),
            open_id_source: self.open_id_source.clone(),
            stats: self.stats.clone(),
        }
    }

    // ----- 内部状态机 -----------------------------------------------------

    /// openId 来源优先级：配置 > 页面 jwt cookie > 占位值。
    fn resolve_open_id(&mut self, ctx: &PageContext) {
        let configured = self.cfg.configured_open_id.trim();
        if super::is_valid_open_id(configured) {
            self.open_id = configured.to_owned();
            self.open_id_source = "config".to_owned();
            return;
        }
        if let Some(token) = ctx.jwt_cookie.as_deref().filter(|t| !t.is_empty()) {
            if let Some(id) = super::jwt::open_id_from_token(token) {
                self.open_id = id;
                self.open_id_source = "cookie".to_owned();
                return;
            }
        }
        self.open_id = PLACEHOLDER_OPEN_ID.to_owned();
        self.open_id_source = "placeholder".to_owned();
    }

    /// 两次请求间隔至少 MIN_REQUEST_INTERVAL。
    async fn throttle(&mut self) {
        let elapsed = (self.clock)() - self.last_request;
        if elapsed > 0.0 && elapsed < MIN_REQUEST_INTERVAL {
            self.hooks.sleep(MIN_REQUEST_INTERVAL - elapsed).await;
        }
        self.last_request = (self.clock)();
    }

    fn disable_for_dependency(&mut self, reason: &str) {
        self.disabled_reason = reason.to_owned();
        self.cfg.enabled = false;
        self.reason = self.disabled_reason.clone();
        (self.log)(&format!("    官方答案接口已停用：{reason}"));
    }

    // ----- 对外流程 -------------------------------------------------------

    /// 准备当前任务：解析地址 → 查缓存 → 拉取。返回是否可用。
    pub async fn prepare(
        &mut self,
        url: Option<&str>,
        ctx: Option<&PageContext>,
        candidates: &[String],
    ) -> bool {
        self.reset();
        if !self.cfg.enabled {
            self.reason = if self.disabled_reason.is_empty() {
                "已在配置里关闭官方答案接口".to_owned()
            } else {
                self.disabled_reason.clone()
            };
            return false;
        }
        let ctx = ctx.cloned().unwrap_or_default();
        let mut urls: Vec<String> = Vec::new();
        if let Some(u) = url.map(str::trim).filter(|u| !u.is_empty()) {
            urls.push(u.to_owned());
        }
        if let Some(u) = ctx
            .current_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
        {
            urls.push(u.to_owned());
        }
        for c in candidates
            .iter()
            .map(|c| c.trim())
            .filter(|c| !c.is_empty())
        {
            urls.push(c.to_owned());
        }
        let mut parse_error: Option<String> = None;
        let mut target = None;
        for u in &urls {
            match parse_player_url(u) {
                Ok(t) => {
                    target = Some(t);
                    break;
                }
                Err(e) => {
                    if parse_error.is_none() {
                        parse_error = Some(e);
                    }
                }
            }
        }
        let Some(target) = target else {
            let detail = parse_error.unwrap_or_else(|| "地址为空".to_owned());
            self.reason = format!("未能从当前地址解析任务：{detail}");
            return false;
        };
        self.instance = target.instance;
        self.node = target.node;
        self.task_url = self.task_key();
        self.resolve_open_id(&ctx);

        if let Some(cached) = self.cache.get(&self.instance, &self.node, None, None) {
            self.items = cached.items.into_iter().filter(Value::is_object).collect();
            self.flat = flatten_items(&self.items);
            self.k = cached.k;
            self.publish_version = cached.publish_version;
            self.active = !self.items.is_empty();
            self.reason = if self.active {
                "命中本地缓存".to_owned()
            } else {
                "缓存内容为空".to_owned()
            };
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

        self.throttle().await;
        self.stats.requests += 1;
        let opts = FetchOptions {
            open_id: self.open_id.clone(),
            secret: self.cfg.secret.clone(),
            host: self.cfg.host.clone(),
            timeout: self.cfg.timeout,
            retries: 2,
        };
        let outcome = fetch_answers(
            self.session.as_ref(),
            self.hooks.as_ref(),
            &self.instance,
            &self.node,
            &opts,
        )
        .await;
        match outcome {
            FetchOutcome::Success {
                k,
                publish_version,
                items,
                flat,
            } => {
                self.items = items;
                self.flat = flat;
                self.k = k;
                self.publish_version = publish_version;
                self.active = !self.items.is_empty();
                self.reason = if self.active {
                    "已取到答案".to_owned()
                } else {
                    "接口返回空答案".to_owned()
                };
                if self.active {
                    self.cache.put(
                        &self.instance,
                        &self.node,
                        &self.k,
                        &self.items,
                        self.publish_version.clone(),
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
            FetchOutcome::Failure {
                message,
                missing_dependency,
                ..
            } => {
                self.reason = if message.is_empty() {
                    "答案接口未返回答案".to_owned()
                } else {
                    message
                };
                self.active = false;
                if missing_dependency {
                    let reason = self.reason.clone();
                    self.disable_for_dependency(&reason);
                }
                false
            }
        }
    }

    /// 第 index 个大题的小题答案组；不可用返回 None。
    pub fn answers_at(&self, index: usize) -> Option<Vec<Vec<String>>> {
        if !self.active || index >= self.items.len() {
            return None;
        }
        child_answers(&self.items[index])
    }

    /// 从游标开始在 lookahead+1 个大题里找小题数量匹配的一组，不推进游标。
    pub fn peek_aligned(
        &self,
        child_count: usize,
        lookahead: usize,
    ) -> Option<(usize, Vec<Vec<String>>)> {
        if !self.active || self.abandoned || child_count == 0 {
            return None;
        }
        let limit = self.items.len().min(self.cursor + lookahead + 1);
        for index in self.cursor..limit {
            let Some(values) = child_answers(&self.items[index]) else {
                continue;
            };
            if values.len() == child_count {
                return Some((index, values));
            }
        }
        None
    }

    /// 先按 group_index 直接取；主观题直接放弃（不偷用下一组），否则按对齐查找。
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
                if !values.is_empty() && values.len() == child_count {
                    if all_groups_filled(&values) {
                        return Some((index, values));
                    }
                    return None;
                }
            }
        }
        self.peek_aligned(child_count, lookahead)
    }
}

impl OfficialAnswerProvider {
    /// 消费第 index 个大题，游标至少前进到 index+1。
    pub fn consume(&mut self, index: usize) {
        self.cursor = self.cursor.max(index + 1);
        self.stats.used += 1;
    }

    pub fn mark_fallback(&mut self) {
        self.stats.fallback += 1;
    }

    /// 本任务停用；reason 非空时覆盖原因并打日志。
    pub fn abandon(&mut self, reason: &str) {
        self.abandoned = true;
        if !reason.is_empty() {
            self.reason = reason.to_owned();
            (self.log)(&format!(
                "    官方答案接口本任务停用：{reason}；剩余题目交回 AI"
            ));
        }
    }

    /// 清空任务状态；不重置 stats / last_request / disabled_reason / reason。
    pub fn reset(&mut self) {
        self.instance.clear();
        self.node.clear();
        self.task_url.clear();
        self.k.clear();
        self.publish_version = None;
        self.items.clear();
        self.flat.clear();
        self.open_id.clear();
        self.open_id_source.clear();
        self.active = false;
        self.abandoned = false;
        self.cursor = 0;
    }

    pub fn describe(&self) -> String {
        if !self.cfg.enabled {
            return if self.disabled_reason.is_empty() {
                "官方答案接口已关闭".to_owned()
            } else {
                format!("官方答案接口已停用（{}）", self.disabled_reason)
            };
        }
        if !self.active {
            return format!("官方答案接口未命中（{}）", self.reason);
        }
        format!(
            "官方答案接口就绪：{}/{}，{} 个大题，游标 {}，k={}",
            self.instance,
            self.node,
            self.items.len(),
            self.cursor,
            self.k
        )
    }

    /// 替换时钟（测试用）。
    pub fn set_clock(&mut self, clock: ClockFn) {
        self.clock = clock;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::answer_api::fetch::FetchHooks;
    use crate::http::HttpSession;
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::Mutex;
    use std::time::Duration;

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
            headers: &[(&str, String)],
            _timeout: Duration,
        ) -> Result<(u16, Vec<u8>), String> {
            self.calls.lock().unwrap().push(format!(
                "{url} {}",
                headers
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("|")
            ));
            self.responses.lock().unwrap().remove(0)
        }
    }

    static TEST_LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static TEST_SLEEP: Mutex<Vec<f64>> = Mutex::new(Vec::new());

    fn make_hooks() -> Arc<RecordingHooks> {
        Arc::new(RecordingHooks)
    }

    struct RecordingHooks;

    #[async_trait]
    impl FetchHooks for RecordingHooks {
        async fn sleep(&self, seconds: f64) {
            TEST_SLEEP.lock().unwrap().push(seconds);
        }
        fn log(&self, message: &str) {
            TEST_LOG.lock().unwrap().push(message.to_owned());
        }
    }

    fn log_fn() -> LogFn {
        Arc::new(|m: &str| TEST_LOG.lock().unwrap().push(m.to_owned()))
    }

    fn cfg() -> ProviderConfig {
        ProviderConfig {
            enabled: true,
            secret: "s3cret-s3cret".to_owned(),
            ..Default::default()
        }
    }

    fn encrypted(k: &str, items: &[Value]) -> String {
        unipus_core::crypto::encrypt_answers_for_test(
            serde_json::to_string(items).unwrap().as_bytes(),
            k,
        )
        .unwrap()
    }

    fn url() -> &'static str {
        "https://ucontent.unipus.cn/#/course-v2:a/abcdefabcdefabcdef"
    }

    #[tokio::test]
    async fn prepare_resolves_open_id_and_consumes() {
        let k = "20250101";
        let data = encrypted(
            k,
            &[json!({"answer": {"children": [{"answers": ["A"]}, {"answers": ["B"]}]}})],
        );
        let session = Arc::new(FakeSession::new(vec![Ok((
            200,
            serde_json::to_vec(&json!({"code": 0, "k": k, "data": data})).unwrap(),
        ))]));
        let mut p = OfficialAnswerProvider::with_parts(
            cfg(),
            false,
            None,
            Some(session.clone()),
            Some(make_hooks()),
            Some(log_fn()),
        );
        p.prepare(Some(url()), None, &[]).await;
        assert!(p.active());
        assert_eq!(p.item_count(), 1);
        assert_eq!(p.snapshot().open_id_source, "placeholder");
        assert_eq!(p.answers_for(Some(0), 2, 2).map(|(i, _)| i), Some(0));
        assert!(p.answers_for(Some(0), 3, 2).is_none());
        assert!(p.answers_for(Some(0), 1, 2).is_none());
        let (index, values) = p.peek_aligned(2, 2).unwrap();
        let flat = p.flat.clone();
        assert!(flat.iter().any(|v| v.is_some()));
        assert_eq!(p.remaining(), 2);
        assert_eq!(p.snapshot().stats.requests, 1);
        p.consume(index);
        assert_eq!(p.snapshot().cursor, 1);
        p.mark_fallback();
        p.abandon("test");
        assert!(p.abandoned());
        assert!(p.describe().starts_with("官方答案接口就绪："));
        assert_eq!(p.remaining(), 1);
        let _ = values;
    }
}
