//! 单词闪卡处理器（UnipusAI_Helper.py:11511-11589）。
//!
//! 与 Python 的差异：
//! - Python 用 XPath 读取当前单词；这里改用等价的 CSS 选择器；
//! - 等待秒数做成字段（默认与 Python 相同）。

use std::time::Duration;

use unipus_browser::{DriverResult, ElementId};
use unipus_core::model::QuestionType;

use crate::handler_log;
use crate::handlers::{chars_head, ContentHandler, HandleOutcome, HandlerContext};

const NEXT_BUTTON_SELECTORS: &[&str] = &[
    ".vocActions .next",
    ".action.next",
    ".next-btn",
    ".vocabulary-actions .next",
    "button.next",
    ".flashcard-next",
    r#"[class*="next"]:not([class*="disabled"])"#,
];
const DISABLED_NEXT_SELECTOR: &str = ".action.next.disabled";
/// Python XPath '//*[@id="question-vocabulary-base-id"]/div/div[2]/div' 的 CSS 等价写法。
const CURRENT_WORD_SELECTOR: &str = "#question-vocabulary-base-id > div > div:nth-of-type(2) > div";
const SCROLL_JS: &str = "arguments[0].scrollIntoView({block: 'center', behavior: 'smooth'});";
const JS_CLICK_JS: &str = "arguments[0].click();";

/// 闪卡处理器：反复点击「下一个」直到按钮消失或不可用。
#[derive(Debug, Clone)]
pub struct FlashcardHandler {
    /// 最多点击次数（Python 100）。
    pub max_cards: usize,
    /// 开始前的等待秒数（Python 2.0）。
    pub start_delay: f64,
    /// 每次点击前后的等待秒数（Python 0.5）。
    pub step_delay: f64,
}

impl Default for FlashcardHandler {
    fn default() -> Self {
        Self {
            max_cards: 100,
            start_delay: 2.0,
            step_delay: 0.5,
        }
    }
}

impl FlashcardHandler {
    pub fn new() -> Self {
        Self::default()
    }

    fn pause(&self, ctx: &HandlerContext<'_>, seconds: f64) -> bool {
        ctx.stop.wait(Duration::from_secs_f64(seconds.max(0.0)))
    }

    /// Python FlashcardHandler._find_next_button。
    fn find_next_button(&self, ctx: &HandlerContext<'_>) -> Option<ElementId> {
        for selector in NEXT_BUTTON_SELECTORS {
            for button in ctx.driver.find_elements(selector).unwrap_or_default() {
                if ctx.driver.is_displayed(button).unwrap_or(false) {
                    return Some(button);
                }
            }
        }
        None
    }

    /// Python FlashcardHandler.handle 的主体。
    fn flip(&self, ctx: &HandlerContext<'_>) -> HandleOutcome {
        handler_log!(ctx, "     处理单词闪卡...");
        let mut clicked = 0usize;
        if self.pause(ctx, self.start_delay) {
            return HandleOutcome::Skipped;
        }
        for _ in 0..self.max_cards {
            if ctx.stop.is_cancelled() {
                return HandleOutcome::Skipped;
            }
            match self.step(ctx, &mut clicked) {
                Ok(true) => continue,
                Ok(false) => break,
                Err(message) => {
                    handler_log!(ctx, "      处理闪卡失败: {}", chars_head(&message, 50));
                    if self.pause(ctx, 1.0) {
                        return HandleOutcome::Skipped;
                    }
                }
            }
        }
        handler_log!(ctx, "     单词闪卡完成，共 {clicked} 个");
        HandleOutcome::Done
    }

    /// 点击一次「下一个」；Ok(false) 表示已无按钮。
    fn step(&self, ctx: &HandlerContext<'_>, clicked: &mut usize) -> Result<bool, String> {
        let Some(next) = self.find_next_button(ctx) else {
            handler_log!(
                ctx,
                "      未找到下一个按钮，可能已完成（已点击{clicked}个）"
            );
            return Ok(false);
        };
        if !ctx.driver.is_displayed(next).unwrap_or(false)
            || !ctx.driver.is_enabled(next).unwrap_or(true)
        {
            handler_log!(ctx, "      按钮不可用，完成");
            return Ok(false);
        }
        if ctx
            .driver
            .find_element(DISABLED_NEXT_SELECTOR)
            .ok()
            .flatten()
            .is_some()
        {
            return Ok(false);
        }
        ctx.driver
            .execute_script(SCROLL_JS, &[next.into()])
            .map_err(|e| e.to_string())?;
        if self.pause(ctx, self.step_delay) {
            return Ok(false);
        }
        if ctx.driver.click(next).is_err() {
            ctx.driver
                .execute_script(JS_CLICK_JS, &[next.into()])
                .map_err(|e| e.to_string())?;
        }
        *clicked += 1;
        if self.pause(ctx, self.step_delay) {
            return Ok(false);
        }
        if let Some(word) = ctx
            .driver
            .find_element(CURRENT_WORD_SELECTOR)
            .ok()
            .flatten()
        {
            let text = ctx.driver.text(word).unwrap_or_default();
            handler_log!(ctx, " 学习{}", text);
        }
        Ok(true)
    }
}

impl ContentHandler for FlashcardHandler {
    fn name(&self) -> &'static str {
        "flashcard"
    }

    fn can_handle(&self, ctx: &HandlerContext<'_>) -> bool {
        ctx.question_type() == Some(QuestionType::VocabularyFlashcard)
    }

    fn handle(&self, ctx: &HandlerContext<'_>) -> DriverResult<HandleOutcome> {
        Ok(self.flip(ctx))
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

    /// 闪卡页面测试夹具。
    struct Flashcards {
        driver: FakeDriver,
        next: ElementId,
    }

    impl Flashcards {
        fn new() -> Self {
            let mut driver = FakeDriver::new();
            let next =
                driver.add_element(".vocActions .next", FakeElement::new("button", "下一个"));
            driver.add_element(CURRENT_WORD_SELECTOR, FakeElement::new("div", "abandon"));
            driver.on_script(|script, _args| {
                if script.contains("scrollIntoView") || script.trim() == "arguments[0].click();" {
                    Ok(ScriptValue::Null)
                } else {
                    Err(DriverError::script("unexpected script"))
                }
            });
            Self { driver, next }
        }

        fn hide_next(&self) {
            self.driver
                .elements
                .lock()
                .unwrap_or_else(|p| p.into_inner())[(self.next.0 - 1) as usize]
                .displayed = false;
        }
    }

    fn fast() -> FlashcardHandler {
        FlashcardHandler {
            max_cards: 5,
            start_delay: 0.0,
            step_delay: 0.0,
            ..FlashcardHandler::new()
        }
    }

    #[test]
    fn can_handle_only_vocabulary_flashcards() {
        let page = Flashcards::new();
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        let log = |_: &str| {};
        let question = Question::new(
            1,
            "闪卡",
            QuestionType::VocabularyFlashcard,
            Some(CoreElementId(1)),
        );
        let handler = FlashcardHandler::new();
        assert!(handler.can_handle(&HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "",
            &log,
            Some(&question)
        )));
        let other = Question::new(2, "视频", QuestionType::Video, Some(CoreElementId(1)));
        assert!(!handler.can_handle(&HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "",
            &log,
            Some(&other)
        )));
        assert!(!handler.can_handle(&HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "",
            &log,
            None
        )));
    }

    #[test]
    fn clicks_next_until_button_disappears() {
        let page = Flashcards::new();
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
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
            "闪卡",
            QuestionType::VocabularyFlashcard,
            Some(CoreElementId(1)),
        );
        let handler = fast();
        let ctx = HandlerContext::new(
            &page.driver,
            &helper,
            &stop,
            "about:blank",
            &log,
            Some(&question),
        );
        assert_eq!(handler.handle(&ctx).unwrap(), HandleOutcome::Done);
        let clicks = page
            .driver
            .call_log()
            .into_iter()
            .filter(|call| call.starts_with("click #"))
            .count();
        assert_eq!(clicks, 5);
        let logs = messages.lock().unwrap().clone();
        assert!(logs.iter().any(|m| m == " 学习abandon"));
        assert!(logs.iter().any(|m| m == "     单词闪卡完成，共 5 个"));

        page.hide_next();
        let outcome = handler
            .handle(&HandlerContext::new(
                &page.driver,
                &helper,
                &stop,
                "about:blank",
                &log,
                Some(&question),
            ))
            .unwrap();
        assert_eq!(outcome, HandleOutcome::Done);
        assert!(messages
            .lock()
            .unwrap()
            .iter()
            .any(|m| m == "      未找到下一个按钮，可能已完成（已点击0个）"));
    }

    #[test]
    fn stop_before_start_is_skipped() {
        let page = Flashcards::new();
        let helper = Helper::with_sleep(&page.driver, &no_sleep);
        let stop = StopToken::new();
        stop.cancel();
        let log = |_: &str| {};
        let question = Question::new(
            1,
            "闪卡",
            QuestionType::VocabularyFlashcard,
            Some(CoreElementId(1)),
        );
        let outcome = fast()
            .handle(&HandlerContext::new(
                &page.driver,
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
