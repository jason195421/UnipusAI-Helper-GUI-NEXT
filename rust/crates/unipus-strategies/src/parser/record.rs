//! 录音类策略（规格 §4.1 / §4.3 / §4.4 / §4.5 / §4.9）：
//! 角色扮演、词汇跟读、口语朗读、视频配音、录音题。
//!
//! 与 Python 版的差异：RecordItem 没有 needs_tts 字段，"是否需要 TTS"由 url 是否为空推导；
//! 视频配音 / 录音题脚本中的元素列表参数用 W3C 元素引用格式（见 scripts::element_list_arg）。

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;
use tracing::debug;
use unipus_browser::scripts::{RECORD_ITEMS_JS, VOCAB_CARD_JS};
use unipus_browser::{Driver, ElementId as WebEl, ScriptArg};
use unipus_core::model::{Question, QuestionType, RecordItem, SpeakingIntent, VideoCue};
use unipus_core::speaking::infer_speaking_intent;

use super::common::{
    collapse_spaces, head_chars, json_f64, json_i64, json_string, json_string_list, percent_decode,
    to_core,
};
use super::scripts::{element_list_arg, RECORD_PAGE_DIRECTIONS_JS, VIDEO_DUB_CUES_JS};
use super::{ParseContext, ParseStrategy};

/// 录音音频地址里的 name= 参数。
static AUDIO_NAME_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"name=([^&]*)").expect("常量正则必须合法"));
/// 录音音频地址里的 duration= 参数。
static AUDIO_DURATION_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"duration=([0-9.]+)").expect("常量正则必须合法"));

/// 取容器作为题目元素。
fn container_core(ctx: &ParseContext<'_>) -> Option<unipus_core::model::ElementId> {
    to_core(Some(ctx.container))
}

// ---------------------------------------------------------------------------
// 4.1 角色扮演
// ---------------------------------------------------------------------------

/// 角色扮演：容器带 .role-play-wrapper 即判定为录音题。
pub struct RolePlayStrategy;

impl ParseStrategy for RolePlayStrategy {
    fn name(&self) -> &'static str {
        "RolePlay"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        ctx.has(".role-play-wrapper")
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let text = if ctx.directions.is_empty() {
            "角色扮演录音".to_owned()
        } else {
            ctx.directions.clone()
        };
        let mut question =
            Question::new(ctx.number, text, QuestionType::Record, container_core(ctx));
        question.directions = ctx.directions.clone();
        question.record_items.push(RecordItem {
            role_play: true,
            text: "角色扮演".to_owned(),
            ..Default::default()
        });
        debug!(number = ctx.number, "识别为角色扮演");
        Some(question)
    }
}

// ---------------------------------------------------------------------------
// 4.3 词汇跟读
// ---------------------------------------------------------------------------

/// 词汇跟读：.vocabulary-wrapper 或 .vocContainer .vocWord。
pub struct VocabularyReadAloudStrategy;

impl ParseStrategy for VocabularyReadAloudStrategy {
    fn name(&self) -> &'static str {
        "VocabularyReadAloud"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        ctx.has(".vocabulary-wrapper") || ctx.has(".vocContainer .vocWord")
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let info = ctx
            .script_json(VOCAB_CARD_JS, &[ScriptArg::Element(ctx.container)])
            .unwrap_or(Value::Null);
        let word = json_string(&info, "word").trim().to_owned();
        let raw = json_string(&info, "audio");
        let url = raw.split('#').next().unwrap_or("").trim().to_owned();
        let name = if word.is_empty() {
            json_string(&info, "name")
        } else {
            word.clone()
        };
        let item = RecordItem {
            index: 0,
            url: url.clone(),
            name,
            duration: Some(json_f64(&info, "duration")),
            text: word.clone(),
            vocab: true,
            vocab_total: Some(json_i64(&info, "total").max(0) as usize),
            vocab_index: Some(json_i64(&info, "index").max(0) as usize),
            ..Default::default()
        };
        let mut text = if word.is_empty() {
            "词汇跟读".to_owned()
        } else {
            word.clone()
        };
        let definition = json_string(&info, "definition").trim().to_owned();
        if !definition.is_empty() {
            text.push('\n');
            text.push_str(&head_chars(&definition, 200));
        }
        if !ctx.directions.is_empty() {
            text = format!("{}\n{}", ctx.directions.trim(), text);
        }
        debug!(
            word = %word,
            has_audio = !url.is_empty(),
            index = ?item.vocab_index,
            total = ?item.vocab_total,
            "词汇跟读卡片"
        );
        let mut question = Question::new(
            ctx.number,
            head_chars(&text, 1200),
            QuestionType::Record,
            container_core(ctx),
        );
        question.directions = ctx.directions.clone();
        question.record_items.push(item);
        Some(question)
    }
}

// ---------------------------------------------------------------------------
// 4.4 口语朗读
// ---------------------------------------------------------------------------

/// 口语朗读文本的候选选择器（按顺序，首个长度 > 40 的文本即采用）。
const ORAL_TEXT_SELECTORS: [&str; 3] = [
    ".p-oral-aloud-sentence .component-htmlview",
    ".p-oral-aloud-content .component-htmlview",
    ".p-oral-aloud-sentence",
];

/// 口语朗读：容器带 .p-oral-aloud-button。
pub struct OralAloudStrategy;

impl ParseStrategy for OralAloudStrategy {
    fn name(&self) -> &'static str {
        "OralAloud"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        ctx.has(".p-oral-aloud-button")
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let mut found = String::new();
        'outer: for selector in ORAL_TEXT_SELECTORS {
            for node in ctx.find_all(selector) {
                let value = ctx.text(node);
                let stripped = value.trim();
                if stripped.chars().count() > 40 {
                    found = collapse_spaces(stripped);
                    break 'outer;
                }
            }
        }
        if found.is_empty() {
            return None;
        }
        let text = found;
        let mut question = Question::new(
            ctx.number,
            text.clone(),
            QuestionType::OralAloud,
            container_core(ctx),
        );
        question.directions = ctx.directions.clone();
        question.record_items.push(RecordItem {
            text,
            duration: Some(0.0),
            ..Default::default()
        });
        Some(question)
    }
}

// ---------------------------------------------------------------------------
// 4.5 视频配音
// ---------------------------------------------------------------------------

/// 视频配音行选择器。
pub const VIDEO_DUB_ROW_SELECTOR: &str = ".question-common-abs-reply > .item";
/// 视频配音容器选择器。
pub const VIDEO_DUB_CONTAINER_SELECTOR: &str = ".question-video-dub-pc";

/// 视频配音：带行条目且有录音按钮。
pub struct VideoDubStrategy;

impl ParseStrategy for VideoDubStrategy {
    fn name(&self) -> &'static str {
        "VideoDub"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        if ctx.find_all(VIDEO_DUB_ROW_SELECTOR).is_empty() {
            return false;
        }
        ctx.has(".ucomp-recorder .button-record, .record-button-group")
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let mut container = ctx.container;
        if ctx.find_all(VIDEO_DUB_ROW_SELECTOR).is_empty() {
            match ctx.find_first(VIDEO_DUB_CONTAINER_SELECTOR) {
                Some(inner) => container = inner,
                None => return None,
            }
        }
        let rows = find_all_in(ctx, container, VIDEO_DUB_ROW_SELECTOR);
        let cues = match ctx.driver.execute_script(
            VIDEO_DUB_CUES_JS,
            &[ScriptArg::Element(container), element_list_arg(&rows)],
        ) {
            Ok(value) => match value.into_json() {
                Value::Array(list) => list,
                _ => Vec::new(),
            },
            Err(err) => {
                debug!(error = %err, "读取配音时间点失败，按空结果处理");
                Vec::new()
            }
        };
        let mut items = Vec::new();
        for (idx, row) in rows.iter().enumerate() {
            let text = find_all_in(ctx, *row, ".component-htmlview")
                .first()
                .map(|node| ctx.text(*node).trim().to_owned())
                .unwrap_or_default();
            if text.is_empty() {
                continue;
            }
            let mut item = RecordItem {
                index: idx,
                text: text.clone(),
                name: text,
                duration: Some(0.0),
                element: to_core(Some(*row)),
                row_index: Some(idx),
                ..Default::default()
            };
            if let Some(cue @ Value::Object(_)) = cues.get(idx) {
                let url = json_string(cue, "url");
                item.url = url;
                let start = json_f64(cue, "start");
                let end = json_f64(cue, "end");
                item.video_cue = Some(VideoCue { start, end });
            }
            items.push(item);
        }
        if items.is_empty() {
            return None;
        }
        let title = format!("视频配音（共{}句）", items.len());
        let text = if ctx.directions.is_empty() {
            title
        } else {
            format!("【题目要求】{}\n\n{}", ctx.directions, title)
        };
        let mut question = Question::new(
            ctx.number,
            text,
            QuestionType::Record,
            to_core(Some(container)),
        );
        question.directions = ctx.directions.clone();
        question.record_items = items;
        Some(question)
    }
}

/// 在指定根元素下查找（容器被重新定位后使用）。
fn find_all_in(ctx: &ParseContext<'_>, root: WebEl, css: &str) -> Vec<WebEl> {
    match ctx.driver.find_elements_in(root, css) {
        Ok(list) => list,
        Err(err) => {
            debug!(error = %err, "查找元素失败，按空结果处理");
            Vec::new()
        }
    }
}

// ---------------------------------------------------------------------------
// 4.9 录音题
// ---------------------------------------------------------------------------

/// 录音题：限时开始按钮。
const TIMED_START_SELECTOR: &str = ".p-oral-personal-state-flow-wrapper .button-start";
/// 个人陈述容器。
const PERSONAL_STATE_SELECTOR: &str = ".p-oral-personal-state";
/// 个人陈述提示文本候选。
const PERSONAL_PROMPT_SELECTORS: [&str; 4] = [
    ".oral-personal-state-sentence-container .component-htmlview",
    ".oral-personal-state-oral-container .component-htmlview",
    ".oral-personal-state-sentence-container",
    ".oral-personal-state-oral-container",
];
/// 个人陈述提示（有按钮时的口语意图判定）。
const PERSONAL_PROMPT_COMBINED: &str =
    ".oral-personal-state-sentence-container, .oral-personal-state-oral-container";
/// 题干候选选择器。
const QUESTION_TEXT_SELECTORS: [&str; 7] = [
    ".oral-personal-state-sentence-container",
    ".component-htmlview",
    ".sentence-html-container",
    ".question-title",
    ".topic-title",
    ".layoutBody-title",
    ".direction-content",
];

/// 录音题（跟读 / 个人陈述 / 自由作答）。
pub struct RecordStrategy;

impl ParseStrategy for RecordStrategy {
    fn name(&self) -> &'static str {
        "Record"
    }

    fn can_parse(&self, ctx: &ParseContext<'_>) -> bool {
        if ctx.has(super::common::RECORD_BUTTON_SELECTOR) {
            return true;
        }
        if !ctx.find_record_buttons(Some(ctx.container)).is_empty() {
            return true;
        }
        ctx.has(TIMED_START_SELECTOR)
    }

    fn parse(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let buttons = ctx.find_record_buttons(Some(ctx.container));
        // 限时开始：容器是 .p-oral-personal-state 或自身类名含该标记，且带 .button-start
        let mut personal_state = ctx.find_all(PERSONAL_STATE_SELECTOR);
        if personal_state.is_empty()
            && ctx
                .attr(ctx.container, "class")
                .contains(PERSONAL_STATE_SELECTOR.trim_start_matches('.'))
        {
            personal_state.push(ctx.container);
        }
        let timed_start =
            !personal_state.is_empty() && !ctx.find_all(TIMED_START_SELECTOR).is_empty();
        if buttons.is_empty() && timed_start {
            return self.parse_timed_start(ctx);
        }
        if buttons.is_empty() {
            return None;
        }

        let metas = match ctx.driver.execute_script(
            RECORD_ITEMS_JS,
            &[
                ScriptArg::Element(ctx.container),
                element_list_arg(&buttons),
            ],
        ) {
            Ok(value) => match value.into_json() {
                Value::Array(list) => list,
                _ => Vec::new(),
            },
            Err(err) => {
                debug!(error = %err, "读取录音项失败，按空结果处理");
                Vec::new()
            }
        };

        let mut items = Vec::new();
        for (idx, button) in buttons.iter().enumerate() {
            let mut item = RecordItem {
                index: idx,
                element: to_core(Some(*button)),
                ..Default::default()
            };
            if let Some(info @ Value::Object(_)) = metas.get(idx) {
                let raw = {
                    let raw = json_string(info, "raw");
                    if raw.is_empty() {
                        json_string(info, "src")
                    } else {
                        raw
                    }
                };
                item.url = raw.split('#').next().unwrap_or("").trim().to_owned();
                if let Some(caps) = AUDIO_NAME_RE.captures(&raw) {
                    item.name = percent_decode(&caps[1]).trim().to_owned();
                }
                if let Some(caps) = AUDIO_DURATION_RE.captures(&raw) {
                    if let Ok(value) = caps[1].parse::<f64>() {
                        item.duration = Some(value);
                    }
                }
                item.lines = json_string_list(info, "lines")
                    .into_iter()
                    .map(|line| line.trim().to_owned())
                    .filter(|line| !line.is_empty())
                    .collect();
                item.text = json_string(info, "text").trim().to_owned();
                item.prompt = json_string(info, "prompt").trim().to_owned();
                let row_index = json_i64(info, "rowIndex");
                if row_index >= 0 {
                    item.row_index = Some(row_index as usize);
                }
                if item.name.is_empty() {
                    item.name = json_string(info, "name").trim().to_owned();
                }
            }
            if item.name.is_empty() {
                item.name = ctx.attr(*button, "title").trim().to_owned();
            }
            items.push(item);
        }
        if items.is_empty() {
            return None;
        }

        let directions = ctx.directions.clone();
        let text = question_text(ctx, &items, &directions);

        let personal_prompt = ctx.has(PERSONAL_PROMPT_COMBINED);
        let intent = if personal_prompt {
            Some(SpeakingIntent::Answer)
        } else {
            infer_speaking_intent(&directions)
        }
        .unwrap_or_else(|| {
            if items.iter().any(|entry| entry.vocab || entry.role_play) {
                SpeakingIntent::Read
            } else if items
                .iter()
                .any(|entry| !entry.url.trim().is_empty() || !entry.text.trim().is_empty())
            {
                SpeakingIntent::Read
            } else {
                SpeakingIntent::Unknown
            }
        });

        let mut question =
            Question::new(ctx.number, text, QuestionType::Record, container_core(ctx));
        question.directions = directions.clone();
        question.record_items = items;
        question.speaking_intent = Some(intent);
        question.recording_limit_seconds =
            ctx.recording_limit_for_element(ctx.container, &directions);
        Some(question)
    }
}

impl RecordStrategy {
    /// 限时开始的个人陈述：没有录音按钮，只有"开始"按钮。
    fn parse_timed_start(&self, ctx: &ParseContext<'_>) -> Option<Question> {
        let mut prompt = String::new();
        for selector in PERSONAL_PROMPT_SELECTORS {
            prompt = ctx
                .find_all(selector)
                .into_iter()
                .map(|node| ctx.text(node).trim().to_owned())
                .find(|value| !value.is_empty())
                .unwrap_or_default();
            if !prompt.is_empty() {
                break;
            }
        }
        if prompt.is_empty() {
            return None;
        }
        let directions = if ctx.directions.is_empty() {
            page_directions(ctx.driver)
        } else {
            ctx.directions.clone()
        };
        let limit = ctx.recording_limit_for_element(ctx.container, &directions);
        let mut question = Question::new(
            ctx.number,
            head_chars(&prompt, 1200),
            QuestionType::Record,
            container_core(ctx),
        );
        question.directions = directions.clone();
        question.record_items.push(RecordItem {
            duration: Some(0.0),
            prompt,
            timed_start: true,
            ..Default::default()
        });
        question.speaking_intent = Some(SpeakingIntent::Answer);
        question.recording_limit_seconds = limit;
        Some(question)
    }
}

/// 页面全部 Directions 文本（Python RecordStrategy._page_directions）。
pub fn page_directions(driver: &dyn Driver) -> String {
    match driver.execute_script(RECORD_PAGE_DIRECTIONS_JS, &[]) {
        Ok(value) => value.into_json().as_str().unwrap_or("").to_owned(),
        Err(err) => {
            debug!(error = %err, "读取页面 Directions 失败，按空结果处理");
            String::new()
        }
    }
}

/// 录音题题干：容器及两层祖先里的提示文本 + Directions（Python RecordStrategy._question_text）。
pub fn question_text(ctx: &ParseContext<'_>, items: &[RecordItem], directions: &str) -> String {
    let mut scopes = vec![ctx.container];
    for ancestor_css in [
        "div.oral-personal-state-wrapper",
        "div.question-abs-question",
    ] {
        if let Some(ancestor) = ctx.ancestor(ctx.container, ancestor_css) {
            scopes.push(ancestor);
        }
    }
    let mut candidates: Vec<String> = Vec::new();
    for scope in scopes {
        for selector in QUESTION_TEXT_SELECTORS {
            for node in find_all_in(ctx, scope, selector) {
                let value = ctx.text(node).trim().to_owned();
                if !value.is_empty() && !candidates.contains(&value) {
                    candidates.push(value);
                }
            }
        }
        if !candidates.is_empty() {
            break;
        }
    }
    if candidates.is_empty() {
        let body_text = ctx.container_text().trim().to_owned();
        if !body_text.is_empty() {
            candidates.push(body_text);
        }
    }
    if !directions.is_empty() {
        candidates.insert(0, directions.trim().to_owned());
    }
    let joined: Vec<&str> = candidates
        .iter()
        .map(String::as_str)
        .filter(|c| !c.is_empty())
        .collect();
    if !joined.is_empty() {
        return head_chars(&joined.join("\n"), 1200);
    }
    match items
        .first()
        .map(|item| item.name.trim())
        .filter(|name| !name.is_empty())
    {
        Some(name) => name.to_owned(),
        None => "录音题（跟读/自由作答）".to_owned(),
    }
}
