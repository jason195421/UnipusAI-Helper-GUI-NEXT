//! 新版 ipublish 播放器的 iframe 上下文、任务范围和题组解析。
//!
//! 题组数据继续使用 `unipus-core::Question`，这样答案提示词和大部分常规填写逻辑
//! 可以与旧版页面共用。题组范围由 Lexical 锚点限定，避免处理章节中的相邻任务。

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde_json::{json, Value};
use unipus_browser::{Driver, ElementId, Frame, ScriptValue};
use unipus_core::model::{
    ElementId as CoreElementId, LinkItem, Question, QuestionOption, QuestionType, RecordItem,
    SpeakingIntent,
};
use unipus_core::speaking::{infer_speaking_intent, parse_recording_limit_seconds};

use crate::executor::{parse as answer_parse, AnswerExecutor};
use crate::stop::StopToken;
use crate::webdriver::Helper;

const FRAME_SELECTORS: &[&str] = &[
    "iframe#ipublish-pc-book-easy-iframe",
    "iframe[id*='ipublish'][id*='iframe']",
    "iframe[src*='ipub.unipus.cn']",
];
const GROUP_SELECTOR: &str = "[data-ipublish-question-group-type]";
const QUESTION_SELECTOR: &str = "[data-question-id]";
const SUBMIT_SELECTOR: &str = "[data-ipublish-event-type='question-submit']";
const SHELL_HOST_HINT: &str = "ucontent.unipus.cn";
const SHELL_PATH_HINT: &str = "publishpc_default";
const SUBMITTED_KEYWORDS: &[&str] = &["重新作答", "已提交", "查看答案", "已批改"];

/// 发布播放器 iframe 与发布页识别工具。
pub struct PublishPlayer;

impl PublishPlayer {
    /// 回到顶层文档，忽略浏览器已关闭等清理错误。
    pub fn reset(driver: &dyn Driver) {
        let _ = driver.switch_to_default_content();
    }

    /// 按 Python 的选择器顺序取首个发布播放器 iframe。
    pub fn find_frame(driver: &dyn Driver) -> Option<ElementId> {
        Self::reset(driver);
        for selector in FRAME_SELECTORS {
            if let Ok(elements) = driver.find_elements(selector) {
                if let Some(frame) = elements.into_iter().next() {
                    return Some(frame);
                }
            }
        }
        None
    }

    pub fn has_content_frame(driver: &dyn Driver) -> bool {
        Self::find_frame(driver).is_some()
    }

    /// 根据外层壳 URL 或 iframe 内题组/提交控件识别发布页。
    pub fn is_publish_page(driver: &dyn Driver) -> bool {
        if let Ok(url) = driver.current_url() {
            if url.contains(SHELL_HOST_HINT) && url.contains(SHELL_PATH_HINT) {
                return true;
            }
        }
        let Some(frame) = Self::find_frame(driver) else {
            return false;
        };
        if driver.switch_to_frame(Frame::Element(frame)).is_err() {
            Self::reset(driver);
            return false;
        }
        let found = [GROUP_SELECTOR, SUBMIT_SELECTOR]
            .iter()
            .any(|selector| driver.find_element(selector).ok().flatten().is_some());
        Self::reset(driver);
        found
    }

    /// 合并发布页按钮的可见文本并折叠空白。
    pub fn button_text(driver: &dyn Driver, element: ElementId) -> String {
        let text = element_text(driver, element, None);
        text.chars().filter(|ch| !ch.is_whitespace()).collect()
    }

    pub fn button_is_submitted(driver: &dyn Driver, element: ElementId) -> bool {
        let text = Self::button_text(driver, element);
        SUBMITTED_KEYWORDS.iter().any(|word| text.contains(word))
    }
}

/// 负责一次发布页 iframe 进入/退出的作用域。
///
/// `depth` 应属于对应的 Solver/浏览器会话。嵌套作用域会复用当前 iframe，不会再次
/// 切换 frame。Drop 会将最外层调用恢复到顶层文档。
pub struct PublishFrameContext<'a> {
    driver: &'a dyn Driver,
    depth: &'a AtomicU32,
    entered: bool,
    nested: bool,
    sleep: &'a dyn Fn(Duration),
}

impl<'a> PublishFrameContext<'a> {
    pub fn new(driver: &'a dyn Driver, depth: &'a AtomicU32) -> Self {
        Self::with_sleep(driver, depth, &std::thread::sleep)
    }

    pub fn with_sleep(
        driver: &'a dyn Driver,
        depth: &'a AtomicU32,
        sleep: &'a dyn Fn(Duration),
    ) -> Self {
        Self {
            driver,
            depth,
            entered: false,
            nested: false,
            sleep,
        }
    }

    pub fn entered(&self) -> bool {
        self.entered
    }

    /// 进入发布 iframe。对 iframe 内已存在的上下文调用时只增加深度。
    pub fn enter(&mut self) -> bool {
        if self.entered {
            return true;
        }
        let old_depth = self.depth.load(Ordering::Acquire);
        if old_depth > 0 && currently_in_iframe(self.driver) {
            self.depth.fetch_add(1, Ordering::AcqRel);
            self.nested = true;
            self.entered = true;
            return true;
        }
        if currently_in_iframe(self.driver) {
            self.depth.store(1, Ordering::Release);
            self.entered = true;
            return true;
        }
        self.depth.store(0, Ordering::Release);
        for attempt in 0..3 {
            let Some(frame) = PublishPlayer::find_frame(self.driver) else {
                return false;
            };
            if self.driver.switch_to_frame(Frame::Element(frame)).is_ok() {
                self.depth.store(1, Ordering::Release);
                self.entered = true;
                return true;
            }
            if attempt < 2 {
                (self.sleep)(Duration::from_millis(500));
            }
        }
        false
    }
}

impl Drop for PublishFrameContext<'_> {
    fn drop(&mut self) {
        let depth = self.depth.load(Ordering::Acquire);
        if self.nested {
            self.depth.store(depth.saturating_sub(1), Ordering::Release);
        } else if self.entered {
            let next = depth.saturating_sub(1);
            self.depth.store(next, Ordering::Release);
            if next == 0 {
                PublishPlayer::reset(self.driver);
            }
        } else if depth == 0 {
            PublishPlayer::reset(self.driver);
        }
    }
}

fn currently_in_iframe(driver: &dyn Driver) -> bool {
    driver
        .execute_script("return window !== window.top;", &[])
        .is_ok_and(|value| value.truthy())
}

/// 限定当前页面的发布题块范围。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PublishTaskScope {
    pub document_url: String,
    #[serde(default)]
    pub start_anchor: String,
    #[serde(default)]
    pub end_anchor: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub block_only: bool,
}

impl PublishTaskScope {
    /// 捕获当前视口内面积最大的题块，用于从当前页面启动的快速处理。
    pub fn capture_visible(driver: &dyn Driver) -> Result<Self> {
        let value = driver
            .execute_script(CAPTURE_VISIBLE_JS, &[])
            .context("无法定位当前可见题块")?
            .into_json();
        scope_from_json(value, "无法定位当前可见题块")
    }

    /// 根据当前 iframe hash 或显式锚点捕获章节/题块范围。
    pub fn capture(driver: &dyn Driver, anchor: &str) -> Result<Self> {
        let value = driver
            .execute_script(CAPTURE_SCOPE_JS, &[anchor.into()])
            .context("无法读取当前任务范围")?
            .into_json();
        scope_from_json(value, "无法读取当前任务范围")
    }

    /// 验证题组是否仍属于捕获的任务文档和边界。
    pub fn contains(&self, driver: &dyn Driver, group: ElementId) -> Result<bool> {
        let result = driver
            .execute_script(
                SELECT_GROUP_JS,
                &[
                    self.document_url.as_str().into(),
                    self.start_anchor.as_str().into(),
                    self.end_anchor.as_str().into(),
                    self.block_only.into(),
                    group.into(),
                ],
            )
            .context("验证发布题组范围失败")?;
        match result {
            ScriptValue::Null => bail!("当前任务文档或边界已变化，停止作答以免越界"),
            value => Ok(value.truthy()),
        }
    }

    pub fn select(
        &self,
        driver: &dyn Driver,
        groups: &[PublishQuestionGroup],
    ) -> Result<Vec<PublishQuestionGroup>> {
        let mut selected = Vec::new();
        for group in groups {
            if self.contains(driver, group.element)? {
                selected.push(group.clone());
            }
        }
        Ok(selected)
    }
}

fn scope_from_json(value: Value, fallback: &str) -> Result<PublishTaskScope> {
    if value.is_null() {
        bail!("{fallback}");
    }
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        bail!(
            "{}",
            if error.trim().is_empty() {
                fallback
            } else {
                error
            }
        );
    }
    serde_json::from_value(value).with_context(|| fallback.to_owned())
}

const CAPTURE_VISIBLE_JS: &str = r#"
    const selector = '[data-lexical-node-type="question-block"]';
    const blocks = [...document.querySelectorAll(selector + ', [data-ipublish-question-group-type]')]
        .filter(el => el.matches(selector) || !el.closest(selector));
    const candidates = blocks.map(el => {
        const r = el.getBoundingClientRect();
        let top = Math.max(0, r.top), bottom = Math.min(innerHeight, r.bottom);
        let left = Math.max(0, r.left), right = Math.min(innerWidth, r.right);
        for (let p = el.parentElement; p; p = p.parentElement) {
            const style = getComputedStyle(p), box = p.getBoundingClientRect();
            if (/auto|scroll|hidden|clip/.test(style.overflowY)) {
                top = Math.max(top, box.top); bottom = Math.min(bottom, box.bottom);
            }
            if (/auto|scroll|hidden|clip/.test(style.overflowX)) {
                left = Math.max(left, box.left); right = Math.min(right, box.right);
            }
        }
        const anchor = el.dataset.lexicalNodeAnchor || el.id;
        const visible = el.getClientRects().length && right > left && bottom > top;
        return {el, anchor, height: visible ? bottom - top : 0};
    }).filter(item => item.anchor && item.height > 0)
      .sort((a, b) => b.height - a.height);
    if (!candidates.length) return {error: '当前视口没有题目，请先滚动到需要处理的题块'};
    const {el, anchor} = candidates[0];
    const root = el.closest('.editor-content') || document.body;
    const headings = [...root.querySelectorAll('h1,h2,h3,h4,h5,h6')].filter(head =>
        !head.closest('[data-ipublish-question-group-type]') &&
        (head.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING));
    const heading = headings[headings.length - 1];
    return {document_url: location.href.split('#')[0], start_anchor: anchor,
            title: heading ? (heading.innerText || heading.textContent || '').trim() : '当前题块',
            block_only: true};
"#;

const CAPTURE_SCOPE_JS: &str = r##"
    const anchor = arguments[0] || decodeURIComponent(location.hash.slice(1));
    const url = location.href.split('#')[0];
    const find = id => document.getElementById(id) ||
        [...document.querySelectorAll('[data-lexical-node-anchor]')]
            .find(el => el.dataset.lexicalNodeAnchor === id);
    if (!anchor) {
        if (document.querySelector('[data-lexical-node-type="heading"], [data-marker-id*="#"]'))
            return {error: '没有当前任务锚点'};
        return {document_url: url};
    }
    const start = find(anchor);
    if (!start) return {error: '找不到当前任务正文锚点: ' + anchor};
    const title = (start.innerText || start.textContent || '').trim();
    if (!/^H[1-6]$/.test(start.tagName)) {
        if (start.matches('[data-lexical-node-type="question-block"], ' +
                          '[data-ipublish-question-group-type]'))
            return {document_url: url, start_anchor: anchor, title, block_only: true};
        return {error: '当前任务锚点不是可识别的章节标题或题块'};
    }
    const root = start.closest('.editor-content') || document.body;
    const rank = Number(start.tagName.slice(1));
    const end = [...root.querySelectorAll('h1,h2,h3,h4,h5,h6')].find(el =>
        !el.closest('[data-ipublish-question-group-type]') &&
        Number(el.tagName.slice(1)) <= rank &&
        (start.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING));
    const endAnchor = end && (end.dataset.lexicalNodeAnchor || end.id);
    if (end && !endAnchor) return {error: '下一任务标题缺少定位锚点'};
    return {document_url: url, start_anchor: anchor, end_anchor: endAnchor || '', title};
"##;

const SELECT_GROUP_JS: &str = r#"
    const [url, startId, endId, blockOnly, group] = arguments;
    const find = id => document.getElementById(id) ||
        [...document.querySelectorAll('[data-lexical-node-anchor]')]
            .find(el => el.dataset.lexicalNodeAnchor === id);
    if (location.href.split('#')[0] !== url) return null;
    const start = startId ? find(startId) : null;
    let end = endId ? find(endId) : null;
    if ((startId && !start) || (endId && !end)) return null;
    if (!end && start && !blockOnly && /^H[1-6]$/.test(start.tagName)) {
        const root = start.closest('.editor-content') || document.body;
        const rank = Number(start.tagName.slice(1));
        end = [...root.querySelectorAll('h1,h2,h3,h4,h5,h6')].find(el =>
            !el.closest('[data-ipublish-question-group-type]') &&
            Number(el.tagName.slice(1)) <= rank &&
            (start.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING)) || null;
    }
    if (end && !(start.compareDocumentPosition(end) & Node.DOCUMENT_POSITION_FOLLOWING))
        return null;
    if (!group.isConnected) return false;
    if (!start) return true;
    if (blockOnly) return start === group || start.contains(group);
    return (start === group || start.contains(group) ||
        !!(start.compareDocumentPosition(group) & Node.DOCUMENT_POSITION_FOLLOWING)) &&
        (!end || !!(group.compareDocumentPosition(end) & Node.DOCUMENT_POSITION_FOLLOWING));
"#;

/// 页面上一个 `data-ipublish-question-group-type` 题组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishQuestionGroup {
    pub element: ElementId,
    pub group_type: String,
    pub kind: String,
    pub visible: bool,
}

/// 新版 ipublish 题组解析器。
pub struct PublishQuestionParser<'a> {
    driver: &'a dyn Driver,
    pub unsupported: Vec<String>,
    pub passages: Vec<String>,
    pub missing_group_type_count: usize,
}

impl<'a> PublishQuestionParser<'a> {
    pub fn new(driver: &'a dyn Driver) -> Self {
        Self {
            driver,
            unsupported: Vec::new(),
            passages: Vec::new(),
            missing_group_type_count: 0,
        }
    }

    pub fn classify_group(group_type: &str) -> &'static str {
        match group_type.trim() {
            "single_choice_group"
            | "multiple_choice_group"
            | "multi_choice_group"
            | "evaluation_group" => "choice",
            "true_false_group" => "true_false",
            "fill_blanks_group" | "fill_blanks_choice_group" => "fill",
            "fill_blanks_dropdown_group" => "dropdown",
            "short_answer_group" | "translation_group" | "writing_group" => "text",
            "multi_media_upload_group" => "upload",
            "ai_oral_practice_group" => "ai_oral",
            "rich_text_read_group" | "discussion_group" => "skip",
            "text_match_group" => "link_match",
            "oral_personal_state_group" | "oral_sentence_scoop_group" | "vocabulary_group" => {
                "record"
            }
            "sequence_group" => "sorting",
            _ => "unknown",
        }
    }

    pub fn collect_groups(&mut self) -> Vec<PublishQuestionGroup> {
        let elements = self
            .driver
            .find_elements(GROUP_SELECTOR)
            .unwrap_or_default();
        let mut groups = Vec::new();
        self.missing_group_type_count = 0;
        for element in elements {
            let group_type = self
                .driver
                .attribute(element, "data-ipublish-question-group-type")
                .ok()
                .flatten()
                .unwrap_or_default()
                .trim()
                .to_owned();
            if group_type.is_empty() {
                self.missing_group_type_count += 1;
                continue;
            }
            groups.push(PublishQuestionGroup {
                element,
                kind: Self::classify_group(&group_type).to_owned(),
                group_type,
                visible: self.driver.is_displayed(element).unwrap_or(false),
            });
        }
        groups
    }

    pub fn group_key(&self, group: ElementId, group_type: &str) -> String {
        let group_id = self
            .driver
            .attribute(group, "id")
            .ok()
            .flatten()
            .unwrap_or_default()
            .trim()
            .to_owned();
        let question_ids: Vec<String> = self
            .question_nodes(group)
            .into_iter()
            .filter_map(|node| {
                self.driver
                    .attribute(node, "data-question-id")
                    .ok()
                    .flatten()
            })
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .collect();
        if group_id.is_empty() && question_ids.is_empty() {
            format!(
                "{group_type}:{}",
                truncate_chars(&self.element_text(group, Some(120)), 120)
            )
        } else {
            format!("{group_type}:{group_id}:{}", question_ids.join(","))
        }
    }

    pub fn find_group_by_key(&mut self, key: &str) -> Option<PublishQuestionGroup> {
        self.collect_groups()
            .into_iter()
            .find(|group| self.group_key(group.element, &group.group_type) == key)
    }

    /// 解析单个题组。空列表表示该组是材料/讨论内容或尚不支持的交互题型。
    pub fn parse_group(
        &mut self,
        group: &PublishQuestionGroup,
        start_number: usize,
    ) -> Vec<Question> {
        let kind = if group.kind == "unknown" {
            self.kind_from_questions(group.element)
        } else {
            group.kind.as_str()
        };
        match kind {
            "choice" => self.parse_choices(group, start_number),
            "true_false" => self.parse_true_false(group, start_number),
            "fill" => self.parse_fill_blanks(group, start_number, false),
            "dropdown" => self.parse_fill_blanks(group, start_number, true),
            "text" => self.parse_text(group, start_number),
            "link_match" => self.parse_link_match(group, start_number),
            "record" => self.parse_record(group, start_number),
            "sorting" => self.parse_sequence(group, start_number),
            "skip" => Vec::new(),
            _ => {
                if !self.unsupported.contains(&group.group_type) {
                    self.unsupported.push(group.group_type.clone());
                }
                Vec::new()
            }
        }
    }

    pub fn collect_passages(&mut self, groups: &[PublishQuestionGroup]) -> Vec<String> {
        self.passages = groups
            .iter()
            .filter(|group| group.group_type == "rich_text_read_group")
            .filter_map(|group| {
                let text = self.dom_text(group.element, false, None);
                (text.chars().count() >= 80).then_some(text)
            })
            .collect();
        self.passages.clone()
    }

    pub fn group_direction(&self, group: ElementId) -> String {
        let mut parts = self
            .driver
            .execute_script(PRECEDING_DIRECTION_JS, &[group.into()])
            .ok()
            .map(ScriptValue::into_json)
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .map(|text| self.dom_text_from_text(&text, Some(12_000)))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>();
        for selector in ["[class*='title-content']", "[class*='titleContent']"] {
            for title in self
                .driver
                .find_elements_in(group, selector)
                .unwrap_or_default()
            {
                let text = self.element_text(title, Some(300));
                let text = clean_direction_title(&text);
                if !text.is_empty() {
                    parts.push(text);
                    break;
                }
            }
            if !parts.is_empty() {
                break;
            }
        }
        for editor in self
            .driver
            .find_elements_in(group, ".editor-content")
            .unwrap_or_default()
        {
            if self
                .driver
                .find_ancestor(editor, QUESTION_SELECTOR)
                .ok()
                .flatten()
                .is_some()
            {
                continue;
            }
            let text = self.element_text(editor, None);
            if !text.is_empty() && !parts.contains(&text) {
                parts.push(text);
            }
        }
        let mut unique = Vec::new();
        for part in parts.drain(..) {
            if !part.is_empty() && !unique.contains(&part) {
                unique.push(part);
            }
        }
        clean_text(&unique.join("\n"), Some(12_000))
    }

    /// 当前已经挂载到题组中的顶层题目数量，用于等待异步口语题完成渲染。
    pub fn top_level_question_count(&self, group: ElementId) -> usize {
        self.question_nodes(group).len()
    }

    fn question_nodes(&self, group: ElementId) -> Vec<ElementId> {
        self.driver
            .find_elements_in(group, QUESTION_SELECTOR)
            .unwrap_or_default()
            .into_iter()
            .filter(|node| {
                self.driver
                    .attribute(*node, "data-option-value")
                    .ok()
                    .flatten()
                    .is_none()
                    && self
                        .driver
                        .find_ancestor(*node, "[data-question-id]:not([data-option-value])")
                        .ok()
                        .flatten()
                        .is_none()
            })
            .collect()
    }

    fn question_type(&self, node: ElementId) -> String {
        self.driver
            .find_elements_in(node, "[data-ipublish-question-type]")
            .unwrap_or_default()
            .into_iter()
            .find_map(|child| {
                self.driver
                    .attribute(child, "data-ipublish-question-type")
                    .ok()
                    .flatten()
                    .filter(|value| !value.trim().is_empty())
            })
            .or_else(|| {
                self.driver
                    .attribute(node, "data-ipublish-question-type")
                    .ok()
                    .flatten()
            })
            .unwrap_or_default()
            .trim()
            .to_owned()
    }

    fn kind_from_questions(&self, group: ElementId) -> &'static str {
        for node in self.question_nodes(group) {
            match self.question_type(node).as_str() {
                "single_choice" | "multiple_choice" | "evaluation" => return "choice",
                "true_false" => return "true_false",
                "fill_blanks" | "fill_blanks_choice" => return "fill",
                "fill_blanks_dropdown" => return "dropdown",
                "short_answer" | "translation" | "writing" => return "text",
                "oral_personal_state" | "oral_sentence_scoop" => return "record",
                _ => {}
            }
        }
        "unknown"
    }

    fn parse_choices(&self, group: &PublishQuestionGroup, start: usize) -> Vec<Question> {
        let nodes = self.question_nodes(group.element);
        let group_type = group.group_type.to_ascii_lowercase();
        let multiple = group_type.contains("multiple")
            || group_type.contains("multi_choice")
            || nodes
                .iter()
                .any(|node| self.question_type(*node) == "multiple_choice");
        let direction = self.group_direction(group.element);
        let mut questions = Vec::new();
        for node in nodes.iter().copied() {
            let mut text = self.stem_text(node, Some("strongListView"));
            if text.is_empty() && nodes.len() == 1 {
                text = direction.clone();
            }
            let options = self.choice_options(node);
            if options.is_empty() {
                continue;
            }
            if text.is_empty() {
                text = format!("Question {}", start + questions.len());
            }
            let is_evaluation =
                group.group_type == "evaluation_group" || self.question_type(node) == "evaluation";
            questions.push(Question {
                number: start + questions.len(),
                text,
                q_type: if multiple {
                    QuestionType::MultipleChoice
                } else {
                    QuestionType::SingleChoice
                },
                element: Some(node.into()),
                options,
                group: Some(group.element.into()),
                is_evaluation,
                group_key: self.group_key(group.element, &group.group_type),
                ..Question::new(start, "", QuestionType::SingleChoice, None)
            });
        }
        questions
    }

    fn choice_options(&self, node: ElementId) -> Vec<QuestionOption> {
        if self.question_type(node) == "evaluation" {
            let radios = self
                .driver
                .find_elements_in(node, "[role='radio'][aria-posinset]")
                .unwrap_or_default();
            let labels = self
                .driver
                .find_elements_in(node, "[class*='q-rates_title__']")
                .unwrap_or_default();
            return radios
                .iter()
                .enumerate()
                .map(|(index, radio)| {
                    let mut text = self
                        .driver
                        .attribute(*radio, "aria-posinset")
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| (index + 1).to_string());
                    if labels.len() == 2 && (index == 0 || index + 1 == radios.len()) {
                        let label = labels[if index == 0 { 0 } else { 1 }];
                        let label = self.element_text(label, Some(80));
                        if !label.is_empty() {
                            text.push_str(&format!(" ({label})"));
                        }
                    }
                    QuestionOption {
                        letter: letter_for(index),
                        text,
                        element: Some((*radio).into()),
                        is_selected: self
                            .driver
                            .attribute(*radio, "aria-checked")
                            .is_ok_and(|value| value.as_deref() == Some("true")),
                    }
                })
                .collect();
        }
        let rows = self
            .driver
            .find_elements_in(node, "[class*='strongListView']")
            .unwrap_or_default();
        let mut options = Vec::new();
        for row in rows {
            let Some(letter_element) = self
                .driver
                .find_element_in(row, "[class*='strongItem']")
                .ok()
                .flatten()
            else {
                continue;
            };
            let mut letter = self
                .element_text(letter_element, Some(8))
                .trim()
                .trim_matches(['.', '、', ')', ':', '：'])
                .to_owned();
            if letter.is_empty() {
                letter = letter_for(options.len());
            }
            let text = self
                .driver
                .find_elements_in(row, ".editor-content")
                .unwrap_or_default()
                .into_iter()
                .map(|content| self.element_text(content, Some(4000)))
                .find(|text| !text.is_empty())
                .unwrap_or_default();
            let classes = format!(
                "{} {}",
                self.driver
                    .attribute(letter_element, "class")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                self.driver
                    .attribute(row, "class")
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            );
            options.push(QuestionOption {
                letter: letter.to_ascii_uppercase(),
                text,
                element: Some(letter_element.into()),
                is_selected: crate::parser::common::is_selected_css_classes_with(
                    &classes, true, true, true,
                ),
            });
        }
        options
    }

    fn parse_true_false(&self, group: &PublishQuestionGroup, start: usize) -> Vec<Question> {
        let mut questions = Vec::new();
        for node in self.question_nodes(group.element) {
            let text = self.stem_text(node, Some("answer_shortAnswerWrap"));
            let options = self.true_false_options(node);
            if text.is_empty() || options.is_empty() {
                continue;
            }
            questions.push(Question {
                number: start + questions.len(),
                text,
                q_type: QuestionType::TrueFalse,
                element: Some(node.into()),
                options,
                group: Some(group.element.into()),
                group_key: self.group_key(group.element, &group.group_type),
                ..Question::new(start, "", QuestionType::TrueFalse, None)
            });
        }
        questions
    }

    fn true_false_options(&self, node: ElementId) -> Vec<QuestionOption> {
        let mut options = Vec::new();
        for row in self
            .driver
            .find_elements_in(node, "div[class*='answer_option']")
            .unwrap_or_default()
        {
            let label = self.element_text(row, Some(12)).to_ascii_uppercase();
            let letter = match label.as_str() {
                "T" | "TRUE" | "正确" => "T",
                "F" | "FALSE" | "错误" => "F",
                _ => continue,
            };
            if options
                .iter()
                .any(|option: &QuestionOption| option.letter == letter)
            {
                continue;
            }
            let class = self
                .driver
                .attribute(row, "class")
                .ok()
                .flatten()
                .unwrap_or_default();
            let selected =
                crate::parser::common::is_selected_css_classes_with(&class, true, true, true);
            options.push(QuestionOption {
                letter: letter.to_owned(),
                text: if letter == "T" { "True" } else { "False" }.to_owned(),
                element: Some(row.into()),
                is_selected: selected,
            });
        }
        options
    }

    fn parse_fill_blanks(
        &self,
        group: &PublishQuestionGroup,
        start: usize,
        dropdown: bool,
    ) -> Vec<Question> {
        let mut nodes = self.question_nodes(group.element);
        if nodes.is_empty() {
            nodes.push(group.element);
        }
        let mut questions = Vec::new();
        for node in nodes {
            let text = self.dom_text(node, true, None).trim().to_owned();
            let text = if text.is_empty() {
                self.stem_text(node, None)
            } else {
                text
            };
            if text.is_empty() {
                continue;
            }
            let blanks = self
                .driver
                .find_elements_in(node, "span[data-dig-empty-id]")
                .unwrap_or_default();
            let inputs = self.blank_inputs(node, &blanks);
            questions.push(Question {
                number: start + questions.len(),
                text,
                q_type: if dropdown {
                    QuestionType::DropdownSelect
                } else {
                    QuestionType::FillIn
                },
                element: Some(node.into()),
                inputs,
                banked_options: self.banked_options(node),
                group: Some(group.element.into()),
                blank_count: blanks.len(),
                group_key: self.group_key(group.element, &group.group_type),
                ..Question::new(start, "", QuestionType::FillIn, None)
            });
        }
        questions
    }

    fn blank_inputs(&self, node: ElementId, blanks: &[ElementId]) -> Vec<CoreElementId> {
        let mut inputs = Vec::new();
        for blank in blanks {
            inputs.extend(
                self.driver
                    .find_elements_in(*blank, "input")
                    .unwrap_or_default()
                    .into_iter()
                    .map(CoreElementId::from),
            );
        }
        if !inputs.is_empty() && inputs.len() >= blanks.len() {
            return inputs;
        }
        let all = self
            .driver
            .find_elements_in(node, "input[class*='answer_answerInput']")
            .unwrap_or_default();
        if all.is_empty() {
            inputs
        } else {
            all.into_iter().map(Into::into).collect()
        }
    }

    fn banked_options(&self, node: ElementId) -> Vec<String> {
        let mut options = Vec::new();
        for element in self
            .driver
            .find_elements_in(node, "[data-option-value]")
            .unwrap_or_default()
        {
            if let Some(value) = self
                .driver
                .attribute(element, "data-option-value")
                .ok()
                .flatten()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
            {
                if !options.contains(&value) {
                    options.push(value);
                }
            }
        }
        options
    }

    fn parse_text(&self, group: &PublishQuestionGroup, start: usize) -> Vec<Question> {
        let mut questions = Vec::new();
        for node in self.question_nodes(group.element) {
            let text = self.dom_text(node, false, Some(4000));
            let mut inputs: Vec<_> = self
                .driver
                .find_elements_in(node, "textarea")
                .unwrap_or_default()
                .into_iter()
                .filter(|element| {
                    self.driver
                        .attribute(*element, "placeholder")
                        .ok()
                        .flatten()
                        .as_deref()
                        != Some("请输入")
                })
                .map(Into::into)
                .collect();
            if inputs.is_empty() {
                inputs = self
                    .driver
                    .find_elements_in(node, "textarea")
                    .unwrap_or_default()
                    .into_iter()
                    .map(Into::into)
                    .collect();
            }
            if text.is_empty() || inputs.is_empty() {
                continue;
            }
            questions.push(Question {
                number: start + questions.len(),
                text,
                q_type: QuestionType::Text,
                element: Some(node.into()),
                inputs,
                group: Some(group.element.into()),
                group_key: self.group_key(group.element, &group.group_type),
                ..Question::new(start, "", QuestionType::Text, None)
            });
        }
        questions
    }

    fn parse_sequence(&self, group: &PublishQuestionGroup, start: usize) -> Vec<Question> {
        let mut questions = Vec::new();
        for node in self.question_nodes(group.element) {
            let rows = self
                .driver
                .find_elements_in(node, "[data-optionid][data-index]")
                .unwrap_or_default();
            if rows.is_empty() {
                continue;
            }
            let options = rows
                .into_iter()
                .enumerate()
                .map(|(index, row)| QuestionOption {
                    letter: letter_for(index),
                    text: self.stem_text(row, None),
                    element: Some(row.into()),
                    is_selected: false,
                })
                .collect();
            questions.push(Question {
                number: start + questions.len(),
                text: self.group_direction(group.element),
                q_type: QuestionType::Sorting,
                element: Some(node.into()),
                options,
                group: Some(group.element.into()),
                group_key: self.group_key(group.element, &group.group_type),
                ..Question::new(start, "", QuestionType::Sorting, None)
            });
        }
        questions
    }

    fn parse_record(&self, group: &PublishQuestionGroup, start: usize) -> Vec<Question> {
        let nodes = self.question_nodes(group.element);
        let direction = self.group_direction(group.element);
        let key = self.group_key(group.element, &group.group_type);
        let mut questions = Vec::new();
        for node in nodes.iter().copied() {
            let buttons = self
                .driver
                .find_elements_in(
                    node,
                    "[class*='i-record_record-wave-wrapper'], [class*='result_re-record-wrapper'], [class*='i-oral-reply_oral-base-re-record-wrapper']",
                )
                .unwrap_or_default();
            let mut text = if group.group_type == "vocabulary_group" {
                self.driver
                    .find_elements_in(node, "[class*='q-oral-vocabulary-content_word-text']")
                    .unwrap_or_default()
                    .into_iter()
                    .next()
                    .map(|word| self.element_text(word, Some(500)))
                    .unwrap_or_default()
            } else {
                self.stem_text(node, None)
            };
            if text.is_empty() && nodes.len() == 1 {
                text = direction.clone();
            }
            if buttons.is_empty() || text.is_empty() {
                continue;
            }
            let sample_selector = if group.group_type == "vocabulary_group" {
                "[class*='q-oral-vocabulary-content_media'] audio"
            } else {
                "[class*='answer_sample-audio-wrapper'] audio"
            };
            let sample = self
                .driver
                .find_elements_in(node, sample_selector)
                .unwrap_or_default()
                .into_iter()
                .next();
            let url = sample
                .and_then(|element| {
                    self.driver
                        .property(element, "src")
                        .ok()
                        .flatten()
                        .and_then(|value| value.as_str().map(str::to_owned))
                        .filter(|value| !value.is_empty())
                        .or_else(|| self.driver.attribute(element, "src").ok().flatten())
                })
                .unwrap_or_default();
            let question_id = self
                .driver
                .attribute(node, "data-question-id")
                .ok()
                .flatten()
                .unwrap_or_default();
            let mut intent = infer_speaking_intent(&direction);
            if group.group_type == "oral_personal_state_group" && intent.is_none() {
                intent = Some(SpeakingIntent::Answer);
            } else if group.group_type == "vocabulary_group" && intent.is_none() {
                intent = Some(SpeakingIntent::Read);
            } else if group.group_type == "oral_sentence_scoop_group" {
                intent = None;
            } else if intent.is_none() {
                intent = Some(if !url.is_empty() || !text.is_empty() {
                    SpeakingIntent::Read
                } else {
                    SpeakingIntent::Unknown
                });
            }
            let item_text = if matches!(
                group.group_type.as_str(),
                "oral_sentence_scoop_group" | "oral_personal_state_group"
            ) && url.is_empty()
            {
                String::new()
            } else {
                text.clone()
            };
            let limit = parse_recording_limit_seconds(&direction, "");
            let item = RecordItem {
                index: 0,
                url,
                text: item_text,
                group_type: group.group_type.clone(),
                vocab: group.group_type == "vocabulary_group",
                element: buttons.first().copied().map(Into::into),
                ..RecordItem::default()
            };
            questions.push(Question {
                number: start + questions.len(),
                text,
                q_type: QuestionType::Record,
                element: Some(node.into()),
                group: Some(group.element.into()),
                record_items: vec![item],
                directions: direction.clone(),
                question_id,
                group_key: key.clone(),
                speaking_intent: intent,
                recording_limit_seconds: crate::parser::common::recording_limit_for_element(
                    self.driver,
                    node,
                    &direction,
                )
                .or(limit),
                ..Question::new(start, "", QuestionType::Record, None)
            });
        }
        questions
    }

    fn parse_link_match(&mut self, group: &PublishQuestionGroup, start: usize) -> Vec<Question> {
        let raw = self
            .driver
            .execute_script(LINK_NODES_JS, &[group.element.into()])
            .map(ScriptValue::into_json)
            .unwrap_or(Value::Null);
        let Some(nodes) = raw.as_array() else {
            self.unsupported.push(group.group_type.clone());
            return Vec::new();
        };
        let nodes: Vec<Value> = nodes
            .iter()
            .filter(|node| node.is_object())
            .cloned()
            .collect();
        let prompts: Vec<_> = nodes
            .iter()
            .filter(|node| json_string(node, "side") == "right")
            .collect();
        let options: Vec<_> = nodes
            .iter()
            .filter(|node| json_string(node, "side") == "left")
            .collect();
        if prompts.is_empty() || options.is_empty() {
            if !self.unsupported.contains(&group.group_type) {
                self.unsupported.push(group.group_type.clone());
            }
            return Vec::new();
        }
        let text = prompts
            .iter()
            .enumerate()
            .map(|(index, node)| {
                format!(
                    "{}. {}",
                    index + 1,
                    link_label(&json_string(node, "text"), true)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let question_options = options
            .iter()
            .enumerate()
            .map(|(index, node)| QuestionOption {
                letter: letter_for(index),
                text: link_label(&json_string(node, "text"), false),
                element: None,
                is_selected: false,
            })
            .collect();
        let link_items = nodes
            .iter()
            .map(|node| {
                let mut extra = std::collections::BTreeMap::new();
                extra.insert("id".to_owned(), json!(json_string(node, "id")));
                extra.insert("side".to_owned(), json!(json_string(node, "side")));
                LinkItem {
                    text: json_string(node, "text"),
                    element: None,
                    extra,
                }
            })
            .collect();
        vec![Question {
            number: start,
            text,
            q_type: QuestionType::LinkMatch,
            element: Some(group.element.into()),
            options: question_options,
            group: Some(group.element.into()),
            directions: self.group_direction(group.element),
            link_items,
            group_key: self.group_key(group.element, &group.group_type),
            ..Question::new(start, "", QuestionType::LinkMatch, None)
        }]
    }

    fn stem_text(&self, node: ElementId, skip_class: Option<&str>) -> String {
        let contents = self
            .driver
            .find_elements_in(node, ".editor-content")
            .unwrap_or_default();
        let mut parts = Vec::new();
        for content in contents {
            let skip_analysis = self
                .driver
                .find_ancestor(content, ".q-answer-and-analysis")
                .ok()
                .flatten()
                .is_some();
            let skip_requested = skip_class.is_some_and(|class| {
                self.driver
                    .find_ancestor(content, &format!("[class*='{class}']"))
                    .ok()
                    .flatten()
                    .is_some()
            });
            if skip_analysis || skip_requested {
                continue;
            }
            let text = self.element_text(content, None);
            if !text.is_empty() && !parts.contains(&text) {
                parts.push(text);
            }
        }
        if parts.is_empty() {
            self.dom_text(node, false, None)
        } else {
            clean_text(&parts.join("\n\n"), None)
        }
    }

    fn element_text(&self, element: ElementId, limit: Option<usize>) -> String {
        let mut text = self.driver.text(element).unwrap_or_default();
        if text.trim().is_empty() {
            text = self
                .driver
                .property(element, "innerText")
                .ok()
                .flatten()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default();
        }
        clean_text(&text, limit)
    }

    fn dom_text(&self, node: ElementId, numbered: bool, limit: Option<usize>) -> String {
        let text = self
            .driver
            .execute_script(DOM_TEXT_JS, &[node.into(), numbered.into()])
            .ok()
            .and_then(|value| value.into_json().as_str().map(str::to_owned))
            .unwrap_or_else(|| self.element_text(node, None));
        let text = text.replace("\t", " | ");
        clean_text(&text, limit)
    }

    fn dom_text_from_text(&self, text: &str, limit: Option<usize>) -> String {
        clean_text(&text.replace('\t', " | "), limit)
    }
}

const PRECEDING_DIRECTION_JS: &str = r#"
    const group = arguments[0];
    const block = group.closest('[data-lexical-node-type="question-block"]');
    if (!block) return [];
    const out = [];
    let empty = 0, current = block.previousElementSibling;
    for (let count = 0; current && count < 12; count++, current = current.previousElementSibling) {
      if (current.querySelector('[data-ipublish-question-group-type]')) break;
      const text = (current.innerText || current.textContent || '').trim();
      const type = current.getAttribute('data-lexical-node-type') || '';
      const valid = ['base-paragraph','paragraph','highlight-block','table','list'].includes(type) ||
        ['P','TABLE','UL','OL','BLOCKQUOTE'].includes(current.tagName);
      if (!text || /^\s*(?:#|anchor)/i.test(text)) {
        empty++;
        if (empty > 8) break;
        continue;
      }
      if (!valid) break;
      empty = 0;
      out.push(text);
    }
    return out.reverse();
"#;

const LINK_NODES_JS: &str = r#"
    const group = arguments[0];
    const nodes = [...group.querySelectorAll('.react-flow__node')];
    return nodes.map((node, index) => {
      const handle = node.querySelector('.react-flow__handle');
      return {
        i: index,
        id: node.getAttribute('data-id') || '',
        side: handle ? (handle.getAttribute('data-handlepos') || '') : '',
        text: (node.innerText || '').replace(/\s+/g, ' ').trim(),
      };
    });
"#;

const DOM_TEXT_JS: &str = r#"
    const node = arguments[0];
    if (!node) return '';
    const clone = node.cloneNode(true);
    if (arguments[1]) {
      clone.querySelectorAll('span[data-dig-empty-id]').forEach((blank, i) => {
        blank.replaceWith(document.createTextNode('(' + (i + 1) + ')'));
      });
    }
    const drop = '[class*="options"], [class*="ListView"], [class*="shortAnswerWrap"], ' +
      'textarea, input, button, [data-ipublish-event-type], [class*="answerPreview"], ' +
      '[class*="upload"], [class*="title-content"], [data-option-value], ' +
      '[class*="answerContent"], audio, video, script, style, [aria-hidden="true"]';
    clone.querySelectorAll(drop).forEach(el => el.remove());
    const text = el => {
      if (el.nodeType === Node.TEXT_NODE) return el.textContent;
      if (el.nodeType !== Node.ELEMENT_NODE) return '';
      if (el.tagName === 'BR') return '\n';
      const children = [...el.childNodes].map(text).join('');
      if (/^(TD|TH)$/.test(el.tagName)) return children.trim() + '\t';
      if (/^(P|DIV|H[1-6]|LI|TR|TABLE|UL|OL|BLOCKQUOTE)$/.test(el.tagName))
        return '\n' + children + '\n';
      return children;
    };
    return text(clone);
"#;

fn json_string(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn element_text(driver: &dyn Driver, element: ElementId, limit: Option<usize>) -> String {
    let mut text = driver.text(element).unwrap_or_default();
    if text.trim().is_empty() {
        text = driver
            .property(element, "innerText")
            .ok()
            .flatten()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
    }
    clean_text(&text, limit)
}

fn clean_text(text: &str, limit: Option<usize>) -> String {
    static HORIZONTAL_WS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static MANY_NEWLINES: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let horizontal = HORIZONTAL_WS.get_or_init(|| Regex::new(r"[ \t]+").expect("valid regex"));
    let newlines = MANY_NEWLINES.get_or_init(|| Regex::new(r"\n{3,}").expect("valid regex"));
    let cleaned = newlines
        .replace_all(&horizontal.replace_all(text, " "), "\n\n")
        .trim()
        .to_owned();
    limit.map_or(cleaned.clone(), |limit| truncate_chars(&cleaned, limit))
}

fn clean_direction_title(text: &str) -> String {
    static SCORE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static SUBQUESTION: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static PREFIX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static WS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let mut result = text.to_owned();
    for noise in [
        "自动判题",
        "AI判题",
        "AI 判题",
        "计分",
        "已提交",
        "重新作答",
        "提交",
    ] {
        result = result.replace(noise, " ");
    }
    result = SCORE
        .get_or_init(|| Regex::new(r"得分[：:]\s*\d+(?:\.\d+)?\s*分").expect("valid regex"))
        .replace_all(&result, " ")
        .into_owned();
    result = SUBQUESTION
        .get_or_init(|| Regex::new(r"小题\s*\d+").expect("valid regex"))
        .replace_all(&result, " ")
        .into_owned();
    result = PREFIX
        .get_or_init(|| Regex::new(r"^\s*\d+\s*分\s*").expect("valid regex"))
        .replace(&result, "")
        .into_owned();
    WS.get_or_init(|| Regex::new(r"\s+").expect("valid regex"))
        .replace_all(&result, " ")
        .trim()
        .to_owned()
}

fn truncate_chars(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

fn letter_for(index: usize) -> String {
    char::from_u32(u32::from(b'A') + index as u32)
        .unwrap_or('?')
        .to_string()
}

fn link_label(text: &str, number: bool) -> String {
    static NUMBER_PREFIX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static LETTER_PREFIX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let pattern = if number {
        NUMBER_PREFIX.get_or_init(|| Regex::new(r"^\s*\d{1,2}\s*[.、:：)）]\s+").unwrap())
    } else {
        LETTER_PREFIX.get_or_init(|| Regex::new(r"^\s*[A-Za-z]\s*[.、:：)）]\s+").unwrap())
    };
    pattern.replace(text, "").trim().to_owned()
}

const DROPDOWN_POPUP_SELECTOR: &str =
    "[class*='digEmptySelectView_dropdownContent'], [class*='digEmptySelectView_dropdown']";
const LINK_STUB_JS: &str = r#"
    if (!window.__unipusLinkStub) {
      window.__unipusLinkStub = true;
      const noop = function () { return false; };
      ['setPointerCapture', 'releasePointerCapture'].forEach(name => {
        try { Element.prototype[name] = noop; } catch (e) {}
      });
      try { Element.prototype.hasPointerCapture = function () { return true; }; } catch (e) {}
    }
    return true;
"#;
const LINK_ONCE_JS: &str = r#"
    const group = arguments[0];
    const sourceId = String(arguments[1] || '');
    const targetId = String(arguments[2] || '');
    const steps = 12;
    const allNodes = [...group.querySelectorAll('.react-flow__node')];
    const nodeOf = id => allNodes.find(n => (n.getAttribute('data-id') || '') === id);
    const sourceNode = nodeOf(sourceId), targetNode = nodeOf(targetId);
    if (!sourceNode || !targetNode) return 'no-node';
    const sourceHandle = sourceNode.querySelector('.react-flow__handle');
    const targetHandle = targetNode.querySelector('.react-flow__handle');
    if (!sourceHandle || !targetHandle) return 'no-handle';
    const centerOf = el => {
      const box = el.getBoundingClientRect();
      return {x: box.x + box.width / 2, y: box.y + box.height / 2};
    };
    const from = centerOf(sourceHandle), to = centerOf(targetHandle);
    const fire = (el, type, point, buttons) => el.dispatchEvent(new MouseEvent(type, {
      bubbles: true, cancelable: true, composed: true,
      clientX: point.x, clientY: point.y, button: 0, buttons, view: window,
    }));
    fire(sourceHandle, 'mousedown', from, 1);
    for (let step = 1; step <= steps; step++) {
      fire(sourceHandle, 'mousemove', {
        x: from.x + (to.x - from.x) * step / steps,
        y: from.y + (to.y - from.y) * step / steps,
      }, 1);
    }
    fire(targetHandle, 'mousemove', to, 1);
    fire(targetHandle, 'mouseup', to, 0);
    return 'ok';
"#;
const SORT_DRAG_JS: &str = r#"
    const row = arguments[0], target = arguments[1], done = arguments[arguments.length - 1];
    const handle = row.querySelector('[class*="q-drag_dragBox"]');
    if (!handle) { done(false); return; }
    const a = handle.getBoundingClientRect(), b = target.getBoundingClientRect();
    const x = a.left + a.width / 2, y = a.top + a.height / 2;
    const end = b.top + b.height / 2;
    const fire = (node, type, yy, buttons = 1) => node.dispatchEvent(
      new MouseEvent(type, {view: window, bubbles: true, cancelable: true,
        clientX: x, clientY: yy, button: 0, buttons}));
    fire(handle, 'mousedown', y);
    setTimeout(() => {
      fire(document, 'mousemove', y - 12);
      setTimeout(() => {
        fire(document, 'mousemove', end);
        setTimeout(() => { fire(document, 'mouseup', end, 0); done(true); }, 250);
      }, 150);
    }, 150);
"#;

/// 新版 ipublish 的答案执行器。常见选择/填空/文本/排序题复用通用执行器，自定义下拉
/// 和 React Flow 连线题在这里走专用交互。
pub struct PublishAnswerExecutor<'a> {
    driver: &'a dyn Driver,
    helper: Helper<'a>,
    stop: &'a StopToken,
    base: AnswerExecutor<'a>,
}

impl<'a> PublishAnswerExecutor<'a> {
    pub fn new(driver: &'a dyn Driver, stop: &'a StopToken) -> Self {
        Self {
            driver,
            helper: Helper::new(driver),
            stop,
            base: AnswerExecutor::with_stop(driver, Some(stop)),
        }
    }

    pub fn execute(&self, question: &Question, answer: &str) -> bool {
        if self.stop.is_cancelled() || answer.trim().is_empty() {
            return false;
        }
        match question.q_type {
            QuestionType::DropdownSelect => self.fill_dropdown(question, answer),
            QuestionType::LinkMatch => self.fill_link_match(question, answer),
            QuestionType::Sorting => self.fill_sorting(question, answer),
            QuestionType::SingleChoice if question.is_evaluation => {
                self.fill_evaluation_choice(question, answer)
            }
            _ => self.base.execute(question, answer),
        }
    }

    pub fn find_submit_button(&self, group: ElementId) -> Option<ElementId> {
        let buttons = self
            .driver
            .find_elements_in(group, SUBMIT_SELECTOR)
            .unwrap_or_default();
        buttons
            .iter()
            .copied()
            .find(|button| self.driver.is_displayed(*button).unwrap_or(false))
            .or_else(|| buttons.first().copied())
    }

    pub fn group_submitted(&self, group: ElementId) -> bool {
        self.find_submit_button(group)
            .is_some_and(|button| PublishPlayer::button_is_submitted(self.driver, button))
    }

    /// 点击题组提交按钮，并等到提交态或答案回显出现。
    pub fn submit(&self, group: ElementId, timeout: Duration) -> Result<bool> {
        self.submit_with_resolver(group, timeout, || None)
    }

    /// 提交后 DOM 可能被 React 替换，`resolver` 用题组 key 重新定位当前元素。
    pub fn submit_with_resolver<F>(
        &self,
        group: ElementId,
        timeout: Duration,
        mut resolver: F,
    ) -> Result<bool>
    where
        F: FnMut() -> Option<ElementId>,
    {
        if self.stop.is_cancelled() {
            return Ok(false);
        }
        let mut current_group = group;
        if let Some(fresh) = resolver() {
            current_group = fresh;
        }
        let Some(button) = self.find_submit_button(current_group) else {
            return Ok(false);
        };
        if PublishPlayer::button_is_submitted(self.driver, button) {
            return Ok(true);
        }
        if !self.helper.safe_click(button, 2) {
            return Ok(false);
        }
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self.stop.is_cancelled() {
                return Ok(false);
            }
            if let Some(fresh) = resolver() {
                current_group = fresh;
            }
            if self.group_submitted(current_group)
                || self
                    .driver
                    .find_element_in(current_group, "[class*='answerPreview']")
                    .ok()
                    .flatten()
                    .is_some()
            {
                return Ok(true);
            }
            if self.rejection_message().is_some() || std::time::Instant::now() >= deadline {
                return Ok(false);
            }
            if self.stop.wait(Duration::from_millis(400)) {
                return Ok(false);
            }
        }
    }

    fn fill_dropdown(&self, question: &Question, answer: &str) -> bool {
        let Some(root) = question.element.map(ElementId::from) else {
            return false;
        };
        let blanks = self
            .driver
            .find_elements_in(root, "span[data-dig-empty-id]")
            .unwrap_or_default();
        if blanks.is_empty() {
            return self.base.execute(question, answer);
        }
        let answers = answer_parse::parse_banked_answer(answer, blanks.len());
        if answers.len() != blanks.len() || answers.iter().any(|text| text.trim().is_empty()) {
            return false;
        }
        blanks.iter().zip(answers.iter()).all(|(blank, value)| {
            !self.stop.is_cancelled() && self.select_dropdown_value(*blank, value)
        })
    }

    fn fill_evaluation_choice(&self, question: &Question, answer: &str) -> bool {
        let valid: Vec<String> = question
            .options
            .iter()
            .map(|option| option.letter.trim().to_ascii_uppercase())
            .collect();
        let letters = answer_parse::parse_choice_letters(answer, &valid);
        if letters.len() != 1 {
            return false;
        }
        let Some(index) = valid.iter().position(|letter| letter == &letters[0]) else {
            return false;
        };
        let selected = || {
            question
                .options
                .iter()
                .map(|option| {
                    option.element.map(ElementId::from).is_some_and(|element| {
                        self.driver
                            .attribute(element, "aria-checked")
                            .is_ok_and(|value| value.as_deref() == Some("true"))
                    })
                })
                .collect::<Vec<_>>()
        };
        let current = selected();
        if current.get(index).copied().unwrap_or(false)
            && (index + 1 == current.len() || !current.get(index + 1).copied().unwrap_or(false))
        {
            return true;
        }
        let Some(element) = question.options[index].element.map(ElementId::from) else {
            return false;
        };
        if !self.helper.safe_click(element, 2) {
            return false;
        }
        if self.stop.wait(Duration::from_millis(200)) {
            return false;
        }
        let current = selected();
        current.get(index).copied().unwrap_or(false)
            && (index + 1 == current.len() || !current.get(index + 1).copied().unwrap_or(false))
    }

    fn select_dropdown_value(&self, blank: ElementId, value: &str) -> bool {
        let target = normalize_choice(value);
        if target.is_empty() {
            return false;
        }
        let trigger = [
            "[class*='selectTrigger']",
            "[class*='digEmptySelectView']",
            "[role='combobox']",
            "[class*='select']",
        ]
        .iter()
        .find_map(|selector| {
            self.driver
                .find_elements_in(blank, selector)
                .ok()?
                .into_iter()
                .find(|element| self.driver.is_displayed(*element).unwrap_or(false))
        });

        if let Some(trigger) = trigger {
            if normalize_choice(&PublishPlayer::button_text(self.driver, trigger)) == target {
                return true;
            }
            if self.helper.safe_click(trigger, 2) {
                if let Some(popup) = self.wait_dropdown_popup(Duration::from_millis(1600)) {
                    let options = self
                        .driver
                        .find_elements_in(popup, "[class*='optionItem']")
                        .unwrap_or_default();
                    if let Some(option) = options.into_iter().find(|option| {
                        self.driver.is_displayed(*option).unwrap_or(false)
                            && normalize_choice(&self.driver.text(*option).unwrap_or_default())
                                == target
                    }) {
                        if self.helper.safe_click(option, 2) {
                            let updated =
                                normalize_choice(&PublishPlayer::button_text(self.driver, trigger));
                            if updated == target {
                                return true;
                            }
                            if self
                                .driver
                                .attribute(option, "aria-selected")
                                .is_ok_and(|selected| selected.as_deref() == Some("true"))
                            {
                                return true;
                            }
                        }
                    }
                }
            }
        }

        let fields = self
            .driver
            .find_elements_in(blank, "input, textarea, select")
            .unwrap_or_default();
        for field in fields {
            let tag = self
                .driver
                .tag_name(field)
                .unwrap_or_default()
                .to_ascii_lowercase();
            if tag == "select" {
                let selected = self
                    .driver
                    .execute_script(
                        r#"const select=arguments[0], target=String(arguments[1]).trim().toLowerCase();
                           const option=[...select.options].find(item=>item.text.trim().toLowerCase()===target);
                           if(!option) return false;
                           select.value=option.value;
                           select.dispatchEvent(new Event('input',{bubbles:true}));
                           select.dispatchEvent(new Event('change',{bubbles:true}));
                           return true;"#,
                        &[field.into(), value.into()],
                    )
                    .is_ok_and(|result| result.truthy());
                if selected {
                    return true;
                }
            } else if !self
                .driver
                .attribute(field, "readonly")
                .ok()
                .flatten()
                .is_some_and(|flag| flag == "true" || flag == "readonly")
                && self
                    .driver
                    .attribute(field, "disabled")
                    .ok()
                    .flatten()
                    .as_deref()
                    != Some("true")
            {
                self.helper.simulate_typing(field, value);
                let current = self
                    .driver
                    .property(field, "value")
                    .ok()
                    .flatten()
                    .and_then(|current| current.as_str().map(str::to_owned))
                    .unwrap_or_default();
                if current.trim() == value.trim() {
                    return true;
                }
            }
        }
        false
    }

    fn wait_dropdown_popup(&self, timeout: Duration) -> Option<ElementId> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self.stop.is_cancelled() {
                return None;
            }
            if let Some(popup) = self
                .driver
                .find_elements(DROPDOWN_POPUP_SELECTOR)
                .unwrap_or_default()
                .into_iter()
                .find(|popup| {
                    self.driver.is_displayed(*popup).unwrap_or(false)
                        && self
                            .driver
                            .rect(*popup)
                            .is_ok_and(|rect| rect.height > 10.0)
                })
            {
                return Some(popup);
            }
            if std::time::Instant::now() >= deadline || self.stop.wait(Duration::from_millis(120)) {
                return None;
            }
        }
    }

    fn fill_link_match(&self, question: &Question, answer: &str) -> bool {
        let Some(group) = question.group.or(question.element).map(ElementId::from) else {
            return false;
        };
        let prompts: Vec<_> = question
            .link_items
            .iter()
            .filter(|item| item.extra.get("side").and_then(Value::as_str) == Some("right"))
            .collect();
        let options: Vec<_> = question
            .link_items
            .iter()
            .filter(|item| item.extra.get("side").and_then(Value::as_str) == Some("left"))
            .collect();
        if prompts.is_empty() || options.is_empty() {
            return false;
        }
        let pairs = parse_link_pairs(answer, prompts.len(), options.len());
        if pairs.is_empty() {
            return false;
        }
        let _ = self.driver.execute_script(LINK_STUB_JS, &[]);
        let mut edge_count = self.link_edge_count(group);
        for (prompt_index, option_index) in pairs {
            if self.stop.is_cancelled() {
                return false;
            }
            let source = prompts[prompt_index]
                .extra
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let target = options[option_index]
                .extra
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if source.is_empty() || target.is_empty() {
                continue;
            }
            let result = self
                .driver
                .execute_script(LINK_ONCE_JS, &[group.into(), source.into(), target.into()])
                .ok()
                .and_then(|result| result.as_str().map(str::to_owned));
            if result.as_deref() != Some("ok") {
                continue;
            }
            if !self.wait_for_edge_growth(group, edge_count, Duration::from_millis(1500)) {
                continue;
            }
            edge_count = self.link_edge_count(group);
        }
        self.link_edge_count(group) >= prompts.len()
    }

    fn link_edge_count(&self, group: ElementId) -> usize {
        self.driver
            .execute_script(
                "return arguments[0].querySelectorAll('.react-flow__edge').length;",
                &[group.into()],
            )
            .ok()
            .and_then(|value| value.as_i64())
            .unwrap_or_default()
            .max(0) as usize
    }

    fn wait_for_edge_growth(&self, group: ElementId, before: usize, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self.stop.is_cancelled() {
                return false;
            }
            if self.link_edge_count(group) > before {
                return true;
            }
            if std::time::Instant::now() >= deadline || self.stop.wait(Duration::from_millis(150)) {
                return false;
            }
        }
    }

    fn fill_sorting(&self, question: &Question, answer: &str) -> bool {
        let Some(root) = question.element.map(ElementId::from) else {
            return self.base.execute(question, answer);
        };
        let selector = "[data-optionid][data-index]";
        let Some(initial_rows) = self
            .driver
            .find_elements_in(root, selector)
            .ok()
            .filter(|rows| !rows.is_empty())
        else {
            return self.base.execute(question, answer);
        };
        let valid: Vec<String> = question
            .options
            .iter()
            .map(|option| option.letter.trim().to_ascii_uppercase())
            .collect();
        let order = answer_parse::parse_sorting_order(answer, &valid);
        if order.len() != initial_rows.len() {
            return false;
        }
        let mut ids = std::collections::HashMap::new();
        for (index, option) in question.options.iter().enumerate() {
            let row = option
                .element
                .map(ElementId::from)
                .or_else(|| initial_rows.get(index).copied());
            if let Some(id) =
                row.and_then(|row| self.driver.attribute(row, "data-optionid").ok().flatten())
            {
                ids.insert(option.letter.trim().to_ascii_uppercase(), id);
            }
        }
        let Some(expected) = order
            .iter()
            .map(|letter| ids.get(letter).cloned())
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        for (target_index, option_id) in expected.iter().enumerate() {
            if self.stop.is_cancelled() {
                return false;
            }
            let rows = self
                .driver
                .find_elements_in(root, selector)
                .unwrap_or_default();
            let current: Vec<String> = rows
                .iter()
                .filter_map(|row| self.driver.attribute(*row, "data-optionid").ok().flatten())
                .collect();
            if current == expected {
                return true;
            }
            let Some(position) = current.iter().position(|value| value == option_id) else {
                return false;
            };
            if position == target_index || target_index >= rows.len() {
                continue;
            }
            let result = self.driver.execute_async_script(
                SORT_DRAG_JS,
                &[rows[position].into(), rows[target_index].into()],
                Duration::from_secs(3),
            );
            if !result.is_ok_and(|value| value.truthy())
                || self.stop.wait(Duration::from_millis(200))
            {
                return false;
            }
        }
        self.driver
            .find_elements_in(root, selector)
            .unwrap_or_default()
            .iter()
            .filter_map(|row| self.driver.attribute(*row, "data-optionid").ok().flatten())
            .collect::<Vec<_>>()
            == expected
    }

    fn rejection_message(&self) -> Option<String> {
        self.driver
            .execute_script(
                r#"const hints=['正确率未达到','正确率不足','正确率未达','未达到60%','未达到 60%'];
                   const out=[];
                   for(const el of document.querySelectorAll('body *')) {
                     if(el.children.length>2) continue;
                     const text=(el.innerText||'').trim();
                     if(!text||text.length>120||!hints.some(h=>text.includes(h))) continue;
                     const rect=el.getBoundingClientRect();
                     if(rect.width&&rect.height) out.push(text.replace(/\s+/g,' ').slice(0,120));
                     if(out.length>=2) break;
                   }
                   return out.join(' | ');"#,
                &[],
            )
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .filter(|text| !text.trim().is_empty())
    }
}

fn normalize_choice(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn parse_link_pairs(answer: &str, prompt_count: usize, option_count: usize) -> Vec<(usize, usize)> {
    static PAIR: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let regex =
        PAIR.get_or_init(|| Regex::new(r"(\d+)\s*[.\-:：)）]?\s*([A-Za-z])").expect("valid regex"));
    let mut seen = std::collections::HashSet::new();
    let mut pairs = Vec::new();
    for captures in regex.captures_iter(answer) {
        let Some(prompt) = captures
            .get(1)
            .and_then(|value| value.as_str().parse::<usize>().ok())
            .and_then(|value| value.checked_sub(1))
        else {
            continue;
        };
        let Some(letter) = captures
            .get(2)
            .and_then(|value| value.as_str().chars().next())
        else {
            continue;
        };
        let option = letter.to_ascii_uppercase() as usize - 'A' as usize;
        if prompt < prompt_count && option < option_count && seen.insert(prompt) {
            pairs.push((prompt, option));
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use unipus_browser::fake::{FakeDriver, FakeElement};

    #[test]
    fn finds_and_enters_publish_frame_then_returns_to_top_level() {
        let driver = FakeDriver::new();
        let frame = driver.add_element(FRAME_SELECTORS[0], FakeElement::new("iframe", ""));
        driver.add_element(GROUP_SELECTOR, FakeElement::new("section", ""));
        assert_eq!(PublishPlayer::find_frame(&driver), Some(frame));
        assert!(PublishPlayer::is_publish_page(&driver));
        assert!(driver.frames.lock().unwrap().is_empty());
    }

    #[test]
    fn frame_context_enters_and_resets_outer_scope() {
        let driver = FakeDriver::new();
        let frame = driver.add_element(FRAME_SELECTORS[0], FakeElement::new("iframe", ""));
        let depth = AtomicU32::new(0);
        {
            let mut context = PublishFrameContext::with_sleep(&driver, &depth, &|_| {});
            assert!(context.enter());
            assert_eq!(depth.load(Ordering::Acquire), 1);
            assert!(driver
                .frames
                .lock()
                .unwrap()
                .contains(&Frame::Element(frame)));
        }
        assert_eq!(depth.load(Ordering::Acquire), 0);
        assert!(driver.frames.lock().unwrap().is_empty());
    }

    #[test]
    fn button_text_collapses_whitespace_and_detects_submitted_state() {
        let driver = FakeDriver::new();
        let button = driver.add_element("button", FakeElement::new("button", "已 提交"));
        assert_eq!(PublishPlayer::button_text(&driver, button), "已提交");
        assert!(PublishPlayer::button_is_submitted(&driver, button));
    }

    #[test]
    fn group_types_are_classified_and_unknowns_are_retained() {
        assert_eq!(
            PublishQuestionParser::classify_group("multi_choice_group"),
            "choice"
        );
        assert_eq!(
            PublishQuestionParser::classify_group("writing_group"),
            "text"
        );
        assert_eq!(
            PublishQuestionParser::classify_group("never_seen"),
            "unknown"
        );
    }

    #[test]
    fn clean_text_limits_unicode_characters_and_collapses_whitespace() {
        assert_eq!(clean_text("甲 乙\n\n\n丙", Some(3)), "甲 乙");
        assert_eq!(
            clean_direction_title("3分 自动判题 题干 小题 2 提交"),
            "题干"
        );
    }

    #[test]
    fn scope_capture_propagates_page_error_and_selects_current_block() {
        let mut driver = FakeDriver::new();
        driver.on_script(|script, _| {
            if script == CAPTURE_VISIBLE_JS {
                return Ok(ScriptValue::Json(json!({
                    "document_url": "https://ipub.unipus.cn/book",
                    "start_anchor": "block-1",
                    "title": "当前题块",
                    "block_only": true
                })));
            }
            Ok(ScriptValue::Json(json!(true)))
        });
        let scope = PublishTaskScope::capture_visible(&driver).unwrap();
        let group = PublishQuestionGroup {
            element: ElementId(1),
            group_type: "single_choice_group".to_owned(),
            kind: "choice".to_owned(),
            visible: true,
        };
        assert_eq!(
            scope.select(&driver, std::slice::from_ref(&group)).unwrap(),
            vec![group]
        );
    }

    #[test]
    fn scope_rejects_changed_document_boundary() {
        let mut driver = FakeDriver::new();
        driver.on_script(|_, _| Ok(ScriptValue::Null));
        let scope = PublishTaskScope {
            document_url: "https://ipub.unipus.cn/book".to_owned(),
            ..PublishTaskScope::default()
        };
        assert!(scope.contains(&driver, ElementId(1)).is_err());
    }

    #[test]
    fn collects_groups_and_parses_choice_options() {
        let driver = FakeDriver::new();
        let group = driver.add_element(
            GROUP_SELECTOR,
            FakeElement::new("section", "Pick one")
                .attr("data-ipublish-question-group-type", "single_choice_group"),
        );
        let question = driver.add_child(
            group,
            QUESTION_SELECTOR,
            FakeElement::new("div", "Question stem").attr("data-question-id", "q1"),
        );
        let row = driver.add_child(
            question,
            "[class*='strongListView']",
            FakeElement::new("div", ""),
        );
        driver.add_child(row, "[class*='strongItem']", FakeElement::new("span", "A."));
        driver.add_child(
            row,
            ".editor-content",
            FakeElement::new("div", "choice text"),
        );

        let mut parser = PublishQuestionParser::new(&driver);
        let groups = parser.collect_groups();
        assert_eq!(groups.len(), 1);
        let questions = parser.parse_group(&groups[0], 1);
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].q_type, QuestionType::SingleChoice);
        assert_eq!(questions[0].options[0].letter, "A");
        assert_eq!(questions[0].options[0].text, "choice text");
    }

    #[test]
    fn question_type_attribute_selects_multiple_choice_and_active_option() {
        let driver = FakeDriver::new();
        let group = driver.add_element(
            GROUP_SELECTOR,
            FakeElement::new("section", "Choose all that apply")
                .attr("data-ipublish-question-group-type", "single_choice_group"),
        );
        let question = driver.add_child(
            group,
            QUESTION_SELECTOR,
            FakeElement::new("div", "Question stem")
                .attr("data-question-id", "q1")
                .attr("data-ipublish-question-type", "multiple_choice"),
        );
        let row = driver.add_child(
            question,
            "[class*='strongListView']",
            FakeElement::new("div", "").attr("class", "answer-active"),
        );
        let letter = driver.add_child(
            row,
            "[class*='strongItem']",
            FakeElement::new("span", "A.").attr("class", "strongItem"),
        );
        driver.add_child(
            row,
            ".editor-content",
            FakeElement::new("div", "choice text"),
        );

        let mut parser = PublishQuestionParser::new(&driver);
        let groups = parser.collect_groups();
        assert_eq!(groups.len(), 1);
        let questions = parser.parse_group(&groups[0], 1);
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].q_type, QuestionType::MultipleChoice);
        assert!(questions[0].options[0].is_selected);
        assert_eq!(questions[0].options[0].element, Some(letter.into()));
    }

    #[test]
    fn evaluation_choice_skips_an_already_selected_rating() {
        let driver = FakeDriver::new();
        let root = driver.add_element(".evaluation", FakeElement::new("div", ""));
        let first = driver.add_child(
            root,
            "[role='radio'][aria-posinset]",
            FakeElement::new("div", "1").attr("aria-checked", "true"),
        );
        let second = driver.add_child(
            root,
            "[role='radio'][aria-posinset]",
            FakeElement::new("div", "2").attr("aria-checked", "false"),
        );
        let question = Question {
            number: 1,
            text: "Rate this item".to_owned(),
            q_type: QuestionType::SingleChoice,
            element: Some(root.into()),
            options: vec![
                QuestionOption {
                    letter: "A".to_owned(),
                    text: "1".to_owned(),
                    element: Some(first.into()),
                    is_selected: true,
                },
                QuestionOption {
                    letter: "B".to_owned(),
                    text: "2".to_owned(),
                    element: Some(second.into()),
                    is_selected: false,
                },
            ],
            is_evaluation: true,
            ..Question::new(1, "", QuestionType::SingleChoice, None)
        };
        let stop = StopToken::new();
        let executor = PublishAnswerExecutor::new(&driver, &stop);
        assert!(executor.execute(&question, "A"));
    }

    #[test]
    fn link_answer_parser_keeps_valid_first_pair_for_each_prompt() {
        assert_eq!(
            parse_link_pairs("1. C\n2) A\n2. B\n4. A", 3, 3),
            vec![(0, 2), (1, 0)]
        );
    }

    #[test]
    fn already_submitted_group_is_recognized_without_clicking() {
        let driver = FakeDriver::new();
        let group = driver.add_element(GROUP_SELECTOR, FakeElement::new("section", ""));
        let button = driver.add_child(
            group,
            SUBMIT_SELECTOR,
            FakeElement::new("button", "重新作答"),
        );
        let stop = StopToken::new();
        let executor = PublishAnswerExecutor::new(&driver, &stop);
        assert!(executor.group_submitted(group));
        assert!(executor.submit(group, Duration::ZERO).unwrap());
        assert!(!driver
            .call_log()
            .iter()
            .any(|call| call == &format!("click #{}", button.0)));
    }
}
