//! 内存假驱动：不启动浏览器，按测试预置的脚本处理器与元素表回应。
//!
//! 原项目的测试用 MagicMock 驱动（setattr/return_value 堆叠，断言靠 call_args）；
//! 这里用显式的 `FakeDriver`：脚本按内容分派、元素按选择器预置、调用按序记录。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};

use crate::driver::{Driver, ElementId, Frame, Rect, Result, ScriptArg, ScriptValue};
use crate::error::DriverError;

/// 脚本处理器：收到脚本全文与参数，返回脚本结果。
pub type ScriptHandler = dyn Fn(&str, &[ScriptArg]) -> Result<ScriptValue> + Send + Sync;

/// 预置元素。
#[derive(Debug, Clone, Default)]
pub struct FakeElement {
    pub tag: String,
    pub text: String,
    pub attributes: HashMap<String, String>,
    pub properties: HashMap<String, Value>,
    pub displayed: bool,
    pub selected: bool,
    pub enabled: bool,
    pub rect: Rect,
    pub typed: String,
    /// 父元素句柄（None = 文档根的直接子元素）。
    pub parent: Option<ElementId>,
}

impl FakeElement {
    pub fn new(tag: &str, text: &str) -> Self {
        Self {
            tag: tag.to_owned(),
            text: text.to_owned(),
            displayed: true,
            enabled: true,
            ..Default::default()
        }
    }

    pub fn attr(mut self, name: &str, value: &str) -> Self {
        self.attributes.insert(name.to_owned(), value.to_owned());
        self
    }
}

/// 假驱动。
pub struct FakeDriver {
    pub url: Mutex<String>,
    pub title: Mutex<String>,
    pub elements: Mutex<Vec<FakeElement>>,
    /// css 选择器 → 元素下标列表（find_element(s) 查找表）。
    pub selectors: Mutex<HashMap<String, Vec<usize>>>,
    /// 元素下标 → 命中的选择器（祖先查找的反查表）。
    pub tags: Mutex<HashMap<usize, Vec<String>>>,
    /// 脚本处理器；None 时返回 Err。
    pub script_handler: Option<Box<ScriptHandler>>,
    pub async_handler: Option<Box<ScriptHandler>>,
    pub calls: Mutex<Vec<String>>,
    pub frames: Mutex<Vec<Frame>>,
    pub windows: Mutex<Vec<String>>,
    pub current_window: Mutex<String>,
    pub alert: Mutex<Option<String>>,
    pub cookies: Mutex<HashMap<String, String>>,
    pub screenshots: u32,
    pub quit_called: Mutex<bool>,
    pub page_load_timeout: Mutex<Duration>,
    pub script_timeout: Mutex<Duration>,
}

impl Default for FakeDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeDriver {
    pub fn new() -> Self {
        Self {
            url: Mutex::new("about:blank".to_owned()),
            title: Mutex::new(String::new()),
            elements: Mutex::new(Vec::new()),
            selectors: Mutex::new(HashMap::new()),
            tags: Mutex::new(HashMap::new()),
            script_handler: None,
            async_handler: None,
            calls: Mutex::new(Vec::new()),
            frames: Mutex::new(Vec::new()),
            windows: Mutex::new(vec!["window-0".to_owned()]),
            current_window: Mutex::new("window-0".to_owned()),
            alert: Mutex::new(None),
            cookies: Mutex::new(HashMap::new()),
            screenshots: 0,
            quit_called: Mutex::new(false),
            page_load_timeout: Mutex::new(Duration::from_secs(45)),
            script_timeout: Mutex::new(Duration::from_secs(60)),
        }
    }

    /// 安装脚本处理器（闭包按脚本内容分派）。
    pub fn on_script<F>(&mut self, handler: F) -> &mut Self
    where
        F: Fn(&str, &[ScriptArg]) -> Result<ScriptValue> + Send + Sync + 'static,
    {
        self.script_handler = Some(Box::new(handler));
        self
    }

    pub fn on_async_script<F>(&mut self, handler: F) -> &mut Self
    where
        F: Fn(&str, &[ScriptArg]) -> Result<ScriptValue> + Send + Sync + 'static,
    {
        self.async_handler = Some(Box::new(handler));
        self
    }

    /// 预置一个元素并登记到选择器；返回其句柄。
    pub fn add_element(&self, selector: &str, element: FakeElement) -> ElementId {
        let mut elements = self.elements.lock().unwrap();
        let index = elements.len();
        elements.push(element);
        self.selectors
            .lock()
            .unwrap()
            .entry(selector.to_owned())
            .or_default()
            .push(index);
        self.tags
            .lock()
            .unwrap()
            .entry(index)
            .or_default()
            .push(selector.to_owned());
        ElementId(index as u64 + 1)
    }

    /// 在 `parent` 子树下挂一个元素并登记到选择器。
    pub fn add_child(
        &self,
        parent: ElementId,
        selector: &str,
        mut element: FakeElement,
    ) -> ElementId {
        element.parent = Some(parent);
        let id = self.add_element(selector, element);
        self.tags
            .lock()
            .unwrap()
            .entry((id.0 - 1) as usize)
            .or_default()
            .push(selector.to_owned());
        id
    }

    fn is_within(&self, element: usize, scope: ElementId) -> bool {
        let mut current = Some(element);
        while let Some(index) = current {
            if index + 1 == scope.0 as usize {
                return true;
            }
            current = self.elements.lock().unwrap()[index]
                .parent
                .map(|p| p.0 as usize - 1);
        }
        false
    }

    /// 设置当前 URL（等价导航后状态）。
    pub fn set_url(&self, url: &str) {
        *self.url.lock().unwrap() = url.to_owned();
    }

    /// 打开一个模拟对话框。
    pub fn open_alert(&self, text: &str) {
        *self.alert.lock().unwrap() = Some(text.to_owned());
    }

    pub fn set_cookie(&self, name: &str, value: &str) {
        self.cookies
            .lock()
            .unwrap()
            .insert(name.to_owned(), value.to_owned());
    }

    pub fn call_log(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    /// 读取测试中输入控件当前模拟的值。
    pub fn typed_text(&self, id: ElementId) -> Result<String> {
        let guard = self.element(id)?;
        Ok(guard[(id.0 - 1) as usize].typed.clone())
    }

    fn record(&self, line: String) {
        self.calls.lock().unwrap().push(line);
    }

    fn element(&self, id: ElementId) -> Result<std::sync::MutexGuard<'_, Vec<FakeElement>>> {
        let guard = self.elements.lock().unwrap();
        if id.0 == 0 || id.0 > guard.len() as u64 {
            drop(guard);
            return Err(DriverError::Stale);
        }
        Ok(guard)
    }

    fn nth(&self, selector: &str, index: usize) -> Result<Option<ElementId>> {
        Ok(self
            .selector_indices(selector)
            .get(index)
            .map(|i| ElementId(*i as u64 + 1)))
    }

    /// 假选择器表按注册时的 CSS 字符串记录。查询时支持逗号分隔的选择器列表，
    /// 并按选择器出现顺序合并、去重结果。
    fn selector_indices(&self, selector: &str) -> Vec<usize> {
        let map = self.selectors.lock().unwrap();
        if let Some(indices) = map.get(selector.trim()) {
            return indices.clone();
        }
        let alternatives = split_css_selectors(selector);
        let mut found = Vec::new();
        for alternative in alternatives {
            if let Some(indices) = map.get(alternative.trim()) {
                for index in indices {
                    if !found.contains(index) {
                        found.push(*index);
                    }
                }
            }
        }
        found
    }
}

fn split_css_selectors(selector: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut brackets, mut parens) = (0usize, 0usize, 0usize);
    let mut quote = None;
    let mut escaped = false;
    for (index, ch) in selector.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '[' => brackets += 1,
            ']' => brackets = brackets.saturating_sub(1),
            '(' => parens += 1,
            ')' => parens = parens.saturating_sub(1),
            ',' if brackets == 0 && parens == 0 => {
                parts.push(&selector[start..index]);
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&selector[start..]);
    parts
}

impl Driver for FakeDriver {
    fn get(&self, url: &str) -> Result<()> {
        self.record(format!("get {url}"));
        *self.url.lock().unwrap() = url.to_owned();
        Ok(())
    }

    fn back(&self) -> Result<()> {
        self.record("back".to_owned());
        Ok(())
    }

    fn refresh(&self) -> Result<()> {
        self.record("refresh".to_owned());
        Ok(())
    }

    fn current_url(&self) -> Result<String> {
        Ok(self.url.lock().unwrap().clone())
    }

    fn title(&self) -> Result<String> {
        Ok(self.title.lock().unwrap().clone())
    }

    fn page_source(&self) -> Result<String> {
        Ok("<html></html>".to_owned())
    }

    fn screenshot_png(&self) -> Result<Vec<u8>> {
        Ok(vec![0x89, b'P', b'N', b'G'])
    }

    fn execute_script(&self, script: &str, args: &[ScriptArg]) -> Result<ScriptValue> {
        self.record(format!("script {script}"));
        match &self.script_handler {
            Some(handler) => handler(script, args),
            None => Err(DriverError::script(format!(
                "假驱动没有为该脚本配置处理器: {script}"
            ))),
        }
    }

    fn execute_async_script(
        &self,
        script: &str,
        args: &[ScriptArg],
        _timeout: Duration,
    ) -> Result<ScriptValue> {
        self.record(format!("async {script}"));
        match &self.async_handler {
            Some(handler) => handler(script, args),
            None => Err(DriverError::script(format!(
                "假驱动没有为该异步脚本配置处理器: {script}"
            ))),
        }
    }

    fn cdp(&self, method: &str, _params: Value) -> Result<Value> {
        self.record(format!("cdp {method}"));
        Ok(json!({}))
    }

    fn find_element(&self, css: &str) -> Result<Option<ElementId>> {
        self.record(format!("find_element {css}"));
        self.nth(css, 0)
    }

    fn find_elements(&self, css: &str) -> Result<Vec<ElementId>> {
        self.record(format!("find_elements {css}"));
        Ok(self
            .selector_indices(css)
            .into_iter()
            .map(|i| ElementId(i as u64 + 1))
            .collect())
    }

    fn find_element_in(&self, scope: ElementId, css: &str) -> Result<Option<ElementId>> {
        Ok(self.find_elements_in(scope, css)?.into_iter().next())
    }

    fn find_elements_in(&self, scope: ElementId, css: &str) -> Result<Vec<ElementId>> {
        self.record(format!("find_elements_in #{} {css}", scope.0));
        drop(self.element(scope)?);
        Ok(self
            .selector_indices(css)
            .into_iter()
            .filter(|i| self.is_within(*i, scope))
            .map(|i| ElementId(i as u64 + 1))
            .collect())
    }

    fn find_ancestor(&self, element: ElementId, css: &str) -> Result<Option<ElementId>> {
        drop(self.element(element)?);
        let mut current = self.elements.lock().unwrap()[(element.0 - 1) as usize].parent;
        let tags = self.tags.lock().unwrap();
        while let Some(id) = current {
            let index = (id.0 - 1) as usize;
            if tags
                .get(&index)
                .is_some_and(|list| list.iter().any(|t| t == css))
            {
                return Ok(Some(id));
            }
            current = self.elements.lock().unwrap()[index].parent;
        }
        Ok(None)
    }

    fn click(&self, element: ElementId) -> Result<()> {
        {
            let mut elements = self.element(element)?;
            let target = &mut elements[(element.0 - 1) as usize];
            if let Some(text) = target.attributes.remove("data-click-text") {
                target.text = text;
            }
        }
        self.record(format!("click #{}", element.0));
        Ok(())
    }

    fn send_keys(&self, element: ElementId, text: &str) -> Result<()> {
        let mut guard = self.element(element)?;
        // 句柄与下标一一对应：ElementId(n) ↔ elements[n-1]
        let target = &mut guard[(element.0 - 1) as usize];
        target.typed.push_str(text);
        target
            .properties
            .insert("value".to_owned(), Value::String(target.typed.clone()));
        drop(guard);
        self.record(format!("send_keys #{} {text}", element.0));
        Ok(())
    }

    fn upload_file(&self, element: ElementId, path: &Path) -> Result<()> {
        let mut guard = self.element(element)?;
        let target = &mut guard[(element.0 - 1) as usize];
        let files = target
            .properties
            .entry("files".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(files) = files {
            files.push(Value::String(path.to_string_lossy().into_owned()));
        }
        drop(guard);
        self.record(format!("upload_file #{} {}", element.0, path.display()));
        Ok(())
    }

    fn clear(&self, element: ElementId) -> Result<()> {
        let mut guard = self.element(element)?;
        let target = &mut guard[(element.0 - 1) as usize];
        target.typed.clear();
        target
            .properties
            .insert("value".to_owned(), Value::String(String::new()));
        drop(guard);
        self.record(format!("clear #{}", element.0));
        Ok(())
    }

    fn attribute(&self, element: ElementId, name: &str) -> Result<Option<String>> {
        let guard = self.element(element)?;
        Ok(guard[(element.0 - 1) as usize]
            .attributes
            .get(name)
            .cloned())
    }

    fn property(&self, element: ElementId, name: &str) -> Result<Option<Value>> {
        let guard = self.element(element)?;
        Ok(guard[(element.0 - 1) as usize]
            .properties
            .get(name)
            .cloned())
    }

    fn is_displayed(&self, element: ElementId) -> Result<bool> {
        let guard = self.element(element)?;
        Ok(guard[(element.0 - 1) as usize].displayed)
    }

    fn is_selected(&self, element: ElementId) -> Result<bool> {
        let guard = self.element(element)?;
        Ok(guard[(element.0 - 1) as usize].selected)
    }

    fn is_enabled(&self, element: ElementId) -> Result<bool> {
        let guard = self.element(element)?;
        Ok(guard[(element.0 - 1) as usize].enabled)
    }

    fn tag_name(&self, element: ElementId) -> Result<String> {
        let guard = self.element(element)?;
        Ok(guard[(element.0 - 1) as usize].tag.to_ascii_lowercase())
    }

    fn text(&self, element: ElementId) -> Result<String> {
        let guard = self.element(element)?;
        Ok(guard[(element.0 - 1) as usize].text.clone())
    }

    fn rect(&self, element: ElementId) -> Result<Rect> {
        let guard = self.element(element)?;
        Ok(guard[(element.0 - 1) as usize].rect)
    }

    fn parent(&self, element: ElementId) -> Result<Option<ElementId>> {
        let guard = self.element(element)?;
        Ok(guard[(element.0 - 1) as usize].parent)
    }

    fn switch_to_frame(&self, frame: Frame) -> Result<()> {
        self.record(format!("switch_to_frame {frame:?}"));
        self.frames.lock().unwrap().push(frame);
        Ok(())
    }

    fn switch_to_default_content(&self) -> Result<()> {
        self.record("switch_to_default_content".to_owned());
        self.frames.lock().unwrap().clear();
        Ok(())
    }

    fn window_handles(&self) -> Result<Vec<String>> {
        Ok(self.windows.lock().unwrap().clone())
    }

    fn switch_to_window(&self, handle: &str) -> Result<()> {
        let windows = self.windows.lock().unwrap();
        if !windows.iter().any(|h| h == handle) {
            return Err(DriverError::other(format!("窗口不存在: {handle}")));
        }
        drop(windows);
        *self.current_window.lock().unwrap() = handle.to_owned();
        self.record(format!("switch_to_window {handle}"));
        Ok(())
    }

    fn current_window_handle(&self) -> Result<String> {
        Ok(self.current_window.lock().unwrap().clone())
    }

    fn close_window(&self) -> Result<()> {
        let handle = self.current_window.lock().unwrap().clone();
        let mut windows = self.windows.lock().unwrap();
        windows.retain(|h| *h != handle);
        if let Some(first) = windows.first() {
            *self.current_window.lock().unwrap() = first.clone();
        }
        self.record(format!("close_window {handle}"));
        Ok(())
    }

    fn alert_text(&self) -> Result<Option<String>> {
        Ok(self.alert.lock().unwrap().clone())
    }

    fn accept_alert(&self) -> Result<()> {
        let mut alert = self.alert.lock().unwrap();
        if alert.take().is_none() {
            return Err(DriverError::NoAlert);
        }
        self.record("accept_alert".to_owned());
        Ok(())
    }

    fn dismiss_alert(&self) -> Result<()> {
        let mut alert = self.alert.lock().unwrap();
        if alert.take().is_none() {
            return Err(DriverError::NoAlert);
        }
        self.record("dismiss_alert".to_owned());
        Ok(())
    }

    fn cookie_value(&self, name: &str) -> Result<Option<String>> {
        Ok(self.cookies.lock().unwrap().get(name).cloned())
    }

    fn set_page_load_timeout(&self, timeout: Duration) {
        *self.page_load_timeout.lock().unwrap() = timeout;
    }

    fn set_script_timeout(&self, timeout: Duration) {
        *self.script_timeout.lock().unwrap() = timeout;
    }

    fn quit(&self) {
        *self.quit_called.lock().unwrap() = true;
        self.record("quit".to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elements_are_addressable_by_selector_and_handle() {
        let driver = FakeDriver::new();
        let id = driver.add_element(
            "input.answer",
            FakeElement::new("input", "").attr("placeholder", "答案"),
        );
        assert_eq!(driver.find_element("input.answer").unwrap(), Some(id));
        assert_eq!(driver.find_element("missing").unwrap(), None);
        driver.send_keys(id, "hello").unwrap();
        assert_eq!(
            driver.attribute(id, "placeholder").unwrap().as_deref(),
            Some("答案")
        );
        assert_eq!(driver.element(id).unwrap()[0].typed, "hello");
        assert_eq!(driver.tag_name(id).unwrap(), "input");
        assert_eq!(driver.is_displayed(id).unwrap(), true);
    }

    #[test]
    fn file_uploads_are_recorded_on_the_input_element() {
        let driver = FakeDriver::new();
        let input = driver.add_element("input[type=file]", FakeElement::new("input", ""));
        let path = Path::new("answer.pdf");

        driver.upload_file(input, path).unwrap();

        assert_eq!(
            driver.property(input, "files").unwrap(),
            Some(json!(["answer.pdf"]))
        );
        assert!(driver
            .call_log()
            .iter()
            .any(|call| call == "upload_file #1 answer.pdf"));
    }

    #[test]
    fn stale_handle_is_reported() {
        let driver = FakeDriver::new();
        assert!(matches!(
            driver.click(ElementId(7)),
            Err(DriverError::Stale)
        ));
        assert!(matches!(
            driver.click(ElementId::NONE),
            Err(DriverError::Stale)
        ));
    }

    #[test]
    fn scripts_are_dispatched_to_handler() {
        let mut driver = FakeDriver::new();
        driver.on_script(|script, _args| {
            if script.contains("return 1 + 1") {
                Ok(ScriptValue::Json(json!(2)))
            } else {
                Ok(ScriptValue::Null)
            }
        });
        assert_eq!(
            driver
                .execute_script("return 1 + 1;", &[])
                .unwrap()
                .as_i64(),
            Some(2)
        );
        assert_eq!(
            driver.execute_script("void", &[]).unwrap(),
            ScriptValue::Null
        );
        assert!(driver
            .call_log()
            .iter()
            .any(|c| c == "script return 1 + 1;"));
    }

    #[test]
    fn without_handler_script_is_an_error() {
        let driver = FakeDriver::new();
        assert!(matches!(
            driver.execute_script("x", &[]),
            Err(DriverError::Script(_))
        ));
    }

    #[test]
    fn scoped_lookup_and_ancestor_search() {
        let driver = FakeDriver::new();
        let body = driver.add_element("body", FakeElement::new("body", ""));
        let reply = driver.add_child(
            body,
            ".question-common-abs-reply",
            FakeElement::new("div", "reply"),
        );
        let input = driver.add_child(
            reply,
            ".question-inputbox input",
            FakeElement::new("input", ""),
        );
        driver.add_element(
            ".question-inputbox input",
            FakeElement::new("input", "elsewhere"),
        );
        assert_eq!(
            driver
                .find_element_in(reply, ".question-inputbox input")
                .unwrap(),
            Some(input)
        );
        assert_eq!(
            driver
                .find_elements_in(body, ".question-inputbox input")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            driver
                .find_elements_in(input, ".question-common-abs-reply")
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            driver
                .find_ancestor(input, ".question-common-abs-reply")
                .unwrap(),
            Some(reply)
        );
        assert_eq!(
            driver
                .find_ancestor(reply, ".question-common-abs-reply")
                .unwrap(),
            None
        );
        assert_eq!(driver.parent(input).unwrap(), Some(reply));
    }

    #[test]
    fn windows_and_alerts_follow_webdriver_semantics() {
        let driver = FakeDriver::new();
        assert_eq!(driver.window_handles().unwrap(), vec!["window-0"]);
        driver.windows.lock().unwrap().push("window-1".to_owned());
        driver.switch_to_window("window-1").unwrap();
        assert_eq!(driver.current_window_handle().unwrap(), "window-1");
        assert!(driver.switch_to_window("nope").is_err());
        assert!(matches!(driver.accept_alert(), Err(DriverError::NoAlert)));
        driver.open_alert("确定提交？");
        assert_eq!(driver.alert_text().unwrap().as_deref(), Some("确定提交？"));
        driver.accept_alert().unwrap();
        assert_eq!(driver.alert_text().unwrap(), None);
        driver.close_window().unwrap();
        assert_eq!(driver.current_window_handle().unwrap(), "window-0");
        driver.quit();
        assert!(*driver.quit_called.lock().unwrap());
    }

    #[test]
    fn frames_and_cookies_are_tracked() {
        let driver = FakeDriver::new();
        driver.switch_to_frame(Frame::Index(0)).unwrap();
        driver.switch_to_default_content().unwrap();
        assert!(driver.frames.lock().unwrap().is_empty());
        driver.set_cookie("jwt", "abc");
        assert_eq!(driver.cookie_value("jwt").unwrap().as_deref(), Some("abc"));
        assert_eq!(driver.cookie_value("none").unwrap(), None);
    }
}
