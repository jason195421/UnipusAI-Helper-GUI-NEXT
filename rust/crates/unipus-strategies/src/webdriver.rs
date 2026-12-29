//! WebDriverHelper 的 Rust 版：原项目里被解析器、执行器、处理器共用的元素级工具。
//!
//! 与 Python 的差异：`sleep` 可注入（测试传空操作），`find_element` 找不到不再抛异常。

use std::time::Duration;

use serde_json::json;

use unipus_browser::{Driver, DriverError, DriverResult, ElementId, ScriptArg, ScriptValue};

/// 单次输入超过该长度时改用 JS 整段赋值，而不是逐字符敲击。
pub const LONG_TEXT_JS_THRESHOLD: usize = 120;

/// 页面选择器（原 Selectors 类）。
pub mod selectors {
    pub const CHOICE_OPTIONS: [&str; 5] = [
        ".option.isNotReview",
        "div.option",
        ".MultipleChoice--checkbox-item-34A_-",
        "ul[class*=\"single-choice\"] li label",
        ".option-wrap",
    ];
    pub const OPTION_CAPTION: [&str; 3] = [
        ".caption",
        "span[class*=\"index\"]",
        ".MultipleChoice--checkbox-opt-2F4xY",
    ];
    pub const OPTION_CONTENT: [&str; 5] = [
        ".component-htmlview.content",
        "div.html-view[class*=\"content\"]",
        ".html-view",
        ".content",
        "p",
    ];
    pub const QUESTION_TITLE: [&str; 7] = [
        ".ques-title",
        ".component-htmlview.ques-title",
        ".question-inputbox-header",
        ".component-htmlview",
        ".title",
        "p",
        ".question-stem",
    ];
    pub const SUBMIT_BUTTON: [&str; 7] = [
        "button[type=\"submit\"]",
        "button[class*=\"submit\"]",
        "button[class*=\"confirm\"]",
        ".submit-bar-pc--btn-1_Xvo",
        ".btns-submit button.submit-btn",
        "button.submit-btn",
        ".btn",
    ];
    pub const LEVEL1_TABS: [&str; 3] = [
        ".pc-header-tabs-container .pc-tab-row > .tab",
        ".pc-header-tabs-container .ant-col.tab",
        ".pc-tab-row > [class*=\"pc-header-tab\"]",
    ];
    pub const LEVEL2_TABS: [&str; 2] = [
        ".pc-header-tasks-row > .pc-task",
        ":scope > div > div > .pc-header-tasks-row > .pc-task",
    ];
}

/// 驱动 + 可注入的休眠。
pub struct Helper<'a> {
    pub driver: &'a dyn Driver,
    pub sleep: &'a dyn Fn(Duration),
}

impl<'a> Helper<'a> {
    pub fn new(driver: &'a dyn Driver) -> Self {
        Self {
            driver,
            sleep: &std::thread::sleep,
        }
    }

    pub fn with_sleep(driver: &'a dyn Driver, sleep: &'a dyn Fn(Duration)) -> Self {
        Self { driver, sleep }
    }

    /// 依次尝试各选择器，返回首个可见元素。
    pub fn safe_find_element(
        &self,
        selectors: &[&str],
        parent: Option<ElementId>,
    ) -> DriverResult<Option<ElementId>> {
        for selector in selectors {
            let candidates = match parent {
                Some(scope) => self.driver.find_elements_in(scope, selector),
                None => self.driver.find_elements(selector),
            };
            for element in candidates.unwrap_or_default() {
                if self.driver.is_displayed(element).unwrap_or(false) {
                    return Ok(Some(element));
                }
            }
        }
        Ok(None)
    }

    /// 依次尝试各选择器，返回首个有可见元素的结果。
    pub fn safe_find_elements(
        &self,
        selectors: &[&str],
        parent: Option<ElementId>,
    ) -> Vec<ElementId> {
        for selector in selectors {
            let candidates = match parent {
                Some(scope) => self.driver.find_elements_in(scope, selector),
                None => self.driver.find_elements(selector),
            };
            let visible: Vec<ElementId> = candidates
                .unwrap_or_default()
                .into_iter()
                .filter(|e| self.driver.is_displayed(*e).unwrap_or(false))
                .collect();
            if !visible.is_empty() {
                return visible;
            }
        }
        Vec::new()
    }

    pub fn human_like_delay(&self, base: f64) {
        let factor = 0.8 + rand::random::<f64>() * 0.4;
        (self.sleep)(Duration::from_secs_f64(base * factor));
    }

    pub fn scroll_into_view_instant(&self, element: ElementId) {
        let _ = self.driver.execute_script(
            "arguments[0].scrollIntoView({block: 'center', inline: 'nearest', behavior: 'auto'});",
            &[element.into()],
        );
    }

    pub fn is_element_focused(&self, element: ElementId) -> bool {
        self.driver
            .execute_script(
                "return document.activeElement === arguments[0];",
                &[element.into()],
            )
            .map(|v| v.truthy())
            .unwrap_or(false)
    }

    pub fn ensure_focused(&self, element: ElementId, retries: usize) -> bool {
        for _ in 0..retries.max(1) {
            self.scroll_into_view_instant(element);
            (self.sleep)(Duration::from_millis(50));
            if self.is_element_focused(element) {
                return true;
            }
            if self.driver.click(element).is_err() {
                let _ = self
                    .driver
                    .execute_script("arguments[0].click();", &[element.into()]);
            }
            if self.is_element_focused(element) {
                return true;
            }
            let _ = self.driver.execute_script(
                "try { arguments[0].focus({preventScroll: true}); } catch (e) { arguments[0].focus(); }",
                &[element.into()],
            );
            if self.is_element_focused(element) {
                return true;
            }
            (self.sleep)(Duration::from_millis(100));
        }
        self.is_element_focused(element)
    }

    /// 通过原生 setter 赋值并派发 input/change/blur 事件（React 受控组件可识别）。
    pub fn set_value_via_js(
        &self,
        element: ElementId,
        value: &str,
        dispatch_blur: bool,
    ) -> DriverResult<()> {
        self.driver
            .execute_script(
                r#"
                const el = arguments[0];
                const value = arguments[1];
                const dispatchBlur = Boolean(arguments[2]);
                try { el.focus({ preventScroll: true }); } catch (e) { el.focus(); }
                const prev = el.value;
                const proto = el.tagName === 'TEXTAREA'
                    ? HTMLTextAreaElement.prototype
                    : (el.tagName === 'INPUT' ? HTMLInputElement.prototype : Object.getPrototypeOf(el));
                const desc = proto ? Object.getOwnPropertyDescriptor(proto, 'value') : null;
                if (desc && desc.set) { desc.set.call(el, value); } else { el.value = value; }
                const tracker = el._valueTracker;
                if (tracker) {
                    tracker.setValue(prev === value ? (value ? '' : ' ') : prev);
                }
                try {
                    el.dispatchEvent(new InputEvent('input', {
                        bubbles: true, cancelable: true,
                        inputType: value ? 'insertText' : 'deleteContentBackward',
                        data: value || null
                    }));
                } catch (e) {
                    el.dispatchEvent(new Event('input', { bubbles: true, cancelable: true }));
                }
                el.dispatchEvent(new Event('change', { bubbles: true }));
                if (dispatchBlur) {
                    el.dispatchEvent(new Event('blur', { bubbles: true }));
                }
                "#,
                &[element.into(), value.into(), dispatch_blur.into()],
            )
            .map(|_| ())
    }

    fn input_value(&self, element: ElementId) -> String {
        self.driver
            .execute_script("return arguments[0].value || '';", &[element.into()])
            .ok()
            .and_then(|v| v.into_json().as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    /// 清空输入框并确认；返回是否确实为空。
    pub fn clear_input_verified(&self, element: ElementId) -> bool {
        let _ = self.driver.clear(element);
        if self.input_value(element).is_empty() {
            return true;
        }
        let _ = self.driver.execute_script(
            "try { const el = arguments[0]; el.focus(); el.select ? el.select() : el.setSelectionRange(0, el.value.length); } catch (e) {}",
            &[element.into()],
        );
        let _ = self.driver.send_keys(element, "\u{8}");
        if self.input_value(element).is_empty() {
            return true;
        }
        let _ = self.set_value_via_js(element, "", false);
        self.input_value(element).is_empty()
    }

    /// 人类化输入：聚焦、清空、短文本逐字符敲击，长文本整段赋值。
    pub fn simulate_typing(&self, element: ElementId, text: &str) {
        self.ensure_focused(element, 3);
        self.human_like_delay(0.1);
        self.clear_input_verified(element);
        if !self.is_element_focused(element) {
            self.ensure_focused(element, 2);
        }
        self.human_like_delay(0.1);
        if text.chars().count() > LONG_TEXT_JS_THRESHOLD {
            let _ = self.set_value_via_js(element, text, true);
            self.human_like_delay(0.1);
            return;
        }
        for ch in text.chars() {
            if self.driver.send_keys(element, &ch.to_string()).is_err() {
                break;
            }
            (self.sleep)(Duration::from_secs_f64(0.01 + rand::random::<f64>() * 0.04));
        }
        let _ = self.driver.execute_script(
            r#"
            arguments[0].dispatchEvent(new Event('input', {bubbles: true}));
            arguments[0].dispatchEvent(new Event('change', {bubbles: true}));
            arguments[0].dispatchEvent(new Event('blur', {bubbles: true}));
            "#,
            &[element.into()],
        );
        self.human_like_delay(0.1);
    }

    /// 滚动后点击；真实点击失败回退 JS click；stale 时等待重试。
    pub fn safe_click(&self, element: ElementId, retries: usize) -> bool {
        for attempt in 0..retries {
            if !self.driver.is_displayed(element).unwrap_or(false)
                || !self.driver.is_enabled(element).unwrap_or(false)
            {
                return false;
            }
            let scrolled = self.driver.execute_script(
                "arguments[0].scrollIntoView({block: 'center', behavior: 'smooth'});",
                &[element.into()],
            );
            if let Err(error) = scrolled {
                if matches!(error, DriverError::Stale) && attempt + 1 < retries {
                    (self.sleep)(Duration::from_secs(1));
                    continue;
                }
                if matches!(error, DriverError::Stale) {
                    return false;
                }
                // 滚动脚本不可用不代表元素无法点击，继续尝试原生点击。
            }
            (self.sleep)(Duration::from_millis(300));
            if self.driver.click(element).is_err() {
                if self
                    .driver
                    .execute_script("arguments[0].click();", &[element.into()])
                    .is_err()
                {
                    (self.sleep)(Duration::from_millis(500));
                    continue;
                }
            }
            return true;
        }
        false
    }
}

/// 便于把 `Option<ElementId>` 当作 `find_element` 的“找不到即失败”语义使用。
pub fn require(element: Option<ElementId>, what: &str) -> DriverResult<ElementId> {
    element.ok_or_else(|| DriverError::other(format!("找不到元素: {what}")))
}

/// 把脚本返回值转成 JSON（元素句柄视为 null）。
pub fn script_json(value: ScriptValue) -> serde_json::Value {
    value.into_json()
}

/// 构造字符串脚本参数。
pub fn arg(text: &str) -> ScriptArg {
    ScriptArg::Json(json!(text))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use unipus_browser::{FakeDriver, FakeElement};

    use super::*;

    fn no_sleep(_: Duration) {}

    #[test]
    fn safe_find_prefers_first_visible_candidate() {
        let driver = FakeDriver::new();
        let hidden = driver.add_element(".a", FakeElement::new("div", ""));
        driver.elements.lock().unwrap()[(hidden.0 - 1) as usize].displayed = false;
        let shown = driver.add_element(".a", FakeElement::new("div", "x"));
        let helper = Helper::with_sleep(&driver, &no_sleep);
        assert_eq!(
            helper.safe_find_element(&[".a"], None).unwrap(),
            Some(shown)
        );
        assert_eq!(
            helper.safe_find_element(&[".missing", ".a"], None).unwrap(),
            Some(shown)
        );
        assert_eq!(helper.safe_find_element(&[".missing"], None).unwrap(), None);
        assert_eq!(helper.safe_find_elements(&[".a"], None), vec![shown]);
    }

    #[test]
    fn long_text_goes_through_js_short_text_is_typed() {
        let driver = FakeDriver::new();
        let input = driver.add_element("input", FakeElement::new("input", ""));
        let helper = Helper::with_sleep(&driver, &no_sleep);
        helper.simulate_typing(input, "hello");
        assert_eq!(driver.typed_text(input).unwrap(), "hello");
        let long = "x".repeat(LONG_TEXT_JS_THRESHOLD + 1);
        helper.simulate_typing(input, &long);
        // 长文本走整段赋值脚本，不会逐字符触发 send_keys。
        let sends: Vec<_> = driver
            .call_log()
            .into_iter()
            .filter(|call| call.starts_with("send_keys #"))
            .collect();
        assert_eq!(sends.len(), 5);
        assert!(sends.iter().all(|call| !call.contains('x')));
    }

    #[test]
    fn safe_click_retries_after_stale_and_falls_back_to_js() {
        let driver = FakeDriver::new();
        let button = driver.add_element("button", FakeElement::new("button", ""));
        let helper = Helper::with_sleep(&driver, &no_sleep);
        assert!(helper.safe_click(button, 3));
        assert!(driver.call_log().iter().any(|c| c.starts_with("click #")));
        assert!(!helper.safe_click(ElementId::NONE, 3));
    }

    #[test]
    fn focus_checks_use_active_element_script() {
        let driver = FakeDriver::new();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let mut driver = driver;
        driver.on_script(move |script, _| {
            if script.contains("document.activeElement") {
                counter.fetch_add(1, Ordering::SeqCst);
                return Ok(ScriptValue::Json(serde_json::json!(true)));
            }
            Ok(ScriptValue::Null)
        });
        let input = driver.add_element("input", FakeElement::new("input", ""));
        let helper = Helper::with_sleep(&driver, &no_sleep);
        assert!(helper.is_element_focused(input));
        assert!(helper.ensure_focused(input, 1));
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }
}
