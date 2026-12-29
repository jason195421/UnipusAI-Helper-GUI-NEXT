//! 页面分数与目录页工具（UnipusAI_Helper.py:12754-12761、11671-11755；
//! describe_directory_page_state 来自 unipus_helper/course_catalog.py:13-52）。
//!
//! 与 Python 的差异：
//! - Python 的 _read_task_score 吞掉脚本异常并返回 None；这里把驱动错误交给调用方
//!   （需要 Python 行为时用 unwrap_or(None)）；
//! - Python 的 round(x, 1) 为银行家舍入，这里用四舍五入，仅在 .x5 边界上可能不同；
//! - _wait_for_unit_container 抛 TimeoutException，这里返回 Err(DriverError::Other(文案))；
//! - _format_webdriver_error 的异常类型名用 [python_exception_name] 近似映射。

use std::time::{Duration, Instant};

use serde_json::Value;
use unipus_browser::scripts::PAGE_SCORE_JS;
use unipus_browser::{Driver, DriverError, DriverResult, ElementId, ScriptValue};

use crate::handlers::chars_head;
use crate::stop::StopToken;
use crate::webdriver::Helper;

/// 目录页状态脚本（unipus_helper/course_catalog.py）。
const DIRECTORY_STATE_JS: &str = r#"const clean = t => (t || '').replace(/\s+/g, ' ').trim();
const vis = el => !!el && !!el.getClientRects().length;
return {
    url: location.href || '',
    title: document.title || '',
    ready_state: document.readyState || '',
    body_head: clean(document.body && document.body.innerText).slice(0, 80),
    unit_count: document.querySelectorAll('[class*="unitTabScrollContainer"] > *').length,
    task_count: [...document.querySelectorAll(
        '[class*="taskItemInnerLayout"], [class*="nodeItemInnerLayout"]')].filter(vis).length,
    spinning: [...document.querySelectorAll('.ant-spin-spinning, [aria-busy="true"]')].some(vis)
};"#;

const UNIT_CONTAINER_SELECTOR: &str = r#"[class*="unitTabScrollContainer"]"#;
const UNIT_CHILDREN_SELECTOR: &str = ":scope > *";
const DISMISS_OVERLAYS_JS: &str = r#"const vis = el => !!el && !!el.getClientRects().length;
let hit = false;
for (const sel of ['.system-info-cloud-ok-button', '.know-box .iKnow']) {
    for (const btn of document.querySelectorAll(sel)) {
        if (vis(btn)) {
            btn.click();
            hit = true;
        }
    }
}
return hit;"#;

/// 从 [PAGE_SCORE_JS] 的返回值解析分数：仅接受 0..=100 的数字并保留一位小数。
pub fn parse_page_score(value: &ScriptValue) -> Option<f64> {
    let ScriptValue::Json(Value::Number(number)) = value else {
        return None;
    };
    let score = number.as_f64()?;
    if !(0.0..=100.0).contains(&score) {
        return None;
    }
    Some(round_one_decimal(score))
}

/// Python round(x, 1) 的近似（四舍五入到一位小数）。
fn round_one_decimal(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// Python _read_task_score：读取任务页分数，读不到返回 None。
pub fn extract_page_score(driver: &dyn Driver) -> DriverResult<Option<f64>> {
    let value = driver.execute_script(PAGE_SCORE_JS, &[])?;
    Ok(parse_page_score(&value))
}

/// 目录页快照（describe_directory_page_state 的返回字典）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DirectoryPageState {
    pub url: String,
    pub title: String,
    pub ready_state: String,
    pub body_head: String,
    pub unit_count: usize,
    pub task_count: usize,
    pub spinning: bool,
}

impl DirectoryPageState {
    /// 从状态脚本的返回值解析；非对象返回空快照。
    pub fn from_script(value: &ScriptValue) -> Self {
        let ScriptValue::Json(Value::Object(map)) = value else {
            return Self::default();
        };
        let text = |key: &str| {
            map.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Self {
            url: text("url"),
            title: text("title"),
            ready_state: text("ready_state"),
            body_head: text("body_head"),
            unit_count: map.get("unit_count").and_then(Value::as_u64).unwrap_or(0) as usize,
            task_count: map.get("task_count").and_then(Value::as_u64).unwrap_or(0) as usize,
            spinning: map
                .get("spinning")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    /// Python 的 (body_head or title or url or '未知状态')。
    pub fn summary(&self) -> String {
        for candidate in [&self.body_head, &self.title, &self.url] {
            if candidate.trim().eq_ignore_ascii_case("about:blank") {
                continue;
            }
            if !candidate.trim().is_empty() {
                return candidate.trim().to_string();
            }
        }
        "未知状态".to_string()
    }
}

/// 读取课程目录页的当前状态；脚本失败时退回 url/title。
pub fn describe_directory_page_state(driver: &dyn Driver) -> DirectoryPageState {
    let fallback = DirectoryPageState {
        url: driver.current_url().unwrap_or_default(),
        title: driver.title().unwrap_or_default(),
        ..DirectoryPageState::default()
    };
    match driver.execute_script(DIRECTORY_STATE_JS, &[]) {
        Ok(value) => DirectoryPageState::from_script(&value),
        Err(_) => fallback,
    }
}

/// 把驱动错误名映射为近似的 Selenium 异常名（Python type(exc).__name__）。
pub fn python_exception_name(error: &DriverError) -> &'static str {
    match error {
        DriverError::Timeout(_) => "TimeoutException",
        DriverError::NotFound(_) => "NoSuchElementException",
        DriverError::Stale => "StaleElementReferenceException",
        DriverError::NoAlert => "NoAlertPresentException",
        DriverError::Script(_) => "JavascriptException",
        DriverError::Cdp { .. } => "CdpException",
        DriverError::Disconnected
        | DriverError::Process(_)
        | DriverError::Io(_)
        | DriverError::Json(_)
        | DriverError::Other(_) => "WebDriverException",
    }
}

/// Python _format_webdriver_error：异常类型 + 去掉堆栈的消息 + 页面状态。
pub fn format_webdriver_error(error: &DriverError, driver: Option<&dyn Driver>) -> String {
    let raw = error.to_string();
    let head = raw.split("Stacktrace:").next().unwrap_or("").trim();
    let mut lines = Vec::new();
    for line in head.lines() {
        let mut text = line.trim();
        while let Some(rest) = text.strip_prefix("Message:") {
            text = rest.trim_start();
        }
        text = text.trim();
        if !text.is_empty() {
            lines.push(text);
        }
    }
    let detail = lines.join(" ");
    let base = if detail.is_empty() {
        python_exception_name(error).to_string()
    } else {
        format!("{}: {}", python_exception_name(error), detail)
    };
    let Some(driver) = driver else {
        return base;
    };
    let state = describe_directory_page_state(driver);
    let mut parts = vec![base];
    if !state.body_head.trim().is_empty() {
        parts.push(format!("页面={}", chars_head(state.body_head.trim(), 50)));
    }
    let url = if state.url.trim().is_empty() {
        driver.current_url().unwrap_or_default()
    } else {
        state.url
    };
    if !url.trim().is_empty() {
        parts.push(format!("url={}", chars_head(url.trim(), 100)));
    }
    parts.join(" | ")
}

/// Python _dismiss_known_info_overlays：关闭已知的系统提示浮层。
pub fn dismiss_known_info_overlays(driver: &dyn Driver) -> bool {
    match driver.execute_script(DISMISS_OVERLAYS_JS, &[]) {
        Ok(value) => value.truthy(),
        Err(_) => false,
    }
}

fn wait_or_sleep(stop: Option<&StopToken>, sleep: &dyn Fn(Duration), duration: Duration) -> bool {
    match stop {
        Some(stop) => stop.wait(duration),
        None => {
            sleep(duration);
            false
        }
    }
}

/// 等待单元容器的三种结果。
enum ContainerWait {
    Ready(ElementId),
    Empty,
    Missing,
    Stopped,
}

fn wait_for_unit_children(
    helper: &Helper<'_>,
    stop: Option<&StopToken>,
    per_attempt_timeout: f64,
) -> ContainerWait {
    let deadline = Instant::now() + Duration::from_secs_f64(per_attempt_timeout.max(0.0));
    loop {
        if let Some(container) = helper
            .driver
            .find_element(UNIT_CONTAINER_SELECTOR)
            .unwrap_or(None)
        {
            let mut empty_rounds = 0;
            loop {
                if !helper
                    .driver
                    .find_elements_in(container, UNIT_CHILDREN_SELECTOR)
                    .unwrap_or_default()
                    .is_empty()
                {
                    return ContainerWait::Ready(container);
                }
                empty_rounds += 1;
                if empty_rounds >= 10 {
                    return ContainerWait::Empty;
                }
                if wait_or_sleep(stop, helper.sleep, Duration::from_millis(300)) {
                    return ContainerWait::Stopped;
                }
            }
        }
        if Instant::now() >= deadline {
            return ContainerWait::Missing;
        }
        if wait_or_sleep(stop, helper.sleep, Duration::from_millis(300)) {
            return ContainerWait::Stopped;
        }
    }
}

/// Python _wait_for_unit_container：等待课程目录的 Unit 列表出现，失败时重载目录页重试。
pub fn wait_for_unit_container(
    helper: &Helper<'_>,
    course_home_url: &str,
    stop: Option<&StopToken>,
    max_attempts: usize,
    per_attempt_timeout: f64,
) -> DriverResult<ElementId> {
    let driver = helper.driver;
    let mut last_summary = String::new();
    for attempt in 1..=max_attempts.max(1) {
        if stop.is_some_and(|stop| stop.is_cancelled()) {
            return Err(DriverError::other("单元切换已停止"));
        }
        if attempt > 1 && !course_home_url.is_empty() {
            driver.get(course_home_url)?;
            if wait_or_sleep(stop, helper.sleep, Duration::from_secs_f64(1.0)) {
                return Err(DriverError::other("单元切换已停止"));
            }
        }
        let outcome = wait_for_unit_children(helper, stop, per_attempt_timeout);
        if let ContainerWait::Ready(container) = outcome {
            return Ok(container);
        }
        if let (ContainerWait::Stopped, true) =
            (&outcome, stop.is_some_and(|stop| stop.is_cancelled()))
        {
            return Err(DriverError::other("单元切换已停止"));
        }
        last_summary = chars_head(&describe_directory_page_state(driver).summary(), 60);
        if attempt < max_attempts {
            tracing::info!(
                target: "unipus_strategies::handlers::score",
                "    课程目录未加载完成（第 {}/{} 次，页面状态: {}），重新加载目录页...",
                attempt,
                max_attempts,
                last_summary
            );
        }
    }
    Err(DriverError::other(format!(
        "课程目录加载超时（已尝试 {} 次，页面状态: {}）",
        max_attempts, last_summary
    )))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use unipus_browser::{DriverError, FakeDriver, FakeElement, ScriptValue};

    use super::*;
    use crate::stop::StopToken;
    use crate::webdriver::Helper;

    fn no_sleep(_: Duration) {}

    #[test]
    fn parses_page_score_like_python() {
        assert_eq!(
            parse_page_score(&ScriptValue::from(json!(95.25))),
            Some(95.3)
        );
        assert_eq!(parse_page_score(&ScriptValue::from(json!(7))), Some(7.0));
        assert_eq!(
            parse_page_score(&ScriptValue::from(json!(100))),
            Some(100.0)
        );
        assert_eq!(parse_page_score(&ScriptValue::from(json!(0))), Some(0.0));
        assert_eq!(parse_page_score(&ScriptValue::from(json!(101))), None);
        assert_eq!(parse_page_score(&ScriptValue::from(json!(-1))), None);
        assert_eq!(parse_page_score(&ScriptValue::from(json!("95"))), None);
        assert_eq!(parse_page_score(&ScriptValue::Null), None);
        assert_eq!(parse_page_score(&ScriptValue::from(json!(true))), None);
    }

    #[test]
    fn extract_page_score_reads_script_value_or_propagates_error() {
        let mut driver = FakeDriver::new();
        driver.on_script(|script, _args| {
            if script.contains("score_layout") {
                Ok(ScriptValue::from(json!(88.888)))
            } else {
                Err(DriverError::script("unexpected script"))
            }
        });
        assert_eq!(extract_page_score(&driver).unwrap(), Some(88.9));

        let broken = FakeDriver::new();
        assert!(extract_page_score(&broken).is_err());
        assert_eq!(extract_page_score(&broken).unwrap_or(None), None);
    }

    #[test]
    fn directory_state_parses_script_object_and_falls_back() {
        let state = DirectoryPageState::from_script(&ScriptValue::from(json!({
            "url": "https://ucloud.unipus.cn/course/1",
            "title": "课程",
            "ready_state": "complete",
            "body_head": "  Unit 1   Unit 2 ",
            "unit_count": 2,
            "task_count": 5,
            "spinning": false
        })));
        assert_eq!(state.unit_count, 2);
        assert_eq!(state.task_count, 5);
        assert_eq!(state.summary(), "Unit 1   Unit 2");
        assert_eq!(DirectoryPageState::default().summary(), "未知状态");

        let mut driver = FakeDriver::new();
        driver.set_url("https://ucloud.unipus.cn/course/2");
        let state = describe_directory_page_state(&driver);
        assert_eq!(state.url, "https://ucloud.unipus.cn/course/2");
        assert_eq!(state.unit_count, 0);

        driver.on_script(|script, _args| {
            if script.contains("unitTabScrollContainer") {
                Ok(ScriptValue::from(
                    json!({"url": "x", "title": "T", "body_head": "", "unit_count": 1}),
                ))
            } else {
                Err(DriverError::script("unexpected script"))
            }
        });
        assert_eq!(describe_directory_page_state(&driver).summary(), "T");
    }

    #[test]
    fn formats_webdriver_error_with_and_without_driver() {
        let error = DriverError::NotFound("unit".into());
        let text = format_webdriver_error(&error, None);
        assert!(text.starts_with("NoSuchElementException: "), "{text}");
        assert!(!text.contains(" | "));

        let mut driver = FakeDriver::new();
        driver.set_url("https://ucloud.unipus.cn/course/9");
        driver.on_script(|script, _args| {
            if script.contains("unitTabScrollContainer") {
                Ok(ScriptValue::from(
                    json!({"url": "", "title": "", "body_head": "课程目录加载中"}),
                ))
            } else {
                Err(DriverError::script("unexpected script"))
            }
        });
        let text = format_webdriver_error(
            &DriverError::Timeout(Duration::from_secs(18)),
            Some(&driver),
        );
        assert!(text.starts_with("TimeoutException: "), "{text}");
        assert!(text.contains(" | 页面=课程目录加载中"), "{text}");
        assert!(
            text.ends_with(" | url=https://ucloud.unipus.cn/course/9"),
            "{text}"
        );
    }

    #[test]
    fn dismisses_known_overlays_and_tolerates_errors() {
        let mut driver = FakeDriver::new();
        let clicks = Arc::new(AtomicUsize::new(0));
        let click_count = Arc::clone(&clicks);
        driver.on_script(move |script, _args| {
            if script.contains(".system-info-cloud-ok-button") {
                click_count.fetch_add(1, Ordering::SeqCst);
                Ok(ScriptValue::from(json!(true)))
            } else {
                Err(DriverError::script("unexpected script"))
            }
        });
        assert!(dismiss_known_info_overlays(&driver));
        assert_eq!(clicks.load(Ordering::SeqCst), 1);
        assert!(!dismiss_known_info_overlays(&FakeDriver::new()));
    }

    #[test]
    fn waits_for_unit_container_with_children() {
        let driver = FakeDriver::new();
        let container = driver.add_element(UNIT_CONTAINER_SELECTOR, FakeElement::new("div", ""));
        driver.add_child(
            container,
            UNIT_CHILDREN_SELECTOR,
            FakeElement::new("div", "Unit 1"),
        );
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let stop = StopToken::new();
        let found = wait_for_unit_container(&helper, "", Some(&stop), 3, 0.0).unwrap();
        assert_eq!(found, container);
    }

    #[test]
    fn unit_container_without_children_times_out_with_summary() {
        let mut driver = FakeDriver::new();
        driver.add_element(UNIT_CONTAINER_SELECTOR, FakeElement::new("div", ""));
        driver.on_script(|_script, _args| Err(DriverError::script("no state script")));
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let stop = StopToken::new();
        let error = wait_for_unit_container(&helper, "", Some(&stop), 2, 0.0).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("课程目录加载超时（已尝试 2 次"),
            "{message}"
        );
        assert!(message.contains("页面状态: 未知状态"), "{message}");
    }

    #[test]
    fn reloads_course_home_between_attempts_and_stops_when_cancelled() {
        let mut driver = FakeDriver::new();
        driver.on_script(|_script, _args| Err(DriverError::script("no state script")));
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let stop = StopToken::new();
        let error = wait_for_unit_container(
            &helper,
            "https://ucloud.unipus.cn/course/7",
            Some(&stop),
            2,
            0.0,
        )
        .unwrap_err();
        assert!(error.to_string().contains("课程目录加载超时"), "{}", error);
        assert!(
            driver
                .call_log()
                .iter()
                .any(|call| call.contains("https://ucloud.unipus.cn/course/7")),
            "第二次尝试前应重新加载目录页: {:?}",
            driver.call_log()
        );

        stop.cancel();
        let error = wait_for_unit_container(&helper, "", Some(&stop), 3, 0.0).unwrap_err();
        assert!(error.to_string().contains("单元切换已停止"));
    }
}
