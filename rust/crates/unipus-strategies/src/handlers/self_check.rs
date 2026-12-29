//! Self-check 词汇勾选处理器（UnipusAI_Helper.py:10707-10763）。
//!
//! 与 Python 的差异：等待秒数做成字段（默认 0.1）；Python 的 bool 返回映射为
//! [HandleOutcome]：完成 → Done；被停止 → Skipped。

use std::time::Duration;

use unipus_browser::DriverResult;
use unipus_core::model::QuestionType;

use crate::handler_log;
use crate::handlers::{chars_head, ContentHandler, HandleOutcome, HandlerContext};

const ROW_SELECTOR: &str = "tbody tr.ant-table-row:not(.category-name)";
const WORD_SELECTOR: &str = ".content-text";
const GOT_IT_CELL_SELECTOR: &str = "td:nth-child(2)";
const ICON_SELECTOR: &str = ".anticon";
const SCROLL_JS: &str = "arguments[0].scrollIntoView({block: 'center'});";
const JS_CLICK_JS: &str = "arguments[0].click();";

/// Self-check 处理器：勾选所有「认识」列为空心方框的单词。
#[derive(Debug, Clone)]
pub struct SelfCheckHandler {
    /// 每次勾选前后的等待秒数（Python 0.1）。
    pub click_delay: f64,
}

impl Default for SelfCheckHandler {
    fn default() -> Self {
        Self { click_delay: 0.1 }
    }
}

impl SelfCheckHandler {
    pub fn new() -> Self {
        Self::default()
    }

    fn pause(&self, ctx: &HandlerContext<'_>) -> bool {
        ctx.stop
            .wait(Duration::from_secs_f64(self.click_delay.max(0.0)))
    }

    /// 读取一行中的「认识」图标及其是否为空心方框。
    fn unchecked_icon(
        &self,
        ctx: &HandlerContext<'_>,
        row: unipus_browser::ElementId,
    ) -> Option<(unipus_browser::ElementId, bool)> {
        let cell = ctx
            .driver
            .find_element_in(row, GOT_IT_CELL_SELECTOR)
            .ok()
            .flatten()?;
        let icon = ctx
            .driver
            .find_element_in(cell, ICON_SELECTOR)
            .ok()
            .flatten()?;
        let class = ctx
            .driver
            .attribute(icon, "class")
            .ok()
            .flatten()
            .unwrap_or_default();
        let aria = ctx
            .driver
            .attribute(icon, "aria-label")
            .ok()
            .flatten()
            .unwrap_or_default()
            .to_lowercase();
        Some((icon, class.contains("anticon-border") || aria == "border"))
    }

    /// Python SelfCheckHandler.handle 的主体。
    fn tick(&self, ctx: &HandlerContext<'_>) -> HandleOutcome {
        handler_log!(ctx, "     处理 Self-check 词汇勾选表...");
        let mut clicked = 0usize;
        let Some(container) = ctx.question_element() else {
            return HandleOutcome::Failed("Self-check 题目缺少容器元素".into());
        };
        let row_count = match ctx.driver.find_elements_in(container, ROW_SELECTOR) {
            Ok(rows) => rows.len(),
            Err(error) => return HandleOutcome::Failed(format!("读取 Self-check 行失败: {error}")),
        };
        for row_index in 0..row_count {
            if ctx.stop.is_cancelled() {
                return HandleOutcome::Skipped;
            }
            let result = self.tick_row(ctx, row_index, &mut clicked);
            match result {
                Ok(true) => {}
                Ok(false) => return HandleOutcome::Skipped,
                Err(error) => {
                    handler_log!(ctx, "      勾选失败: {}", chars_head(&error, 50));
                }
            }
        }
        handler_log!(ctx, "     Self-check 完成，共勾选 {clicked} 项");
        HandleOutcome::Done
    }

    /// 处理一行；Ok(false) 表示被停止。
    fn tick_row(
        &self,
        ctx: &HandlerContext<'_>,
        row_index: usize,
        clicked: &mut usize,
    ) -> Result<bool, String> {
        let container = ctx
            .question_element()
            .ok_or_else(|| "Self-check 题目缺少容器元素".to_string())?;
        let rows = ctx
            .driver
            .find_elements_in(container, ROW_SELECTOR)
            .map_err(|error| error.to_string())?;
        if row_index >= rows.len() {
            return Ok(true);
        }
        let row = rows[row_index];
        let word = ctx
            .driver
            .find_element_in(row, WORD_SELECTOR)
            .ok()
            .flatten()
            .map(|cell| ctx.driver.text(cell).unwrap_or_default().trim().to_string())
            .unwrap_or_default();
        let Some((icon, unchecked)) = self.unchecked_icon(ctx, row) else {
            return Ok(true);
        };
        if !unchecked {
            return Ok(true);
        }
        ctx.driver
            .execute_script(SCROLL_JS, &[icon.into()])
            .map_err(|e| e.to_string())?;
        if self.pause(ctx) {
            return Ok(false);
        }
        let label = if word.is_empty() {
            (*clicked + 1).to_string()
        } else {
            word.clone()
        };
        if ctx.helper.safe_click(icon, 3) {
            *clicked += 1;
            handler_log!(ctx, "      勾选: {}", label);
        } else {
            ctx.driver
                .execute_script(JS_CLICK_JS, &[icon.into()])
                .map_err(|e| e.to_string())?;
            *clicked += 1;
            handler_log!(ctx, "      JS勾选: {}", label);
        }
        if self.pause(ctx) {
            return Ok(false);
        }
        Ok(true)
    }
}

impl ContentHandler for SelfCheckHandler {
    fn name(&self) -> &'static str {
        "self_check"
    }

    fn can_handle(&self, ctx: &HandlerContext<'_>) -> bool {
        ctx.question_type() == Some(QuestionType::SelfCheck)
    }

    fn handle(&self, ctx: &HandlerContext<'_>) -> DriverResult<HandleOutcome> {
        Ok(self.tick(ctx))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use unipus_browser::{DriverError, FakeDriver, FakeElement, ScriptValue};
    use unipus_core::model::{ElementId as CoreElementId, Question, QuestionType};

    use super::*;
    use crate::handlers::HandlerContext;
    use crate::stop::StopToken;
    use crate::webdriver::Helper;

    fn no_sleep(_: Duration) {}

    /// 一个 Self-check 表格：words 与 checked 一一对应。
    fn table(words: &[(&str, bool)]) -> (FakeDriver, Question, usize) {
        let mut driver = FakeDriver::new();
        let container = driver.add_element(".question-container", FakeElement::new("div", ""));
        let mut unchecked = 0;
        for (word, checked) in words {
            let row = driver.add_child(container, ROW_SELECTOR, FakeElement::new("tr", word));
            driver.add_child(row, WORD_SELECTOR, FakeElement::new("span", word));
            let cell = driver.add_child(row, GOT_IT_CELL_SELECTOR, FakeElement::new("td", ""));
            let class = if *checked {
                "anticon anticon-check"
            } else {
                "anticon anticon-border"
            };
            driver.add_child(
                cell,
                ICON_SELECTOR,
                FakeElement::new("span", "").attr("class", class),
            );
            if !*checked {
                unchecked += 1;
            }
        }
        driver.on_script(|script, _args| {
            if script.contains("scrollIntoView") || script.trim() == "arguments[0].click();" {
                Ok(ScriptValue::Null)
            } else {
                Err(DriverError::script("unexpected script"))
            }
        });
        let question = Question::new(
            1,
            "自评",
            QuestionType::SelfCheck,
            Some(CoreElementId(container.0)),
        );
        (driver, question, unchecked)
    }

    #[test]
    fn can_handle_only_self_check_questions() {
        let (driver, question, _) = table(&[("apple", false)]);
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let handler = SelfCheckHandler::new();
        assert!(handler.can_handle(&HandlerContext::new(
            &driver,
            &helper,
            &stop,
            "",
            &log,
            Some(&question)
        )));
        let audio = Question::new(2, "听力", QuestionType::Audio, Some(CoreElementId(1)));
        assert!(!handler.can_handle(&HandlerContext::new(
            &driver,
            &helper,
            &stop,
            "",
            &log,
            Some(&audio)
        )));
        assert!(!handler.can_handle(&HandlerContext::new(
            &driver, &helper, &stop, "", &log, None
        )));
    }

    #[test]
    fn ticks_every_unchecked_row_and_skips_checked_ones() {
        let (driver, question, unchecked) =
            table(&[("apple", false), ("banana", true), ("cherry", false)]);
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let stop = StopToken::new();
        let messages = Mutex::new(Vec::new());
        let log = |message: &str| {
            messages
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(message.to_string())
        };
        let mut handler = SelfCheckHandler::new();
        handler.click_delay = 0.0;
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
        assert_eq!(outcome, HandleOutcome::Done);
        assert_eq!(unchecked, 2);
        let logs = messages.lock().unwrap().clone();
        assert!(logs.iter().any(|m| m == "      勾选: apple"));
        assert!(logs.iter().any(|m| m == "      勾选: cherry"));
        assert!(!logs.iter().any(|m| m.contains("banana")));
        assert!(logs
            .iter()
            .any(|m| m == "     Self-check 完成，共勾选 2 项"));
        let clicks = driver
            .call_log()
            .into_iter()
            .filter(|call| call.starts_with("click #"))
            .count();
        assert_eq!(clicks, 2, "已勾选的行不应再点击");
    }

    #[test]
    fn js_fallback_is_used_when_safe_click_fails() {
        let mut driver = FakeDriver::new();
        let container = driver.add_element(".question-container", FakeElement::new("div", ""));
        let row = driver.add_child(container, ROW_SELECTOR, FakeElement::new("tr", "dog"));
        driver.add_child(row, WORD_SELECTOR, FakeElement::new("span", ""));
        let cell = driver.add_child(row, GOT_IT_CELL_SELECTOR, FakeElement::new("td", ""));
        let icon = driver.add_child(
            cell,
            ICON_SELECTOR,
            FakeElement::new("span", "").attr("aria-label", "Border"),
        );
        // 隐藏图标使 safe_click 的可点击检查失败，但属性仍可读。
        driver.elements.lock().unwrap_or_else(|p| p.into_inner())[(icon.0 - 1) as usize]
            .displayed = false;
        driver.on_script(|script, _args| {
            if script.contains("scrollIntoView") || script.trim() == "arguments[0].click();" {
                Ok(ScriptValue::Null)
            } else {
                Err(DriverError::script("unexpected script"))
            }
        });
        let helper = Helper::with_sleep(&driver, &no_sleep);
        assert!(!helper.safe_click(icon, 3));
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
            "自评",
            QuestionType::SelfCheck,
            Some(CoreElementId(container.0)),
        );
        let mut handler = SelfCheckHandler::new();
        handler.click_delay = 0.0;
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
        assert_eq!(outcome, HandleOutcome::Done);
        let messages = messages.lock().unwrap();
        assert!(
            messages.iter().any(|m| m == "      JS勾选: 1"),
            "{messages:?}"
        );
    }

    #[test]
    fn stop_midway_is_skipped() {
        let (driver, question, _) = table(&[("apple", false), ("cherry", false)]);
        let helper = Helper::with_sleep(&driver, &no_sleep);
        let stop = StopToken::new();
        stop.cancel();
        let log = |_: &str| {};
        let outcome = SelfCheckHandler::new()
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
}
