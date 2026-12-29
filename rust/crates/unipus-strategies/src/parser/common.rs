//! 页面题目解析的常量与共享辅助函数（规格 §2）。
//!
//! 对应 Python 版 UnipusAI_Helper.py 的选择器常量、录音按钮查找、已选状态判定、
//! 可见性判定等。所有 DOM 查询失败一律按"空结果"处理，与原版 try/except 吞异常一致。

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;
use tracing::debug;
use unipus_browser::{
    Driver, DriverError, DriverResult, ElementId as WebEl, ScriptArg, ScriptValue,
};
use unipus_core::model::ElementId as CoreEl;
use unipus_core::speaking::parse_recording_limit_seconds;

use super::scripts::{
    fill_dropdown_trigger_js, COMPUTED_DISPLAY_JS, ELEMENT_VISIBLE_JS, RECORDING_TIMER_JS,
};
use super::ParseContext;

/// 词汇跟读容器。
pub const VOCAB_READ_ALOUD_SELECTOR: &str = ".vocabulary-wrapper";
/// 主录音按钮选择器。
pub const RECORD_BUTTON_SELECTOR: &str = ".record-icon.button-record";
/// 录音按钮兜底选择器（按顺序尝试）。
pub const RECORD_BUTTON_FALLBACKS: [&str; 5] = [
    ".button-record",
    ".oral-record-btn",
    ".record-btn",
    ".record-button",
    r#"[class*="record"][class*="btn"]"#,
];
/// 下拉选择占位文案。
pub const CLOZE_DROPDOWN_PLACEHOLDER: &str = "点击选择";
/// 下拉触发器选择器（单个 CSS 选择器列表）。
pub const DROPDOWN_TRIGGER_SELECTOR: &str =
    ".scoop-select-wrapper, .ant-select, .ant-select-selector, .ant-dropdown-trigger, [role=\"combobox\"], select";
/// XPath ./ancestor::span[contains(@class, "fe-scoop")][1] 的 CSS 等价。
pub const SCOOP_SPAN_SELECTOR: &str = "span.fe-scoop";
/// 判断容器是否带作答控件的选择器列表（Python ANSWER_WIDGET_SELECTORS，顺序一致）。
pub const ANSWER_WIDGET_SELECTORS: [&str; 22] = [
    ".question-common-abs-choice",
    ".option-wrapper .option",
    ".option-wrap",
    ".banked-options",
    ".fe-scoop",
    ".question-common-abs-scoop",
    ".comp-abs-input input",
    ".question-inputbox",
    ".question-common-abs-reply",
    ".question-common-abs-textmatch .input-wrapper",
    ".record-icon.button-record",
    ".button-record",
    ".p-oral-personal-state-flow-wrapper .button-start",
    ".blank-item",
    r#"[class*="cloze"]"#,
    r#"[class*="fill-blank"]"#,
    r#"input[type="text"]"#,
    r#"input[type="radio"]"#,
    r#"input[type="checkbox"]"#,
    "textarea",
    "select",
    r#"[contenteditable="true"]"#,
];

/// 录音按钮选择器：主选择器 + 兜底，共 6 个。
pub fn record_button_selectors() -> [&'static str; 6] {
    let [a, b, c, d, e] = RECORD_BUTTON_FALLBACKS;
    [RECORD_BUTTON_SELECTOR, a, b, c, d, e]
}

/// ANSWER_WIDGET_SELECTORS 用 ", " 连接成一个选择器。
pub fn answer_widget_selector() -> String {
    ANSWER_WIDGET_SELECTORS.join(", ")
}

static CAMEL_BOUNDARY_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"([a-z0-9])([A-Z])").expect("常量正则必须合法"));
static MULTIPLE_CHOICE_TRUE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b(?:choose|select)\s+(?:the\s+)?true\s+statements\b|\bwhich\s+statements\s+are\s+true\b")
        .expect("常量正则必须合法")
});
static MULTIPLE_CHOICE_COUNT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
                        r"(?i)多选|\b(?:choose|select|check|tick|mark)\s+(?:all|two|three|four|five|six|seven|eight|nine|ten|[2-9]|multiple|more than one)\b",
                    )
                    .expect("常量正则必须合法")
});
static SELECTED_NEGATED_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!(
        r"(?i)(?:^|[\s_-])(?:unselected|deselected|unselect|not[\s_-]?selected|",
        r"non[\s_-]?selected|inactive|non[\s_-]?active|not[\s_-]?active|",
        r"unchecked|selectable|noselect|deselect|not[\s_-]?select)(?:$|[\s_-])"
    ))
    .expect("常量正则必须合法")
});
static SELECTED_STRICT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!(
        r"(?i)(?:^|[\s_-])(?:selected|is[\s_-]?selected|checked|is[\s_-]?checked)(?:$|[\s_-])"
    ))
    .expect("常量正则必须合法")
});
static SELECTED_ACTIVE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)(?:^|[\s_-])active(?:$|[\s_-])").expect("常量正则必须合法"));
static SELECTED_SELE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)(?:^|[\s_-])sele(?:$|[\s_-])").expect("常量正则必须合法"));
static SELECTED_SELECT_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)(?:^|[\s_-])select(?:$|[\s_-])").expect("常量正则必须合法"));
static SELECT_WIDGET_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:^|[\s_-])(?:ant|el|mui|rc|scoop|dropdown|wrapper|selector|menu|trigger|box|input|control|container|list)(?:$|[\s_-])")
        .expect("常量正则必须合法")
});

/// 把折叠空白（Python re.sub(r'\s+', ' ', s)）。
pub fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    out
}

/// 取文本末尾 n 个字符（Python text[-n:]）。
pub fn tail_chars(text: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= n {
        return text.to_owned();
    }
    text.chars().skip(count - n).collect()
}

/// 取文本开头 n 个字符（Python text[:n]）。
pub fn head_chars(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// 百分号解码（Python urllib.parse.unquote，UTF-8，非法序列按替换字符处理）。
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 按 class 属性判断选项是否已选中（Python _is_selected_css_classes，仅 NEGATED 跳过 / STRICT 命中生效）。
pub fn is_selected_css_classes(classes: &str) -> bool {
    is_selected_css_classes_with(classes, false, false, false)
}

/// 支持新版 ipublish 的 active / sele / select 选中状态提示。
pub fn is_selected_css_classes_with(
    classes: &str,
    include_active: bool,
    include_sele_token: bool,
    include_select_token: bool,
) -> bool {
    let raw = classes.trim();
    if raw.is_empty() {
        return false;
    }
    for token in raw.split_whitespace() {
        let parts = CAMEL_BOUNDARY_RE
            .replace_all(token, "$1 $2")
            .replace("__", " ")
            .to_lowercase();
        if SELECTED_NEGATED_RE.is_match(&parts) {
            continue;
        }
        if SELECTED_STRICT_RE.is_match(&parts) {
            return true;
        }
        if include_active && SELECTED_ACTIVE_RE.is_match(&parts) {
            return true;
        }
        if include_sele_token && SELECTED_SELE_RE.is_match(&parts) {
            return true;
        }
        if (include_select_token || include_sele_token)
            && SELECTED_SELECT_RE.is_match(&parts)
            && !SELECT_WIDGET_RE.is_match(&parts)
        {
            let semantic = token.split("__").next().unwrap_or(token);
            let semantic_lower = CAMEL_BOUNDARY_RE
                .replace_all(semantic, "$1 $2")
                .to_ascii_lowercase();
            let semantic_parts: Vec<_> = semantic_lower
                .split(['-', '_', ' '])
                .filter(|part| !part.is_empty())
                .collect();
            if semantic_parts.last() == Some(&"select") {
                return true;
            }
        }
    }
    false
}

/// 纯函数版 _is_multiple_choice 的指令判定：instructions = directions + 各 .ques-title 文本。
pub fn is_multiple_choice_instructions(instructions: &str) -> bool {
    MULTIPLE_CHOICE_TRUE_RE.is_match(instructions)
        || MULTIPLE_CHOICE_COUNT_RE.is_match(instructions)
}

/// 纯函数版 _is_multiple_choice：类名 / 复选框控件 / 指令文本三条规则任一命中即多选。
pub fn is_multiple_choice_from(
    class_name: &str,
    has_checkbox_widgets: bool,
    instructions: &str,
) -> bool {
    let class_lower = class_name.to_lowercase();
    if class_lower.contains("multiplechoice") || class_lower.contains("multiple-choice") {
        return true;
    }
    if has_checkbox_widgets {
        return true;
    }
    is_multiple_choice_instructions(instructions)
}

// ---------- 驱动查询辅助（失败一律视为空） ----------

/// 容器内（或全页）查找全部元素；出错视为空。
pub fn find_all(driver: &dyn Driver, scope: Option<WebEl>, css: &str) -> Vec<WebEl> {
    let found = match scope {
        Some(scope) => driver.find_elements_in(scope, css),
        None => driver.find_elements(css),
    };
    match found {
        Ok(items) => items,
        Err(err) => {
            debug!(selector = css, error = %err, "查找元素失败，按空结果处理");
            Vec::new()
        }
    }
}

/// 容器内（或全页）查找首个元素。
pub fn find_first(driver: &dyn Driver, scope: Option<WebEl>, css: &str) -> Option<WebEl> {
    let found = match scope {
        Some(scope) => driver.find_element_in(scope, css),
        None => driver.find_element(css),
    };
    match found {
        Ok(item) => item,
        Err(err) => {
            debug!(selector = css, error = %err, "查找元素失败，按空结果处理");
            None
        }
    }
}

/// 容器内（或全页）是否存在匹配元素（不要求可见）。
pub fn has_any(driver: &dyn Driver, scope: Option<WebEl>, css: &str) -> bool {
    !find_all(driver, scope, css).is_empty()
}

/// 元素可见文本（innerText 语义）；出错视为空串。
pub fn text_of(driver: &dyn Driver, element: WebEl) -> String {
    driver.text(element).unwrap_or_default()
}

/// 元素属性；出错或缺属性视为空串。
pub fn attr_of(driver: &dyn Driver, element: WebEl, name: &str) -> String {
    driver
        .attribute(element, name)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// 元素是否显示；出错视为不显示。
pub fn displayed_of(driver: &dyn Driver, element: WebEl) -> bool {
    driver.is_displayed(element).unwrap_or(false)
}

/// 最近的匹配 CSS 的祖先。
pub fn ancestor_of(driver: &dyn Driver, element: WebEl, css: &str) -> Option<WebEl> {
    driver.find_ancestor(element, css).unwrap_or(None)
}

/// 父元素。
pub fn parent_of(driver: &dyn Driver, element: WebEl) -> Option<WebEl> {
    driver.parent(element).unwrap_or(None)
}

/// 是否 a 是 b 的祖先（含 b 自身）。
pub fn is_ancestor_or_self(driver: &dyn Driver, ancestor: WebEl, element: WebEl) -> bool {
    let mut current = Some(element);
    while let Some(cur) = current {
        if cur == ancestor {
            return true;
        }
        current = parent_of(driver, cur);
    }
    false
}

/// 依次尝试选择器，返回首个能找到元素的元素文本（strip 后）；都找不到返回空串。
pub fn first_element_text(driver: &dyn Driver, selectors: &[&str], scope: Option<WebEl>) -> String {
    for selector in selectors {
        if let Some(el) = find_first(driver, scope, selector) {
            return text_of(driver, el).trim().to_owned();
        }
    }
    String::new()
}

/// 依次尝试选择器，返回首个非空（strip 后）的元素文本。
pub fn first_non_empty_text(
    driver: &dyn Driver,
    selectors: &[&str],
    scope: Option<WebEl>,
) -> String {
    for selector in selectors {
        if let Some(el) = find_first(driver, scope, selector) {
            let value = text_of(driver, el);
            let text = value.trim();
            if !text.is_empty() {
                return text.to_owned();
            }
        }
    }
    String::new()
}

/// 录音按钮查找（Python find_record_buttons）：按选择器顺序，取可见且宽高均 ≤180 的按钮，
/// 首个有可用按钮的选择器返回其全部可用按钮。
pub fn find_record_buttons(driver: &dyn Driver, scope: Option<WebEl>) -> Vec<WebEl> {
    for selector in record_button_selectors() {
        let mut usable = Vec::new();
        for button in find_all(driver, scope, selector) {
            if !displayed_of(driver, button) {
                continue;
            }
            match driver.rect(button) {
                Ok(rect) if rect.width <= 180.0 && rect.height <= 180.0 => usable.push(button),
                _ => continue,
            }
        }
        if !usable.is_empty() {
            return usable;
        }
    }
    Vec::new()
}

/// 下拉触发器查找（Python find_dropdown_triggers）：失败视为空。
pub fn find_dropdown_triggers(driver: &dyn Driver, root: WebEl) -> Vec<WebEl> {
    let js = fill_dropdown_trigger_js(DROPDOWN_TRIGGER_SELECTOR, CLOZE_DROPDOWN_PLACEHOLDER);
    match driver.execute_script(&js, &[ScriptArg::Element(root)]) {
        Ok(value) => value.into_element_list(),
        Err(err) => {
            debug!(error = %err, "下拉触发器脚本失败，按空结果处理");
            Vec::new()
        }
    }
}

/// 是否存在可见下拉触发器（Python has_visible_dropdown）。
pub fn has_visible_dropdown(driver: &dyn Driver, root: WebEl) -> bool {
    !find_dropdown_triggers(driver, root).is_empty()
}

/// 元素可见性（Python _is_element_visible）：is_displayed 假 → False；脚本返回 null → True；脚本异常 → True。
pub fn is_element_visible(driver: &dyn Driver, element: WebEl) -> bool {
    if !displayed_of(driver, element) {
        return false;
    }
    match driver.execute_script(ELEMENT_VISIBLE_JS, &[ScriptArg::Element(element)]) {
        Ok(ScriptValue::Null) => true,
        Ok(value) => value.truthy(),
        Err(err) => {
            debug!(error = %err, "可见性脚本失败，按可见处理");
            true
        }
    }
}

/// 元素"真正可见"（Python _is_really_visible）：自身 is_displayed 为真，且向上三代祖先的 computed display 均非 none。
/// 元素失效（Stale）时向上传播，由 parse_all 重试。
pub fn is_really_visible(driver: &dyn Driver, element: WebEl) -> DriverResult<bool> {
    if !displayed_of(driver, element) {
        return Ok(false);
    }
    let mut current = element;
    for _ in 0..3 {
        let parent = match driver.parent(current) {
            Ok(parent) => parent,
            Err(DriverError::Stale) => return Err(DriverError::Stale),
            Err(_) => break,
        };
        match parent {
            Some(parent) => current = parent,
            None => break,
        }
        match driver.execute_script(COMPUTED_DISPLAY_JS, &[ScriptArg::Element(current)]) {
            Ok(value) => {
                if value.as_str() == Some("none") {
                    return Ok(false);
                }
            }
            Err(DriverError::Stale) => return Err(DriverError::Stale),
            Err(_) => break,
        }
    }
    Ok(true)
}

/// 录音限时（Python recording_limit_for_element）：读取页面倒计时文本并解析 Directions 中的秒数。
pub fn recording_limit_for_element(
    driver: &dyn Driver,
    root: WebEl,
    directions: &str,
) -> Option<f64> {
    let timer_text = match driver.execute_script(RECORDING_TIMER_JS, &[ScriptArg::Element(root)]) {
        Ok(value) => value.as_str().unwrap_or_default().to_owned(),
        Err(_) => String::new(),
    };
    parse_recording_limit_seconds(directions, &timer_text)
}

/// 容器内是否存在显示中的作答控件（Python _has_answer_widgets）。
pub fn has_answer_widgets(driver: &dyn Driver, container: WebEl) -> bool {
    let selector = answer_widget_selector();
    find_all(driver, Some(container), &selector)
        .into_iter()
        .any(|widget| displayed_of(driver, widget))
}

/// 脚本返回的 JSON 对象字段，按字符串读取。
pub fn json_string(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// 脚本返回的 JSON 数组转字符串列表（非字符串项按空串跳过）。
pub fn json_string_list(value: &Value, key: &str) -> Vec<String> {
    match value.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(|s| s.trim().to_owned()))
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

/// 脚本返回的 JSON 数值字段（缺失/非数值 → 0.0）。
pub fn json_f64(value: &Value, key: &str) -> f64 {
    value.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// 脚本返回的 JSON 整数字段（缺失/非整数 → 0）。
pub fn json_i64(value: &Value, key: &str) -> i64 {
    match value.get(key) {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        _ => 0,
    }
}

/// 浏览器元素句柄 → 模型元素句柄。
pub fn to_core(element: Option<WebEl>) -> Option<CoreEl> {
    element.map(CoreEl::from)
}

impl<'a> ParseContext<'a> {
    /// 容器内查找全部元素（不要求可见）。
    pub fn find_all(&self, css: &str) -> Vec<WebEl> {
        find_all(self.driver, Some(self.container), css)
    }

    /// 容器内查找首个元素。
    pub fn find_first(&self, css: &str) -> Option<WebEl> {
        find_first(self.driver, Some(self.container), css)
    }

    /// 容器内是否存在匹配元素（不要求可见）。
    pub fn has(&self, css: &str) -> bool {
        !self.find_all(css).is_empty()
    }

    /// 元素可见文本（innerText 语义）；出错视为空串。
    pub fn text(&self, element: WebEl) -> String {
        text_of(self.driver, element)
    }

    /// 容器可见文本。
    pub fn container_text(&self) -> String {
        self.text(self.container)
    }

    /// 元素属性。
    pub fn attr(&self, element: WebEl, name: &str) -> String {
        attr_of(self.driver, element, name)
    }

    /// 元素是否显示。
    pub fn displayed(&self, element: WebEl) -> bool {
        displayed_of(self.driver, element)
    }

    /// 最近的匹配 CSS 的祖先。
    pub fn ancestor(&self, element: WebEl, css: &str) -> Option<WebEl> {
        ancestor_of(self.driver, element, css)
    }

    /// 父元素。
    pub fn parent(&self, element: WebEl) -> Option<WebEl> {
        parent_of(self.driver, element)
    }

    /// 执行脚本，返回 JSON；失败视为 None。
    pub fn script_json(&self, js: &str, args: &[ScriptArg]) -> Option<Value> {
        match self.driver.execute_script(js, args) {
            Ok(value) => Some(value.into_json()),
            Err(err) => {
                debug!(error = %err, "脚本执行失败，按空结果处理");
                None
            }
        }
    }

    /// 执行脚本，返回元素列表；失败视为空。
    pub fn script_elements(&self, js: &str, args: &[ScriptArg]) -> Vec<WebEl> {
        match self.driver.execute_script(js, args) {
            Ok(value) => value.into_element_list(),
            Err(err) => {
                debug!(error = %err, "脚本执行失败，按空结果处理");
                Vec::new()
            }
        }
    }

    /// 元素可见性（Python _is_element_visible）。
    pub fn is_element_visible(&self, element: WebEl) -> bool {
        is_element_visible(self.driver, element)
    }

    /// 录音按钮查找：scope 为 None 时在全页查找。
    pub fn find_record_buttons(&self, scope: Option<WebEl>) -> Vec<WebEl> {
        find_record_buttons(self.driver, scope)
    }

    /// 下拉触发器查找。
    pub fn find_dropdown_triggers(&self, root: WebEl) -> Vec<WebEl> {
        find_dropdown_triggers(self.driver, root)
    }

    /// 是否存在可见下拉触发器。
    pub fn has_visible_dropdown(&self, root: WebEl) -> bool {
        has_visible_dropdown(self.driver, root)
    }

    /// 录音限时（Python recording_limit_for_element）。
    pub fn recording_limit_for_element(&self, root: WebEl, directions: &str) -> Option<f64> {
        recording_limit_for_element(self.driver, root, directions)
    }

    /// 多选题判定（Python _is_multiple_choice）：类名 / 复选框控件 / Directions 与题干指令。
    pub fn is_multiple_choice(&self, directions: &str) -> bool {
        let class_name = self.attr(self.container, "class").to_lowercase();
        if class_name.contains("multiplechoice") || class_name.contains("multiple-choice") {
            return true;
        }
        let checkbox =
            self.has(r#"input[type="checkbox"], [role="checkbox"], .multipleChoice, [class*="MultipleChoice"], [class*="multiple-choice"]"#);
        if checkbox {
            return true;
        }
        let mut parts = vec![directions.to_owned()];
        parts.extend(
            self.find_all(".ques-title")
                .into_iter()
                .map(|el| self.text(el)),
        );
        is_multiple_choice_instructions(&parts.join(" "))
    }

    /// 依次尝试选择器，返回首个找到的元素文本（strip 后）。
    pub fn first_element_text(&self, selectors: &[&str]) -> String {
        first_element_text(self.driver, selectors, Some(self.container))
    }

    /// 依次尝试选择器，返回首个非空元素文本（strip 后）。
    pub fn first_non_empty_text(&self, selectors: &[&str]) -> String {
        first_non_empty_text(self.driver, selectors, Some(self.container))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_classes_follow_python_rules() {
        assert!(is_selected_css_classes("option selected"));
        assert!(is_selected_css_classes("is-selected"));
        assert!(is_selected_css_classes("isChecked"));
        assert!(!is_selected_css_classes("option unselected"));
        assert!(!is_selected_css_classes("option"));
        assert!(!is_selected_css_classes(""));
        assert!(is_selected_css_classes("option__selected"));
        assert!(is_selected_css_classes_with(
            "option sele-active",
            true,
            true,
            false
        ));
        assert!(is_selected_css_classes_with(
            "answer_select",
            false,
            false,
            true
        ));
        assert!(is_selected_css_classes_with(
            "answer-active",
            true,
            false,
            false
        ));
        assert!(is_selected_css_classes_with(
            "answer-sele",
            false,
            true,
            false
        ));
        assert!(is_selected_css_classes_with(
            "answer-select",
            false,
            false,
            true
        ));
        assert!(!is_selected_css_classes_with(
            "select-wrapper",
            false,
            false,
            true
        ));
        assert!(!is_selected_css_classes_with(
            "option-inactive",
            true,
            true,
            true
        ));
        assert!(!is_selected_css_classes_with(
            "option-not-active",
            true,
            true,
            true
        ));
        assert!(!is_selected_css_classes_with(
            "option-not-select",
            false,
            false,
            true
        ));
        assert!(!is_selected_css_classes_with(
            "option-deselect",
            false,
            false,
            true
        ));
        assert!(!is_selected_css_classes_with(
            "answer-selectable",
            false,
            false,
            true
        ));
        assert!(!is_selected_css_classes_with(
            "selectTrigger",
            false,
            false,
            true
        ));
        assert!(!is_selected_css_classes_with(
            "unselected",
            false,
            true,
            true
        ));
    }

    #[test]
    fn multiple_choice_rules() {
        assert!(is_multiple_choice_from(
            "question MultipleChoice--item",
            false,
            ""
        ));
        assert!(is_multiple_choice_from("x", true, ""));
        assert!(is_multiple_choice_from(
            "x",
            false,
            "Choose the true statements."
        ));
        assert!(is_multiple_choice_from("x", false, "多选：选出正确项"));
        assert!(is_multiple_choice_from("x", false, "Choose TWO answers"));
        assert!(!is_multiple_choice_from(
            "x",
            false,
            "Choose the best answer."
        ));
    }

    #[test]
    fn text_helpers() {
        assert_eq!(collapse_spaces(" a \n b\t\tc "), " a b c ");
        assert_eq!(tail_chars("abcdef", 3), "def");
        assert_eq!(tail_chars("ab", 5), "ab");
        assert_eq!(head_chars("abcdef", 2), "ab");
        assert_eq!(percent_decode("%E5%90%8D%E8%AF%8D"), "名词");
        assert_eq!(percent_decode("a%2Bb"), "a+b");
        assert_eq!(percent_decode("100%"), "100%");
    }
}
