//! 讨论板处理器（UnipusAI_Helper.py:10353-10640）。
//!
//! 与 Python 的差异：
//! - AI 生成通过 [DiscussionComposer] 注入（Python 直接调用 ai_client.ask）；
//! - 等待时长做成字段，默认值与 Python 相同，便于测试缩短；
//! - Python 的 bool 返回映射为 [HandleOutcome]：True → Done；被停止 → Skipped；
//!   其余 False → Failed；「可能被限流或需要人机验证」→ NeedsManual。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;
use unipus_browser::{DriverResult, ElementId, ScriptArg, ScriptValue};
use unipus_core::model::QuestionType;

use crate::handler_log;
use crate::handlers::{chars_head, ContentHandler, HandleOutcome, HandlerContext};

/// 讨论板回复生成器（对应 Python 的 ai_client.ask）。
pub trait DiscussionComposer: Send + Sync {
    /// 按提示生成回复正文；Err 等价于 Python 抛异常（打印「讨论板生成失败」）。
    fn compose(&self, prompt: &str) -> Result<String, String>;
}

/// 单个讨论板页面的发帖记录（Python _publish_attempts 的值）。
#[derive(Debug, Clone)]
struct PublishAttempt {
    count_before: Option<i64>,
    confirmed: bool,
}

/// 讨论板处理器：填写回复、点击发布、确认评论数增加。
pub struct DiscussionBoardHandler {
    /// AI 回复生成器；None 时无法发帖（与 Python 未配置 AI 一致）。
    pub composer: Option<Arc<dyn DiscussionComposer>>,
    /// 等待输入框出现的秒数（Python 10.0）。
    pub find_textarea_timeout: f64,
    /// 等待发布按钮启用的秒数（Python 2.0）。
    pub submit_enable_wait: f64,
    /// 点击发布后等待评论确认的秒数（Python 10.0）。
    pub confirm_timeout: f64,
    attempts: Mutex<HashMap<String, PublishAttempt>>,
}

impl Default for DiscussionBoardHandler {
    fn default() -> Self {
        Self {
            composer: None,
            find_textarea_timeout: 10.0,
            submit_enable_wait: 2.0,
            confirm_timeout: 10.0,
            attempts: Mutex::new(HashMap::new()),
        }
    }
}

const TEXTAREA_SELECTORS: &[&str] = &[
    ".ds-discussion-bottom textarea",
    r#"textarea[placeholder*="评论"]"#,
    ".ds-discussion-reply textarea",
];

const SUBMIT_SELECTORS: &[&str] = &[
    "button.submit-btn",
    ".btns-submit button",
    ".ds-discussion-bottom-btns button",
    ".ds-discussion-bottom button",
    "button.ant-btn-default",
    "button, a.btn",
];

const SUBMIT_LABELS: &[&str] = &["发布", "发表", "提交", "回复", "发送", "submit", "post"];

const WRITE_JS: &str = r#"const el = arguments[0], value = arguments[1];
el.focus();
const desc = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value');
if (desc && desc.set) { desc.set.call(el, value); } else { el.value = value; }
el.dispatchEvent(new Event('input', {bubbles: true}));
return el.value;"#;

const JS_CLICK_JS: &str = r#"const btn = arguments[0];
btn.scrollIntoView({block: 'center'});
btn.dispatchEvent(new MouseEvent('mousedown', {bubbles: true}));
btn.dispatchEvent(new MouseEvent('mouseup', {bubbles: true}));
btn.click();"#;

const BOARD_SCOPE_JS: &str = r#"const area = arguments[0];
return area.closest('.discussion-course-page-sdk, .discussion-view') ||
    area.closest('.layout-container, .layoutBody-container') || document.body;"#;

const BOARD_KEY_JS: &str = r#"const root = arguments[0];
const title = root && root.querySelector('.discussion-title, .ds-discussion-title');
const id = root && root.querySelector('[id^="uai-bbs-"]');
return (id && id.id || '') + '\u0000' +
    (title && (title.innerText || title.textContent) || '').trim().slice(0, 120);"#;

const COMMENT_COUNT_JS: &str = r#"const root = arguments[0] || document;
const counter = root.querySelector('.discussion-cloud-recordList-title');
return (counter && (counter.innerText || counter.textContent)) ||
    (root.innerText || root.textContent) || '';"#;

const VALUE_JS: &str = r#"return (arguments[0].value || '').trim();"#;

const DETACH_FALLBACK_JS: &str = r#"const selectors = [
    '.discussion-view .ds-discussion-bottom textarea',
    '.discussion-course-page-sdk .ds-discussion-bottom textarea',
    '.ds-discussion-bottom textarea',
    'textarea[placeholder*="评论"]',
    '.ds-discussion-reply textarea'
];
const areas = selectors.flatMap(selector => [...document.querySelectorAll(selector)]);
const area = areas.find(node => node && node.getClientRects().length);
return !!area && !(area.value || '').trim();"#;

const BUTTON_ENABLED_JS: &str = r#"const button = arguments[0];
return !!button && !button.disabled && !button.hasAttribute('disabled') &&
    button.getAttribute('aria-disabled') !== 'true' &&
    !/disabled/i.test(String(button.className || ''));"#;

const IS_CONNECTED_JS: &str = r#"return !!arguments[0] && arguments[0].isConnected;"#;

const TOPIC_TEXT_JS: &str = r#"const clean = t => (t || '').replace(/\s+/g, ' ').trim();
const out = [];
const dir = document.querySelector('.layout-direction-container');
if (dir) out.push(clean(dir.innerText));

for (const el of document.querySelectorAll('.component-htmlview, p, .question-common-abs-scoop')) {
    if (el.closest('.ds-discussion-bottom, [class*="recordList"], [class*="comment"], .layout-sidebar')) continue;
    const text = clean(el.innerText);
    if (text.length < 15 || text.length > 400) continue;
    if (text.includes('全部评论') || text.includes('我来评论')) continue;
    if (out.includes(text)) continue;
    out.push(text);
    if (out.length >= 3) break;
}
return out;"#;

static COMMENT_COUNT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"全部评论\s*[（(]\s*(\d+)\s*条?\s*[）)]").expect("讨论板评论数正则应有效")
});
static COMPOSE_TRIM_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"^[\s"“”]+|[\s"“”]+$"#).expect("讨论板正文清理正则应有效"));

/// 去掉全部空白并转小写（Python 的 re.sub(r'\s+', '', text).lower()）。
fn compact_lower(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

impl DiscussionBoardHandler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_composer(composer: Arc<dyn DiscussionComposer>) -> Self {
        Self {
            composer: Some(composer),
            ..Self::default()
        }
    }

    fn lock_attempts(&self) -> std::sync::MutexGuard<'_, HashMap<String, PublishAttempt>> {
        self.attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn find_textarea(&self, ctx: &HandlerContext<'_>) -> Option<ElementId> {
        let deadline =
            Instant::now() + Duration::from_secs_f64(self.find_textarea_timeout.max(0.0));
        loop {
            for selector in TEXTAREA_SELECTORS {
                for area in ctx.driver.find_elements(selector).unwrap_or_default() {
                    if ctx.driver.is_displayed(area).unwrap_or(false)
                        && self.is_connected(ctx, area)
                    {
                        return Some(area);
                    }
                }
            }
            if Instant::now() >= deadline || ctx.stop.wait(Duration::from_millis(200)) {
                return None;
            }
        }
    }

    fn board_scope(&self, ctx: &HandlerContext<'_>, textarea: ElementId) -> Option<ElementId> {
        match ctx
            .driver
            .execute_script(BOARD_SCOPE_JS, &[textarea.into()])
        {
            Ok(ScriptValue::Element(scope)) => Some(scope),
            _ => None,
        }
    }

    fn board_key(&self, ctx: &HandlerContext<'_>, scope: Option<ElementId>, route: &str) -> String {
        let key = match scope {
            Some(scope) => match ctx.driver.execute_script(BOARD_KEY_JS, &[scope.into()]) {
                Ok(ScriptValue::Json(Value::String(key))) => key,
                _ => String::new(),
            },
            None => String::new(),
        };
        // Python：route + '\u0000' + str(key)
        format!("{}{}{}", route, char::from(0), key)
    }

    fn comment_count(&self, ctx: &HandlerContext<'_>, scope: Option<ElementId>) -> Option<i64> {
        let argument = match scope {
            Some(scope) => ScriptArg::from(scope),
            None => ScriptArg::from(Value::Null),
        };
        let text = match ctx.driver.execute_script(COMMENT_COUNT_JS, &[argument]) {
            Ok(value) => value.as_str().unwrap_or_default().to_string(),
            Err(_) => String::new(),
        };
        COMMENT_COUNT_RE
            .captures(&text)
            .and_then(|caps| caps[1].parse::<i64>().ok())
    }

    fn posted_successfully(
        &self,
        ctx: &HandlerContext<'_>,
        scope: Option<ElementId>,
        before: Option<i64>,
        textarea: ElementId,
    ) -> bool {
        let after = self.comment_count(ctx, scope);
        if let (Some(before), Some(after)) = (before, after) {
            if after > before {
                return true;
            }
        }
        match ctx.driver.execute_script(VALUE_JS, &[textarea.into()]) {
            Ok(value) => value.as_str().unwrap_or_default().trim().is_empty(),
            Err(_) => match ctx.driver.execute_script(DETACH_FALLBACK_JS, &[]) {
                Ok(detached) => detached.truthy(),
                Err(_) => false,
            },
        }
    }

    fn find_submit(&self, ctx: &HandlerContext<'_>, scope: Option<ElementId>) -> Option<ElementId> {
        for selector in SUBMIT_SELECTORS {
            let buttons = match scope {
                Some(scope) => ctx
                    .driver
                    .find_elements_in(scope, selector)
                    .unwrap_or_default(),
                None => ctx.driver.find_elements(selector).unwrap_or_default(),
            };
            for button in buttons {
                if !ctx.driver.is_displayed(button).unwrap_or(false) {
                    continue;
                }
                let text = compact_lower(&ctx.driver.text(button).unwrap_or_default());
                if SUBMIT_LABELS.iter().any(|label| text.contains(label)) {
                    return Some(button);
                }
            }
        }
        None
    }

    fn button_enabled(&self, ctx: &HandlerContext<'_>, button: ElementId) -> bool {
        match ctx
            .driver
            .execute_script(BUTTON_ENABLED_JS, &[button.into()])
        {
            Ok(value) => value.truthy(),
            Err(_) => {
                let disabled = ctx
                    .driver
                    .attribute(button, "disabled")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let classes = ctx
                    .driver
                    .attribute(button, "class")
                    .ok()
                    .flatten()
                    .unwrap_or_default()
                    .to_lowercase();
                disabled.is_empty() && !classes.contains("disabled")
            }
        }
    }

    fn is_connected(&self, ctx: &HandlerContext<'_>, element: ElementId) -> bool {
        ctx.driver
            .execute_script(IS_CONNECTED_JS, &[element.into()])
            .map(|value| value.truthy())
            .unwrap_or(false)
    }

    fn topic_text(&self, ctx: &HandlerContext<'_>) -> String {
        let parts: Vec<String> = match ctx.driver.execute_script(TOPIC_TEXT_JS, &[]) {
            Ok(ScriptValue::Json(Value::Array(items))) => items
                .into_iter()
                .filter_map(|item| item.as_str().filter(|s| !s.is_empty()).map(str::to_string))
                .collect(),
            Ok(ScriptValue::List(items)) => items
                .into_iter()
                .filter_map(|item| item.as_str().filter(|s| !s.is_empty()).map(str::to_string))
                .collect(),
            _ => Vec::new(),
        };
        let text: String = parts.join("\n").chars().take(1200).collect();
        if text.chars().count() > 10 {
            text
        } else {
            String::new()
        }
    }

    fn compose(&self, ctx: &HandlerContext<'_>, topic: &str) -> String {
        let Some(composer) = &self.composer else {
            return String::new();
        };
        if topic.is_empty() {
            return String::new();
        }
        let prompt = format!(
            "【讨论题】{}\n\n请用英文写一段 60-90 词、观点明确的讨论回复（3 个要点，可举例），直接输出正文，不要标题、不要编号、不要解释。",
            topic
        );
        match composer.compose(&prompt) {
            Ok(answer) if !answer.is_empty() => COMPOSE_TRIM_RE
                .replace_all(&answer, "")
                .trim()
                .chars()
                .take(1200)
                .collect(),
            Ok(_) => String::new(),
            Err(error) => {
                handler_log!(ctx, "     讨论板生成失败: {}", chars_head(&error, 50));
                String::new()
            }
        }
    }

    /// Python DiscussionBoardHandler.handle 的主体。
    fn publish(&self, ctx: &HandlerContext<'_>) -> HandleOutcome {
        let Some(textarea) = self.find_textarea(ctx) else {
            handler_log!(ctx, "     讨论板未找到输入框");
            if ctx.stop.is_cancelled() {
                return HandleOutcome::Skipped;
            }
            return HandleOutcome::Failed("讨论板未找到输入框".into());
        };
        let scope = self.board_scope(ctx, textarea);
        let route = ctx.current_route();
        let board_key = self.board_key(ctx, scope, &route);

        if let Some(previous) = self.lock_attempts().get(&board_key).cloned() {
            let mut confirmed = previous.confirmed;
            if !confirmed && self.posted_successfully(ctx, scope, previous.count_before, textarea) {
                confirmed = true;
                if let Some(entry) = self.lock_attempts().get_mut(&board_key) {
                    entry.confirmed = true;
                }
            }
            if confirmed {
                handler_log!(ctx, "     讨论板本页已确认发布，跳过重复发帖");
                return HandleOutcome::Done;
            }
            handler_log!(ctx, "     讨论板上次发布尚未确认，保留未完成并避免重复发帖");
            return HandleOutcome::Failed("讨论板上次发布尚未确认，保留未完成".into());
        }

        let topic = self.topic_text(ctx);
        handler_log!(ctx, "     讨论板发帖：{}", chars_head(&topic, 60));
        let body = self.compose(ctx, &topic);
        if body.is_empty() {
            handler_log!(ctx, "     讨论板内容生成失败");
            return HandleOutcome::Failed("讨论板内容生成失败".into());
        }

        let before_count = self.comment_count(ctx, scope);
        let _ = ctx.driver.click(textarea);
        let _ = ctx.driver.clear(textarea);
        let filled = match ctx
            .driver
            .execute_script(WRITE_JS, &[textarea.into(), body.as_str().into()])
        {
            Ok(_) => true,
            Err(error) => {
                handler_log!(
                    ctx,
                    "     讨论板写入失败: {}",
                    chars_head(&error.to_string(), 50)
                );
                false
            }
        };
        if !filled {
            let _ = ctx.driver.send_keys(textarea, &body);
        }
        let _ = ctx.driver.send_keys(textarea, " ");
        let _ = ctx.driver.send_keys(textarea, &char::from(8).to_string());
        if ctx.stop.wait(Duration::from_secs_f64(0.6)) {
            return HandleOutcome::Skipped;
        }

        let Some(mut submit) = self.find_submit(ctx, scope) else {
            handler_log!(ctx, "     讨论板未找到发布按钮");
            return HandleOutcome::Failed("讨论板未找到发布按钮".into());
        };
        let enable_deadline =
            Instant::now() + Duration::from_secs_f64(self.submit_enable_wait.max(0.0));
        while !self.button_enabled(ctx, submit) && Instant::now() < enable_deadline {
            if ctx.stop.wait(Duration::from_millis(100)) {
                return HandleOutcome::Skipped;
            }
            match self.find_submit(ctx, scope) {
                Some(button) => submit = button,
                None => {
                    handler_log!(ctx, "     讨论板未找到发布按钮");
                    return HandleOutcome::Failed("讨论板未找到发布按钮".into());
                }
            }
        }
        if !self.button_enabled(ctx, submit) {
            handler_log!(ctx, "     讨论板发布按钮仍未启用，保留未完成");
            return HandleOutcome::Failed("讨论板发布按钮仍未启用".into());
        }
        if route != ctx.current_route() || !self.is_connected(ctx, textarea) {
            handler_log!(ctx, "     讨论板页面已变化，取消发帖");
            return HandleOutcome::Failed("讨论板页面已变化，取消发帖".into());
        }

        self.lock_attempts().insert(
            board_key.clone(),
            PublishAttempt {
                count_before: before_count,
                confirmed: false,
            },
        );
        let mut clicked = ctx.helper.safe_click(submit, 3);
        if !clicked {
            clicked = ctx
                .driver
                .execute_script(JS_CLICK_JS, &[submit.into()])
                .is_ok();
        }
        if !clicked {
            self.lock_attempts().remove(&board_key);
            return HandleOutcome::Failed("讨论板发布按钮点击失败".into());
        }

        let confirm_deadline =
            Instant::now() + Duration::from_secs_f64(self.confirm_timeout.max(0.0));
        let mut confirmed = false;
        while Instant::now() < confirm_deadline && !ctx.stop.is_cancelled() {
            if route != ctx.current_route() || !self.is_connected(ctx, textarea) {
                break;
            }
            if self.posted_successfully(ctx, scope, before_count, textarea) {
                confirmed = true;
                break;
            }
            if ctx.stop.wait(Duration::from_millis(200)) {
                break;
            }
        }
        if confirmed {
            if let Some(entry) = self.lock_attempts().get_mut(&board_key) {
                entry.confirmed = true;
            }
            handler_log!(ctx, "     讨论板已发布");
            return HandleOutcome::Done;
        }
        handler_log!(
            ctx,
            "     讨论板发布后未检测到评论，可能被限流或需要人机验证"
        );
        HandleOutcome::NeedsManual("讨论板发布后未检测到评论，可能被限流或需要人机验证".into())
    }
}

impl ContentHandler for DiscussionBoardHandler {
    fn name(&self) -> &'static str {
        "discussion_board"
    }

    fn can_handle(&self, ctx: &HandlerContext<'_>) -> bool {
        ctx.question_type() == Some(QuestionType::DiscussionBoard)
    }

    fn handle(&self, ctx: &HandlerContext<'_>) -> DriverResult<HandleOutcome> {
        Ok(self.publish(ctx))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use unipus_browser::{DriverError, ElementId, FakeDriver, FakeElement, ScriptArg, ScriptValue};
    use unipus_core::model::{ElementId as CoreElementId, Question, QuestionType};

    use super::*;
    use crate::handlers::HandlerContext;
    use crate::stop::StopToken;
    use crate::webdriver::Helper;

    struct FixedComposer(String);

    impl DiscussionComposer for FixedComposer {
        fn compose(&self, _prompt: &str) -> Result<String, String> {
            Ok(self.0.clone())
        }
    }

    struct FailingComposer;

    impl DiscussionComposer for FailingComposer {
        fn compose(&self, _prompt: &str) -> Result<String, String> {
            Err("network down".to_string())
        }
    }

    /// 讨论板页面的假驱动：登记输入框、发布按钮，并按脚本内容分派。
    struct Board {
        driver: FakeDriver,
        textarea: ElementId,
        submit: ElementId,
    }

    fn no_sleep(_: Duration) {}

    impl Board {
        fn new(comments_after: i64, value_after: &'static str) -> Self {
            let mut driver = FakeDriver::new();
            let scope = driver.add_element(".discussion-view", FakeElement::new("div", ""));
            let textarea = driver.add_child(
                scope,
                ".ds-discussion-bottom textarea",
                FakeElement::new("textarea", ""),
            );
            let submit = driver.add_child(
                scope,
                "button.submit-btn",
                FakeElement::new("button", "发 布"),
            );
            let counter = Arc::new(AtomicUsize::new(0));
            driver.on_script(move |script, args| {
                if script.contains("area.closest") {
                    return Ok(ScriptValue::Element(scope));
                }
                if script.contains("root.querySelector('.discussion-title") {
                    return Ok(ScriptValue::from(Value::String("board-1".into())));
                }
                if script.contains("discussion-cloud-recordList-title") {
                    let call = counter.fetch_add(1, Ordering::SeqCst);
                    let count = if call == 0 { 3 } else { comments_after };
                    return Ok(ScriptValue::from(Value::String(format!(
                        "全部评论（{}条）",
                        count
                    ))));
                }
                if script.contains("arguments[0].value || ''") {
                    return Ok(ScriptValue::from(Value::String(value_after.to_string())));
                }
                if script.contains("value = arguments[1]") {
                    let body = match &args[1] {
                        ScriptArg::Json(Value::String(text)) => text.clone(),
                        _ => String::new(),
                    };
                    return Ok(ScriptValue::from(Value::String(body)));
                }
                if script.contains("button.hasAttribute('disabled')") {
                    return Ok(ScriptValue::from(Value::Bool(true)));
                }
                if script.contains("isConnected") {
                    return Ok(ScriptValue::from(Value::Bool(true)));
                }
                if script.contains("const clean = t =>") {
                    return Ok(ScriptValue::from(Value::Array(vec![Value::String(
                        "What is your opinion about online learning? Give reasons.".into(),
                    )])));
                }
                if script.contains("const btn = arguments[0]") {
                    return Ok(ScriptValue::Null);
                }
                Err(DriverError::script("unexpected script"))
            });
            Self {
                driver,
                textarea,
                submit,
            }
        }
    }

    fn make_ctx<'a>(
        board: &'a Board,
        question: &'a Question,
        stop: &'a StopToken,
        log: &'a dyn Fn(&str),
        helper: &'a Helper<'a>,
    ) -> HandlerContext<'a> {
        HandlerContext::new(
            &board.driver,
            helper,
            stop,
            "https://ucloud.unipus.cn/discussion",
            log,
            Some(question),
        )
    }

    #[test]
    fn can_handle_only_discussion_questions() {
        let driver = FakeDriver::new();
        let helper = Helper::new(&driver);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let discussion = Question::new(1, "讨论", QuestionType::DiscussionBoard, None);
        let video = Question::new(2, "视频", QuestionType::Video, None);
        let handler = DiscussionBoardHandler::new();
        assert!(handler.can_handle(&HandlerContext::new(
            &driver,
            &helper,
            &stop,
            "",
            &log,
            Some(&discussion)
        )));
        assert!(!handler.can_handle(&HandlerContext::new(
            &driver,
            &helper,
            &stop,
            "",
            &log,
            Some(&video)
        )));
        assert!(!handler.can_handle(&HandlerContext::new(
            &driver, &helper, &stop, "", &log, None
        )));
    }

    #[test]
    fn missing_textarea_fails_with_python_message() {
        let driver = FakeDriver::new();
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let question = Question::new(1, "讨论", QuestionType::DiscussionBoard, None);
        let mut handler = DiscussionBoardHandler::new();
        handler.find_textarea_timeout = 0.1;
        let outcome = handler
            .handle(&HandlerContext::new(
                &driver,
                &helper,
                &stop,
                "about:blank",
                &log,
                Some(&question),
            ))
            .unwrap();
        assert_eq!(outcome, HandleOutcome::Failed("讨论板未找到输入框".into()));
        assert!(messages
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.contains("讨论板未找到输入框")));
    }

    #[test]
    fn stop_during_textarea_wait_is_skipped() {
        let driver = FakeDriver::new();
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let stop = StopToken::new();
        stop.cancel();
        let log = |_: &str| {};
        let question = Question::new(1, "讨论", QuestionType::DiscussionBoard, None);
        let mut handler = DiscussionBoardHandler::new();
        handler.find_textarea_timeout = 0.1;
        let outcome = handler
            .handle(&HandlerContext::new(
                &driver,
                &helper,
                &stop,
                "about:blank",
                &log,
                Some(&question),
            ))
            .unwrap();
        assert_eq!(outcome, HandleOutcome::Skipped);
    }

    #[test]
    fn publishes_when_comment_count_increases_and_skips_repeats() {
        let board = Board::new(4, "my reply");
        let helper = Helper::with_sleep(&board.driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let question = Question::new(
            1,
            "讨论",
            QuestionType::DiscussionBoard,
            Some(CoreElementId(1)),
        );
        let mut handler = DiscussionBoardHandler::with_composer(Arc::new(FixedComposer(
            " “Online learning works well.” ".to_string(),
        )));
        handler.confirm_timeout = 1.0;
        let ctx = make_ctx(&board, &question, &stop, &log, &helper);

        assert_eq!(handler.handle(&ctx).unwrap(), HandleOutcome::Done);
        let typed = board.driver.typed_text(board.textarea).unwrap();
        assert!(
            typed.contains(char::from(8)),
            "空格与退格应写入输入框: {typed:?}"
        );
        let logs = messages.lock().unwrap().clone();
        assert!(logs
            .iter()
            .any(|m| m.contains("讨论板发帖：What is your opinion")));
        assert!(logs.iter().any(|m| m == "     讨论板已发布"));
        assert!(
            board
                .driver
                .call_log()
                .iter()
                .any(|call| call == &format!("click #{}", board.submit.0)),
            "应点击发布按钮"
        );
        let ctx = make_ctx(&board, &question, &stop, &log, &helper);
        assert_eq!(handler.handle(&ctx).unwrap(), HandleOutcome::Done);
        assert!(messages
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.contains("本页已确认发布")));
    }

    #[test]
    fn unconfirmed_post_requires_manual_then_refuses_to_repost() {
        let board = Board::new(3, "draft still in box");
        let helper = Helper::with_sleep(&board.driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let question = Question::new(
            1,
            "讨论",
            QuestionType::DiscussionBoard,
            Some(CoreElementId(1)),
        );
        let mut handler = DiscussionBoardHandler::with_composer(Arc::new(FixedComposer(
            "A reasonable reply.".to_string(),
        )));
        handler.confirm_timeout = 0.3;
        let ctx = make_ctx(&board, &question, &stop, &log, &helper);

        let outcome = handler.handle(&ctx).unwrap();
        assert!(matches!(outcome, HandleOutcome::NeedsManual(_)));
        assert!(messages
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.contains("可能被限流或需要人机验证")));

        let ctx = make_ctx(&board, &question, &stop, &log, &helper);
        let outcome = handler.handle(&ctx).unwrap();
        assert_eq!(
            outcome,
            HandleOutcome::Failed("讨论板上次发布尚未确认，保留未完成".into())
        );
    }

    #[test]
    fn missing_or_failing_composer_fails_to_generate() {
        let question = Question::new(
            1,
            "讨论",
            QuestionType::DiscussionBoard,
            Some(CoreElementId(1)),
        );
        let stop = StopToken::new();

        let board = Board::new(4, "");
        let helper = Helper::with_sleep(&board.driver, &no_sleep);
        let log = |_: &str| {};
        let handler = DiscussionBoardHandler::new();
        assert_eq!(
            handler
                .handle(&make_ctx(&board, &question, &stop, &log, &helper))
                .unwrap(),
            HandleOutcome::Failed("讨论板内容生成失败".into())
        );

        let board = Board::new(4, "");
        let helper = Helper::with_sleep(&board.driver, &no_sleep);
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let handler = DiscussionBoardHandler::with_composer(Arc::new(FailingComposer));
        assert_eq!(
            handler
                .handle(&make_ctx(&board, &question, &stop, &log, &helper))
                .unwrap(),
            HandleOutcome::Failed("讨论板内容生成失败".into())
        );
        assert!(messages
            .lock()
            .unwrap()
            .iter()
            .any(|m| m.contains("讨论板生成失败: network down")));
    }
}
