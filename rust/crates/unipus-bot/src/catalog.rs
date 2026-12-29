//! 课程目录（移植自 unipus_helper/course_catalog.py）。
//!
//! - 数据模型：目录行 TaskInfo（序列化字段名与 Python 字典键一致）、单元页签 UnitTab、
//!   READ_TASKS_JS 输出 RawTaskRow、页面状态 DirectoryPageState / UnitPanelState。
//! - 纯逻辑：单元标签解析、状态归类、展示文案、播放器地址解析、单元切换判定、
//!   学习记录 enrichment（计分标记 / 叶子 / 未关联警告）。
//! - 抓取通过 DirectoryBrowser（浏览器操作）与 CatalogSource（学习记录接口）注入，
//!   本模块不直接发请求、不依赖具体 Driver。
//! JS 常量 READ_TASKS_JS / UNIT_LABEL_JS / UNIT_PANEL_NAME_JS / VISIBLE_STATUS_PENDING_JS
//! 复用 unipus_browser::scripts 中的同名常量。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::grading::{
    attach_task_leaves, build_leaf_index, build_record_index, build_unit_names,
    format_unlinked_study_record_warnings, grading_text, score_text, LeafNode, StudyRecordResult,
    StudyUnit,
};

pub use unipus_browser::scripts::{
    READ_TASKS_JS, UNIT_LABEL_JS, UNIT_PANEL_NAME_JS, VISIBLE_STATUS_PENDING_JS,
};

/// 任务项选择器（TASK_ITEM_SELECTOR）。
pub const TASK_ITEM_SELECTOR: &str =
    r#"[class*="taskItemInnerLayout"], [class*="nodeItemInnerLayout"]"#;

/// 课程目录页前缀。
pub const DIRECTORY_URL_PREFIX: &str = "https://ucloud.unipus.cn/app/cmgt/resource-detail/";

/// 上传类任务的状态文案。
pub const NEEDS_UPLOAD_STATUS_TEXT: &str = "待上传";

/// 目录行状态（Python 的 status 字符串）。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Doing,
    Todo,
    Done,
    /// 跟读/录音等需手动上传的任务（_tab_failure_status 映射）。
    NeedsUpload,
    #[default]
    #[serde(other)]
    Unknown,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Doing => "doing",
            TaskStatus::Todo => "todo",
            TaskStatus::Done => "done",
            TaskStatus::NeedsUpload => "needs_upload",
            TaskStatus::Unknown => "unknown",
        }
    }

    /// 行状态文案（STATUS_TEXT，needs_upload 不在表内 → “未知”）。
    pub fn text(self) -> &'static str {
        crate::grading::row_status_text(self.as_str())
    }
}

/// 课程目录中的一行任务（Python 扫描结果 dict 的等价结构，键名保持一致）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskInfo {
    /// 工作台分配的行 id（task-N），未分配为空。
    pub id: String,
    pub l1_idx: usize,
    pub l2_idx: i32,
    pub l1_title: String,
    pub l2_title: String,
    pub display: String,
    pub is_l2: bool,
    pub is_compulsory: bool,
    pub unit_label: String,
    pub unit_is_preview: bool,
    pub section: String,
    pub status: TaskStatus,
    pub status_text: String,
    /// 任务名元素句柄（ElementId 内部值），由浏览器适配层填充。
    #[serde(rename = "_element")]
    pub element: Option<u64>,
    #[serde(rename = "_unit_idx")]
    pub unit_idx: usize,
    #[serde(rename = "_unit_id")]
    pub unit_id: String,
    #[serde(rename = "_section_title")]
    pub section_title: String,
    #[serde(rename = "_name_occurrence")]
    pub name_occurrence: usize,
    #[serde(rename = "_directory_url")]
    pub directory_url: String,
    // ---- 计分 enrichment（_enrich_task_grading）----
    pub is_scored: Option<bool>,
    pub score: Option<f64>,
    pub progress: Option<i64>,
    #[serde(rename = "_leaf_nodes")]
    pub leaf_nodes: Option<Vec<LeafNode>>,
    /// 求解器写入的叶子摘要对象（含 leaves / basisText 等键）。
    #[serde(rename = "_leaf_summary")]
    pub leaf_summary: Option<Value>,
    pub score_abnormal: bool,
    pub session_score: Option<f64>,
    pub upload_notes: Vec<String>,
    pub skip_reason: Option<String>,
    pub unverified_reason: Option<String>,
    pub unit_name: String,
}

impl Default for TaskInfo {
    fn default() -> Self {
        TaskInfo {
            id: String::new(),
            l1_idx: 0,
            l2_idx: -1,
            l1_title: String::new(),
            l2_title: String::new(),
            display: String::new(),
            is_l2: false,
            is_compulsory: false,
            unit_label: String::new(),
            unit_is_preview: false,
            section: String::new(),
            status: TaskStatus::Unknown,
            status_text: String::new(),
            element: None,
            unit_idx: 0,
            unit_id: String::new(),
            section_title: String::new(),
            name_occurrence: 0,
            directory_url: String::new(),
            is_scored: None,
            score: None,
            progress: None,
            leaf_nodes: None,
            leaf_summary: None,
            score_abnormal: false,
            session_score: None,
            upload_notes: Vec::new(),
            skip_reason: None,
            unverified_reason: None,
            unit_name: String::new(),
        }
    }
}

/// 课程目录页顶部的单元页签。
#[derive(Debug, Clone, PartialEq)]
pub struct UnitTab {
    pub index: usize,
    /// id-(.+)-tab 提取的单元 id，未命中为空。
    pub unit_id: String,
    pub label: String,
    pub display: String,
    pub is_preview: bool,
}

/// 章节内部页（level1 / level2）页签。
#[derive(Debug, Clone, PartialEq)]
pub struct LevelTab {
    pub title: String,
}

/// READ_TASKS_JS 的单行输出。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct RawTaskRow {
    pub index: Option<usize>,
    pub name: String,
    pub status: String,
    #[serde(deserialize_with = "de_bool")]
    pub compulsory: bool,
    pub section: String,
    /// 由适配层按 index 解析到的元素句柄。
    #[serde(skip)]
    pub element: Option<u64>,
}

fn de_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(false))
}

/// describe_directory_page_state 的 JS 输出。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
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
    /// 脚本返回 dict 时采用；否则回退到 driver 的 url/title（Python 的 fallback）。
    pub fn from_script_result(
        result: Option<&Value>,
        fallback_url: &str,
        fallback_title: &str,
    ) -> DirectoryPageState {
        if let Some(value) = result {
            if let Ok(state) = serde_json::from_value::<DirectoryPageState>(value.clone()) {
                return state;
            }
        }
        DirectoryPageState {
            url: fallback_url.to_string(),
            title: fallback_title.to_string(),
            ..DirectoryPageState::default()
        }
    }
}

/// select_course_unit 的 state_script 输出。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct UnitPanelState {
    pub active: bool,
    pub linked: bool,
    pub ready: bool,
    pub loading: bool,
    #[serde(rename = "taskCount")]
    pub task_count: usize,
    #[serde(rename = "pendingStatus")]
    pub pending_status: bool,
    pub signature: String,
}

// ---------------------------------------------------------------------------
// 浏览器端脚本（与 Python 源逐字一致；\\ 为 JS 字面量中的转义）
// ---------------------------------------------------------------------------

pub const DESCRIBE_DIRECTORY_PAGE_STATE_JS: &str = r#"
        const clean = t => (t || '').replace(/\s+/g, ' ').trim();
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
        };
    "#;

pub const SELECT_UNIT_STATE_JS: &str = r#"
        const tab = arguments[0];
        const visible = el => !!el && !!el.getClientRects().length;
        const clean = t => (t || '').replace(/\s+/g, ' ').trim();
        const cls = String(tab.className);
        const selected = tab.getAttribute('aria-selected');
        const active = selected === 'true' || (selected !== 'false' &&
            (/tabactive|slideractive/i.test(cls) ||
             !!tab.querySelector('[class*="sliderActive"]') ||
             /(?:^|[\s_-])(active|selected|current)(?:$|[\s_-])/i.test(cls)));
        const panelId = tab.getAttribute('aria-controls');
        const panel = panelId ? document.getElementById(panelId) :
            [...document.querySelectorAll('[aria-labelledby]')].find(
                el => tab.id && el.getAttribute('aria-labelledby') === tab.id);
        const root = panel || document;
        const tasks = [...root.querySelectorAll(
            '[class*="taskItemInnerLayout"], [class*="nodeItemInnerLayout"]')].filter(visible);
        const headers = [...root.querySelectorAll('.ant-collapse-header, [class*="unitTitle"], [class*="unitName"]')]
            .filter(el => visible(el) && !el.closest('[class*="unitTabScrollContainer"]'))
            .map(el => clean(el.innerText));
        const loading = [...root.querySelectorAll('.ant-spin-spinning, [aria-busy="true"]')].some(visible);
        const statuses = tasks.map(el => {
            const tip = el.querySelector(
                '[class*="nodePassStateTip"], [class*="taskPassStateTip"], [class*="PassStateTip"], [class*="passStateTip"]'
            ) || el.querySelector('[class*="taskStateContainer"], [class*="nodeStateContainer"]');
            return clean(tip && tip.innerText);
        });
        const isPlaceholderStatus = s => !s || /^(已锁定|加载中\.{0,3}|loading\.{0,3}|locked)$/i.test(s);
        const pendingStatus = statuses.length > 0 && statuses.every(isPlaceholderStatus);
        const taskSig = tasks.map(el => {
            const ds = el.dataset ? JSON.stringify(el.dataset) : '';
            return ds + '|' + el.innerHTML;
        }).join('\n');
        return {active, linked: !!panel, ready: (!panel || visible(panel)) && !loading && tasks.length > 0,
                loading, taskCount: tasks.length, pendingStatus,
                signature: headers.join('|') + '\n' + taskSig};
    "#;

pub const IS_ACTIVE_UNIT_JS: &str = r#"
                const el = arguments[0];
                if (el.getAttribute('aria-selected') === 'true') return true;
                if (el.getAttribute('aria-selected') === 'false') return false;
                const cls = String(el.className);

                if (/tabactive|slideractive/i.test(cls)) return true;
                if (el.querySelector('[class*="sliderActive"]')) return true;
                return /(?:^|[\s_-])(active|selected|current)(?:$|[\s_-])/i.test(cls);
            "#;

pub const EXTRACT_COURSE_TASK_SECTION_JS: &str = r#"
                const task = arguments[0];
                const clean = (text) => (text || '').replace(/\s+/g, ' ').trim();
                const root = task.closest('[class*="courses-unit"]') || task.parentElement;
                const taskText = clean(task.innerText);
                const sectionWords = /(section\s*[a-z]|language\s+focus|reading|listening|speaking|writing|grammar|vocabulary|pronunciation)/i;
                const headingSelectors = ['[class*="section"]', '[class*="title"]', '[class*="name"]', 'h1,h2,h3,h4,h5'];
                const headings = [];
                for (const selector of headingSelectors) {
                    for (const el of root.querySelectorAll(selector)) {
                        const text = clean(el.innerText);
                        if (!text || text === taskText || text.length > 80) continue;
                        if (sectionWords.test(text)) headings.push({ el, text });
                    }
                }
                const taskTop = task.getBoundingClientRect().top;
                const before = headings
                    .filter(item => item.el.getBoundingClientRect().top < taskTop)
                    .sort((a, b) => b.el.getBoundingClientRect().top - a.el.getBoundingClientRect().top)
                    .slice(0, 2)
                    .map(item => item.text)
                    .reverse();
                return [...new Set(before)].join(' / ');
            "#;

// ---------------------------------------------------------------------------
// 纯逻辑：标签 / 状态 / 展示文案
// ---------------------------------------------------------------------------

static UNIT_NUMBER_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)unit\s*([0-9]+)").expect("内置正则必须合法"));
static PREVIEW_WORDS_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)preview|intro|预备|预习|准备|starter|start\s*up").expect("内置正则必须合法")
});
static PREVIEW_WORDS_WITH_GUIDE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)preview|intro|预备|预习|准备|starter|start\s*up|导学")
        .expect("内置正则必须合法")
});
static PLACEHOLDER_UNIT_LABEL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[A-Za-z0-9\u4e00-\u9fff]").expect("内置正则必须合法"));
static DIGIT_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\d").expect("内置正则必须合法"));
static UNIT_TAB_ID_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"id-(.+)-tab").expect("内置正则必须合法"));

/// 目录行状态是否为占位（空 / 已锁定 / 加载中… / loading… / locked）。
pub fn is_placeholder_status(text: &str) -> bool {
    crate::grading::PLACEHOLDER_STATUS_PATTERN.is_match(text.trim())
}

/// 等价于 Python _is_placeholder_unit_label：不含字母数字汉字即视为占位。
pub fn is_placeholder_unit_label(label: &str) -> bool {
    !PLACEHOLDER_UNIT_LABEL_RE.is_match(label.trim())
}

/// 等价于 Python _parse_unit_label：返回 (展示名, 是否预备单元)。
pub fn parse_unit_label(label: &str) -> (String, bool) {
    let text = label.trim();
    if text.is_empty() {
        return ("其他单元".to_string(), false);
    }
    if let Some(m) = UNIT_NUMBER_RE.captures(text) {
        return (
            format!("Unit {}", m.get(1).map_or("", |m| m.as_str())),
            false,
        );
    }
    if PREVIEW_WORDS_RE.is_match(text) {
        return (format!("预备单元 · {}", text), true);
    }
    if !DIGIT_RE.is_match(text) {
        return (format!("预备单元 · {}", text), true);
    }
    (
        if text.is_empty() {
            "其他单元".to_string()
        } else {
            text.to_string()
        },
        false,
    )
}

/// 等价于 Python _status_key：doing > todo > done > unknown 的优先级。
pub fn status_key(text: &str) -> TaskStatus {
    let lowered = text.trim().to_lowercase();
    const DOING_WORDS: [&str; 19] = [
        "进行中",
        "学习中",
        "作答中",
        "未完成",
        "部分完成",
        "继续",
        "未通过",
        "未达标",
        "重做",
        "in progress",
        "ongoing",
        "incomplete",
        "failed",
        "not completed",
        "uncompleted",
        "unfinished",
        "not finished",
        "not passed",
        "",
    ];
    static NOT_COMPLETED_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"\bnot\s+(?:yet\s+)?(?:completed|finished|passed)\b").expect("内置正则必须合法")
    });
    static NOT_DONE_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"\bnot\s+(?:yet\s+)?done\b").expect("内置正则必须合法"));
    static DONE_WORDS_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"\b(?:completed|finished|passed|done)\b").expect("内置正则必须合法")
    });

    if DOING_WORDS
        .iter()
        .any(|kw| !kw.is_empty() && lowered.contains(kw))
        || NOT_COMPLETED_RE.is_match(&lowered)
    {
        return TaskStatus::Doing;
    }
    const TODO_WORDS: [&str; 11] = [
        "未开始",
        "未学习",
        "未做",
        "待学习",
        "待完成",
        "待作答",
        "not started",
        "unstarted",
        "to do",
        "not done",
        "undone",
    ];
    if TODO_WORDS.iter().any(|kw| lowered.contains(kw)) || NOT_DONE_RE.is_match(&lowered) {
        return TaskStatus::Todo;
    }
    const DONE_CN_WORDS: [&str; 7] = [
        "已完成",
        "完成",
        "已通过",
        "通过",
        "满分",
        "已提交",
        "已达标",
    ];
    if DONE_CN_WORDS.iter().any(|kw| lowered.contains(kw)) {
        return TaskStatus::Done;
    }
    if !NOT_DONE_RE.is_match(&lowered) && DONE_WORDS_RE.is_match(&lowered) {
        return TaskStatus::Done;
    }
    TaskStatus::Unknown
}

/// 等价于 Python _format_task_display：[必修]/[选修] · 单元 · 分节(去重) · 任务名 · 状态。
pub fn format_task_display(
    compulsory: bool,
    unit_name: &str,
    section: &str,
    name: &str,
    status_text: &str,
) -> String {
    let prefix = if compulsory { "[必修]" } else { "[选修]" };
    let section_parts: Vec<String> = section
        .split('/')
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect();
    let mut seen = HashSet::new();
    let mut section_parts: Vec<String> = section_parts
        .into_iter()
        .filter(|part| seen.insert(part.clone()))
        .collect();
    if section_parts
        .last()
        .is_some_and(|part| part.trim().eq_ignore_ascii_case(name.trim()))
    {
        section_parts.pop();
    }
    let section_text = section_parts.join(" / ");
    let mut parts = vec![prefix.to_string(), unit_name.to_string()];
    if !section_text.is_empty() {
        parts.push(section_text);
    }
    parts.push(name.to_string());
    let mut display = parts.join(" · ");
    if !status_text.is_empty() {
        display.push_str(&format!(" · {}", status_text));
    }
    display
}

// ---------------------------------------------------------------------------
// URL 解析（urlsplit / parse_qs 的最小实现）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UrlParts {
    pub scheme: String,
    pub hostname: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

fn percent_decode(text: &str, plus_as_space: bool) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() + 1 && i + 2 <= bytes.len() - 1 => {
                let hex = &text[i + 1..i + 3];
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 等价于 urlsplit：拆出 scheme / hostname（小写、去端口与 userinfo）/ path / query / fragment。
pub fn split_url(url: &str) -> UrlParts {
    let mut parts = UrlParts::default();
    let (before_fragment, fragment) = match url.find('#') {
        Some(pos) => (&url[..pos], &url[pos + 1..]),
        None => (url, ""),
    };
    parts.fragment = fragment.to_string();
    let (before_query, query) = match before_fragment.find('?') {
        Some(pos) => (&before_fragment[..pos], &before_fragment[pos + 1..]),
        None => (before_fragment, ""),
    };
    parts.query = query.to_string();
    let (scheme, rest) = match before_query.find("://") {
        Some(pos) => (before_query[..pos].to_lowercase(), &before_query[pos + 3..]),
        None => (String::new(), before_query),
    };
    parts.scheme = scheme;
    let (authority, path) = match rest.find('/') {
        Some(pos) => (&rest[..pos], &rest[pos..]),
        None => (rest, ""),
    };
    parts.path = path.to_string();
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        match stripped.find(']') {
            Some(end) => &stripped[..end],
            None => host_port,
        }
    } else if host_port.starts_with(':') {
        ""
    } else {
        match host_port.find(':') {
            Some(pos) => &host_port[..pos],
            None => host_port,
        }
    };
    parts.hostname = host.to_lowercase();
    parts
}

/// 等价于 parse_qs(...).get(key)[0]：返回该键的首个值（已解码）。
pub fn query_value(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.find('=') {
            Some(pos) => (&pair[..pos], &pair[pos + 1..]),
            None => (pair, ""),
        };
        if percent_decode(k, true) == key {
            return Some(percent_decode(v, true));
        }
    }
    None
}

/// 等价于 Python _player_directory_target：ucontent 播放器地址 → (courseResourceId, 单元 id)。
pub fn player_directory_target(route: &str) -> (String, String) {
    let parts = split_url(route);
    if parts.hostname != "ucontent.unipus.cn" {
        return (String::new(), String::new());
    }
    let fragment_query = parts
        .fragment
        .split_once('?')
        .map(|(_, query)| query)
        .unwrap_or("");
    let query = if parts.query.is_empty() {
        fragment_query
    } else {
        &parts.query
    };
    let mut resource = query_value(query, "courseResourceId")
        .unwrap_or_default()
        .trim()
        .to_string();
    if resource.is_empty() {
        if let Some(callback) = query_value(query, "sourceCallBackUrl") {
            let callback_query = split_url(&callback).query;
            resource = query_value(&callback_query, "courseResourceId")
                .unwrap_or_default()
                .trim()
                .to_string();
        }
    }
    if resource.is_empty() || !resource.chars().all(|c| c.is_ascii_digit()) {
        return (String::new(), String::new());
    }
    static COURSEWARE_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"/courseware/([^/]+)").expect("内置正则必须合法"));
    let route_fragment = parts.fragment.split('?').next().unwrap_or(&parts.fragment);
    let unit = COURSEWARE_RE
        .captures(route_fragment)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();
    (resource, unit)
}

/// 从课程目录 URL 取 courseResourceId（^/app/cmgt/resource-detail/(\d+)/?$ 且主机为 ucloud）。
pub fn directory_resource_id(route: &str) -> Option<String> {
    static RESOURCE_DETAIL_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^/app/cmgt/resource-detail/(\d+)/?$").expect("内置正则必须合法"));
    let parts = split_url(route);
    if parts.hostname != "ucloud.unipus.cn" {
        return None;
    }
    RESOURCE_DETAIL_RE
        .captures(&parts.path)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

/// 等价于 Python _resolve_unit_display：标签非占位且不重复时沿用；否则用面板名修正。
pub fn resolve_unit_display(
    display: &str,
    is_preview: bool,
    label: &str,
    duplicate_label: bool,
    panel_name: &str,
) -> (String, bool) {
    if !duplicate_label && !is_placeholder_unit_label(label) {
        return (display.to_string(), is_preview);
    }
    let panel_name = panel_name.trim();
    if panel_name.is_empty() {
        return (display.to_string(), is_preview);
    }
    if UNIT_NUMBER_RE.is_match(panel_name) {
        return parse_unit_label(panel_name);
    }
    (
        panel_name.to_string(),
        PREVIEW_WORDS_WITH_GUIDE_RE.is_match(panel_name),
    )
}

/// 从 id 属性提取单元 id（id-(.+)-tab）。
pub fn unit_id_from_tab_id(tab_id: &str) -> String {
    UNIT_TAB_ID_RE
        .captures(tab_id)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 单元切换判定（select_course_unit 的 ready 谓词，纯逻辑）
// ---------------------------------------------------------------------------

/// select_course_unit 的就绪判定器：把 WebDriverWait 的谓词做成可测试的纯状态机。
#[derive(Debug, Clone)]
pub struct UnitSwitchJudge {
    before: Option<UnitPanelState>,
    stable_since: Option<f64>,
    stable_same_signature_sec: f64,
}

impl UnitSwitchJudge {
    pub fn new(before: Option<UnitPanelState>, stable_same_signature_sec: f64) -> Self {
        UnitSwitchJudge {
            before,
            stable_since: None,
            stable_same_signature_sec,
        }
    }

    /// 评估一次 state_script 结果；now 为单调秒数。
    /// 返回 Some(true) 表示面板已就绪，Some(false) 继续等待，None 表示脚本返回非 dict。
    pub fn evaluate(
        &mut self,
        state: Option<&UnitPanelState>,
        now: f64,
        previous_items_all_gone: bool,
    ) -> Option<bool> {
        let Some(state) = state else {
            self.stable_since = None;
            return None;
        };
        let before = self.before.as_ref().cloned().unwrap_or_default();
        if !state.active || !state.ready {
            self.stable_since = None;
            return Some(false);
        }
        if before.active || state.linked || state.signature != before.signature {
            return Some(true);
        }
        if previous_items_all_gone {
            return Some(true);
        }
        match self.stable_since {
            None => {
                self.stable_since = Some(now);
                Some(false)
            }
            Some(since) => Some(now - since >= self.stable_same_signature_sec),
        }
    }

    /// 生成与 Python 一致的超时文案（切换Unit超时(...)）。
    pub fn timeout_message(&self, timeout: f64, last_state: Option<&UnitPanelState>) -> String {
        match last_state {
            Some(state) => format!(
                "切换Unit超时({timeout}s, active={active}, ready={ready}, tasks={tasks})",
                timeout = format_float_g(timeout),
                active = state.active,
                ready = state.ready,
                tasks = state.task_count
            ),
            None => format!("切换Unit超时({}s)", format_float_g(timeout)),
        }
    }
}

/// Python 的 :g 浮点格式（用于超时文案）。
pub fn format_float_g(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e6 {
        format!("{}", value as i64)
    } else {
        format!("{}", value)
    }
}

// ---------------------------------------------------------------------------
// 目录行构建（collect_unit 的纯逻辑部分）
// ---------------------------------------------------------------------------

/// 等价于 collect_unit 中把 READ_TASKS_JS 输出转为目录行的部分。
/// 返回 (目录行, 扫描日志文案)。
pub fn build_unit_tasks(
    info: &UnitTab,
    unit_display: &str,
    unit_is_preview: bool,
    directory_url: &str,
    rows: Vec<RawTaskRow>,
    element_count: usize,
) -> (Vec<TaskInfo>, String) {
    let visible_candidates = rows.len();
    let mut tabs = Vec::new();
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let name = row.name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        let element = match row.index {
            Some(index) if index < element_count => row.element.or(Some(index as u64)),
            _ => None,
        };
        let section_title = row.section.trim().to_string();
        let occurrence = *name_counts.entry(name.clone()).or_insert(0);
        name_counts.insert(name.clone(), occurrence + 1);
        let compulsory = row.compulsory;
        let status_text = row.status.trim().to_string();
        let display =
            format_task_display(compulsory, unit_display, &section_title, &name, &row.status);
        tabs.push(TaskInfo {
            l1_idx: tabs.len(),
            l2_idx: -1,
            l1_title: name,
            l2_title: section_title.clone(),
            display,
            is_l2: false,
            is_compulsory: compulsory,
            unit_label: unit_display.to_string(),
            unit_is_preview,
            section: section_title.clone(),
            status: status_key(&row.status),
            status_text,
            element,
            unit_idx: info.index,
            unit_id: info.unit_id.clone(),
            section_title,
            name_occurrence: occurrence,
            directory_url: directory_url.to_string(),
            ..TaskInfo::default()
        });
    }
    let hidden_candidates = element_count.saturating_sub(visible_candidates);
    let message = format!(
        "单元 {}：扫描到 {} 个任务（候选元素 {} 个，因 getClientRects()=0 跳过 {} 个）",
        unit_display,
        tabs.len(),
        element_count,
        hidden_candidates
    );
    (tabs, message)
}

/// 章节内部页回退（scan_tasks 的 level1/level2 分支）。
pub fn build_chapter_tabs(
    level1: &[LevelTab],
    level2_by_level1: &[Vec<LevelTab>],
) -> Vec<TaskInfo> {
    let mut tabs = Vec::new();
    for (l1_idx, l1_tab) in level1.iter().enumerate() {
        let level2 = level2_by_level1
            .get(l1_idx)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        if level2.is_empty() {
            tabs.push(TaskInfo {
                l1_idx,
                l2_idx: -1,
                l1_title: l1_tab.title.clone(),
                l2_title: String::new(),
                display: l1_tab.title.clone(),
                is_l2: false,
                is_compulsory: true,
                ..TaskInfo::default()
            });
        } else {
            for (l2_idx, l2_tab) in level2.iter().enumerate() {
                tabs.push(TaskInfo {
                    l1_idx,
                    l2_idx: l2_idx as i32,
                    l1_title: l1_tab.title.clone(),
                    l2_title: l2_tab.title.clone(),
                    display: format!("  - {}", l2_tab.title),
                    is_l2: true,
                    is_compulsory: true,
                    ..TaskInfo::default()
                });
            }
        }
    }
    tabs
}

/// 任务目录集合的筛选辅助。
pub struct TaskCatalog(pub Vec<TaskInfo>);

impl TaskCatalog {
    pub fn new(tasks: Vec<TaskInfo>) -> Self {
        TaskCatalog(tasks)
    }

    /// 扫描完成后的默认勾选：必修且未完成且可选（Python 扫描完成后的 _selected 规则）。
    pub fn default_selection(&self, exclude_ungraded: bool) -> Vec<String> {
        self.0
            .iter()
            .filter(|t| {
                t.is_compulsory
                    && t.status != TaskStatus::Done
                    && crate::grading::selectable_task(t, exclude_ungraded)
            })
            .map(|t| t.id.clone())
            .collect()
    }

    pub fn by_id(&self, id: &str) -> Option<&TaskInfo> {
        self.0.iter().find(|t| t.id == id)
    }

    pub fn by_unit(&self, unit_id: &str) -> Vec<&TaskInfo> {
        self.0.iter().filter(|t| t.unit_id == unit_id).collect()
    }

    /// 按单元分组（保持首次出现顺序）。
    pub fn unit_groups(&self) -> Vec<(String, Vec<&TaskInfo>)> {
        let mut order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, Vec<&TaskInfo>> = HashMap::new();
        for task in &self.0 {
            if !groups.contains_key(&task.unit_id) {
                order.push(task.unit_id.clone());
            }
            groups.entry(task.unit_id.clone()).or_default().push(task);
        }
        order
            .into_iter()
            .map(|key| {
                let items = groups.remove(&key).unwrap_or_default();
                (key, items)
            })
            .collect()
    }

    /// 状态统计 (done, doing, todo, unknown/其它)。
    pub fn status_counts(&self) -> BTreeMap<TaskStatus, usize> {
        let mut counts = BTreeMap::new();
        for task in &self.0 {
            *counts.entry(task.status).or_insert(0) += 1;
        }
        counts
    }
}

// ---------------------------------------------------------------------------
// 学习记录注入
// ---------------------------------------------------------------------------

/// 学习记录接口抽象（READ_GRADING_JS 在浏览器外完成同样的两步请求）。
pub trait CatalogSource {
    /// GET url（相对 ucloud.unipus.cn），返回解析后的 JSON；失败返回错误文案。
    fn fetch_json(&self, url: &str) -> Result<Value, String>;
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{:02X}", byte)),
        }
    }
    out
}

fn value_is_success(payload: &Value) -> Option<&Value> {
    if payload.get("code").and_then(Value::as_i64) == Some(1)
        && payload.get("success") != Some(&Value::Bool(false))
    {
        payload.get("value").filter(|v| !v.is_null())
    } else {
        None
    }
}

/// 等价于 READ_GRADING_JS：先取 user/info，再逐单元取 unitTaskSituation。
/// 与 JS 的差异：JS 并发请求；这里顺序请求。任何接口失败按 JS 语义计入 failed。
pub fn fetch_study_records(
    source: &dyn CatalogSource,
    resource: &str,
    unit_ids: &[String],
) -> Result<StudyRecordResult, String> {
    let mut result = StudyRecordResult::default();
    if resource.is_empty() || !resource.chars().all(|c| c.is_ascii_digit()) {
        result.failed = unit_ids.len();
        return Ok(result);
    }
    let info = source.fetch_json("/api/account/user/info")?;
    let user = value_is_success(&info)
        .and_then(|v| v.get("userInfo"))
        .filter(|u| !u.is_null());
    let (app_user_id, sso_id) = match user {
        Some(u) => (
            u.get("appUserId").filter(|v| !v.is_null()).map(text_of),
            u.get("ssoId").filter(|v| !v.is_null()).map(text_of),
        ),
        None => (None, None),
    };
    match (app_user_id, sso_id) {
        (Some(app_user_id), Some(sso_id)) if !app_user_id.is_empty() && !sso_id.is_empty() => {
            for unit in unit_ids {
                let url = format!(
                    "/api/tla/learningDetail/studyRecord/unitTaskSituation?id={}&nodeId={}&appUserId={}&ssoId={}",
                    percent_encode(resource),
                    percent_encode(unit),
                    percent_encode(&app_user_id),
                    percent_encode(&sso_id)
                );
                let ok = source.fetch_json(&url).ok().and_then(|payload| {
                    value_is_success(&payload)?.get("list")?.as_array().cloned()
                });
                match ok {
                    Some(tree) => result.units.push(StudyUnit {
                        unit_id: unit.clone(),
                        tree,
                    }),
                    None => result.failed += 1,
                }
            }
        }
        _ => result.failed = unit_ids.len(),
    }
    Ok(result)
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// 等价于 Python _enrich_task_grading：读取计分标记、归属叶子、修正预备单元名、追加展示文案，
/// 返回 gui 日志文案列表（与 Python gui_log_queue 中的顺序一致）。
pub fn enrich_task_grading(
    tasks: &mut [TaskInfo],
    route: &str,
    source: Option<&dyn CatalogSource>,
) -> Vec<String> {
    let mut messages = Vec::new();
    let mut units: Vec<StudyUnit> = Vec::new();
    let resource = directory_resource_id(route);
    let unit_ids: Vec<String> = {
        let mut seen = HashSet::new();
        tasks
            .iter()
            .map(|t| t.unit_id.clone())
            .filter(|id| !id.is_empty() && seen.insert(id.clone()))
            .collect()
    };
    if let Some(resource) = resource.filter(|_| !unit_ids.is_empty()) {
        messages.push("正在读取学习记录中的计分标记...".to_string());
        match source.map(|s| fetch_study_records(s, &resource, &unit_ids)) {
            Some(Ok(result)) => units = result.units,
            Some(Err(_)) | None => {
                messages.push("学习记录计分标记读取失败，保留任务并标记为计分未知".to_string())
            }
        }
    }
    let index = build_record_index(&units);
    let leaf_index = build_leaf_index(&units);
    let unit_names = build_unit_names(&units);
    let before_status_texts: Vec<String> = tasks.iter().map(|t| t.status_text.clone()).collect();
    let before_unit_labels: Vec<String> = tasks.iter().map(|t| t.unit_label.clone()).collect();
    crate::grading::assign_task_records(tasks, &index);
    attach_task_leaves(tasks, &leaf_index);
    let leaf_rows = tasks.iter().filter(|t| t.leaf_nodes.is_some()).count();
    let empty_rows = tasks
        .iter()
        .filter(|t| t.leaf_nodes.as_ref().map(|l| l.is_empty()).unwrap_or(false))
        .count();
    let unmapped = tasks.iter().filter(|t| t.leaf_nodes.is_none()).count();
    if !leaf_index.is_empty() {
        messages.push(format!(
            "叶子映射：{} 个任务行有子任务点，{} 个无叶子，{} 个未匹配",
            leaf_rows, empty_rows, unmapped
        ));
    }
    for (tab, (old_status_text, old_unit_label)) in tasks
        .iter_mut()
        .zip(before_status_texts.iter().zip(before_unit_labels.iter()))
    {
        let raw_unit_label = tab.unit_label.clone();
        if let Some(rest) = raw_unit_label.strip_prefix("预备单元 · ") {
            if is_placeholder_unit_label(rest) {
                if let Some(api_unit_name) = unit_names.get(&tab.unit_id) {
                    if UNIT_NUMBER_RE.is_match(api_unit_name) {
                        let (parsed_name, parsed_preview) = parse_unit_label(api_unit_name);
                        tab.unit_label = parsed_name;
                        tab.unit_is_preview = parsed_preview;
                    } else {
                        tab.unit_label = api_unit_name.clone();
                        tab.unit_is_preview = PREVIEW_WORDS_WITH_GUIDE_RE.is_match(api_unit_name);
                    }
                }
            }
        }
        if tab.status_text != *old_status_text || tab.unit_label != *old_unit_label {
            tab.display = format_task_display(
                tab.is_compulsory,
                &tab.unit_label,
                &tab.section,
                &tab.l1_title,
                &tab.status_text,
            );
        }
        tab.display
            .push_str(&format!(" · {}", grading_text(tab.is_scored)));
        if let Some(score) = tab.score {
            tab.display
                .push_str(&format!(" · 已有 {} 分", score_text(Some(score))));
        }
    }
    let ungraded = tasks.iter().filter(|t| t.is_scored == Some(false)).count();
    let unknown = tasks.iter().filter(|t| t.is_scored.is_none()).count();
    let graded = tasks.iter().filter(|t| t.score.is_some()).count();
    let mut line = format!(
        "计分标记：计分 {}，不计分 {}，未知 {}",
        tasks.len().saturating_sub(ungraded + unknown),
        ungraded,
        unknown
    );
    if unknown > 0 {
        line.push_str("；未知任务不会被排除，请按需检查学习记录");
    }
    messages.push(line);
    if graded > 0 {
        messages.push(format!("学习记录里已有 {} 个任务带分数", graded));
    }
    messages.extend(format_unlinked_study_record_warnings(
        &crate::grading::find_unlinked_study_records(&units, tasks, Some(&unit_names)),
        2,
    ));
    messages
}

// ---------------------------------------------------------------------------
// 目录扫描编排（浏览器操作通过 trait 注入）
// ---------------------------------------------------------------------------

/// 目录扫描需要的浏览器操作。实现方负责把这些调用映射到具体 Driver。
pub trait DirectoryBrowser: CatalogSource {
    fn current_url(&self) -> String;
    fn navigate(&mut self, url: &str) -> Result<(), String>;
    /// solver._is_publish_page()
    fn is_publish_page(&self) -> bool;
    /// 扫描停止标记（stop_event.is_set()）
    fn is_stopped(&self) -> bool;
    /// 等待 [class*="unitTabScrollContainer"] 出现并返回其 ":scope > *" 子页签（UNIT_LABEL_JS / id）。
    fn unit_tabs(&self) -> Result<Vec<UnitTab>, String>;
    /// 当前激活的单元页签索引（_is_active_unit）。
    fn active_unit_index(&self, tabs: &[UnitTab]) -> Option<usize>;
    /// UNIT_PANEL_NAME_JS
    fn unit_panel_name(&self) -> String;
    /// 点击单元页签并等待就绪（select_course_unit，settle_timeout=3.0）；失败返回错误文案。
    fn select_unit(&mut self, tab: &UnitTab) -> Result<(), String>;
    /// _wait_visible_statuses_settled
    fn wait_visible_statuses_settled(&self) -> Result<(), String>;
    /// READ_TASKS_JS
    fn read_tasks(&self) -> Result<Vec<RawTaskRow>, String>;
    /// 当前 TASK_ITEM_SELECTOR 元素数量。
    fn task_item_count(&self) -> usize;
    fn wait(&self, duration: Duration);
    /// 章节内部页（_get_level1_tabs）
    fn level1_tabs(&self) -> Vec<LevelTab>;
    /// 点击 level1 页签，返回是否成功。
    fn click_level1(&mut self, index: usize) -> bool;
    /// _get_level2_tabs（在 click_level1 之后调用）
    fn level2_tabs(&self) -> Vec<LevelTab>;
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        text.chars().take(limit).collect()
    }
}

#[derive(Debug, PartialEq)]
enum CollectError {
    Stopped,
    UnitNotReady,
    Other(String),
}

fn collect_unit(
    browser: &mut dyn DirectoryBrowser,
    info: &UnitTab,
    click_tab: bool,
    label_counts: &HashMap<String, usize>,
    directory_url: &str,
    tabs: &mut Vec<TaskInfo>,
    log: &mut Vec<String>,
) -> Result<(), CollectError> {
    if browser.is_stopped() {
        return Err(CollectError::Stopped);
    }
    if click_tab {
        if let Err(_err) = browser.select_unit(info) {
            if browser.is_stopped() {
                return Err(CollectError::Stopped);
            }
            return Err(CollectError::UnitNotReady);
        }
    } else if let Err(CollectError::Stopped) = browser
        .wait_visible_statuses_settled()
        .map_err(|_| CollectError::Stopped)
    {
        return Err(CollectError::Stopped);
    }
    let duplicate_label = label_counts.get(&info.label).copied().unwrap_or(0) > 1;
    let (unit_display, unit_is_preview) = resolve_unit_display(
        &info.display,
        info.is_preview,
        &info.label,
        duplicate_label,
        &browser.unit_panel_name(),
    );
    let rows = browser.read_tasks().map_err(CollectError::Other)?;
    let element_count = browser.task_item_count();
    let (new_tabs, scan_message) = build_unit_tasks(
        info,
        &unit_display,
        unit_is_preview,
        directory_url,
        rows,
        element_count,
    );
    log.push(scan_message.clone());
    tracing::info!("{}", scan_message);
    tabs.extend(new_tabs);
    Ok(())
}

/// 等价于 Python _scan_course_directory。
pub fn scan_course_directory(
    browser: &mut dyn DirectoryBrowser,
    current_unit_only: bool,
    log: &mut Vec<String>,
) -> Vec<TaskInfo> {
    if browser.is_stopped() {
        log.push("课程目录扫描已停止".to_string());
        return Vec::new();
    }
    let mut tabs: Vec<TaskInfo> = Vec::new();
    let mut is_publish = false;
    let mut resource = String::new();
    let mut navigated_to_directory = false;

    let attempt: Result<(), String> = (|| {
        is_publish = browser.is_publish_page();
        let route = browser.current_url();
        let (res, player_unit) = player_directory_target(&route);
        resource = res;
        if is_publish && resource.is_empty() {
            return Err("播放器地址缺少 courseResourceId，无法定位课程目录".to_string());
        }
        if current_unit_only && player_unit.is_empty() && (is_publish || !resource.is_empty()) {
            return Err("播放器地址缺少单元标识，无法确认当前单元".to_string());
        }
        if is_publish || !resource.is_empty() {
            log.push("从播放器返回本教材课程目录，读取任务列表".to_string());
            navigated_to_directory = true;
            browser.navigate(&format!("{}{}", DIRECTORY_URL_PREFIX, resource))?;
        }
        let unit_tabs = browser.unit_tabs()?;
        log.push(format!("课程目录页，找到 {} 个 Unit", unit_tabs.len()));

        let mut label_counts: HashMap<String, usize> = HashMap::new();
        for tab in &unit_tabs {
            *label_counts.entry(tab.label.clone()).or_insert(0) += 1;
        }
        let mut active_index = browser.active_unit_index(&unit_tabs);
        if current_unit_only && !player_unit.is_empty() {
            // 与 Python 比较 id 属性 == f"id-{player_unit}-tab" 等价
            active_index = unit_tabs.iter().position(|tab| tab.unit_id == player_unit);
            if active_index.is_none() {
                return Err("课程目录中找不到播放器当前单元".to_string());
            }
        }
        let directory_url = browser.current_url();

        if current_unit_only {
            let info = active_index
                .map(|i| unit_tabs[i].clone())
                .unwrap_or(UnitTab {
                    index: 0,
                    unit_id: String::new(),
                    label: String::new(),
                    display: "当前单元".into(),
                    is_preview: false,
                });
            log.push(format!(
                "仅扫描当前单元: {}（不切换其它单元）",
                info.display
            ));
            collect_unit(
                browser,
                &info,
                !player_unit.is_empty(),
                &label_counts,
                &directory_url,
                &mut tabs,
                log,
            )
            .map_err(|e| match e {
                CollectError::Other(e) => e,
                CollectError::Stopped => "扫描已停止".to_string(),
                CollectError::UnitNotReady => "单元未确认加载完成".to_string(),
            })?;
        } else {
            for info in &unit_tabs {
                if browser.is_stopped() {
                    return Err("扫描已停止".to_string());
                }
                match collect_unit(
                    browser,
                    info,
                    true,
                    &label_counts,
                    &directory_url,
                    &mut tabs,
                    log,
                ) {
                    Ok(()) => {}
                    Err(CollectError::Stopped) => return Err("扫描已停止".to_string()),
                    Err(CollectError::UnitNotReady) => {
                        log.push(format!("单元 {} 未确认加载完成，跳过扫描", info.display))
                    }
                    Err(CollectError::Other(e)) => return Err(e),
                }
            }
        }
        Ok(())
    })();

    if let Err(error) = attempt {
        if browser.is_stopped() {
            log.push("课程目录扫描已停止".to_string());
            return Vec::new();
        }
        if is_publish || !resource.is_empty() {
            if navigated_to_directory {
                log.push(format!(
                    "已从播放器跳转至课程目录页，但目录加载失败: {}（请确认目录页就绪后重试）",
                    truncate(&error, 100)
                ));
            } else {
                log.push(format!("播放器任务扫描失败: {}", truncate(&error, 100)));
            }
        }
        tracing::debug!("课程目录扫描未命中: {}", error);
    }
    if !tabs.is_empty() && !browser.is_stopped() {
        let route = browser.current_url();
        log.extend(enrich_task_grading(&mut tabs, &route, Some(browser)));
    }
    tabs
}

/// 等价于 Python scan_tasks：先扫课程目录，无结果且允许时回退章节内部页。
pub fn scan_tasks(
    browser: &mut dyn DirectoryBrowser,
    current_unit_only: bool,
    log: &mut Vec<String>,
) -> Vec<TaskInfo> {
    let tabs = scan_course_directory(browser, current_unit_only, log);
    if !tabs.is_empty() {
        log.push(format!("课程目录页发现 {} 个任务", tabs.len()));
        return tabs;
    }
    if current_unit_only || browser.is_stopped() {
        return Vec::new();
    }
    let mut tabs = Vec::new();
    let level1 = browser.level1_tabs();
    for (l1_idx, l1_tab) in level1.iter().enumerate() {
        if !browser.click_level1(l1_idx) {
            continue;
        }
        browser.wait(Duration::from_millis(1200));
        let level2 = browser.level2_tabs();
        if level2.is_empty() {
            tabs.push(TaskInfo {
                l1_idx,
                l2_idx: -1,
                l1_title: l1_tab.title.clone(),
                l2_title: String::new(),
                display: l1_tab.title.clone(),
                is_l2: false,
                is_compulsory: true,
                ..TaskInfo::default()
            });
        } else {
            for (l2_idx, l2_tab) in level2.iter().enumerate() {
                tabs.push(TaskInfo {
                    l1_idx,
                    l2_idx: l2_idx as i32,
                    l1_title: l1_tab.title.clone(),
                    l2_title: l2_tab.title.clone(),
                    display: format!("  - {}", l2_tab.title),
                    is_l2: true,
                    is_compulsory: true,
                    ..TaskInfo::default()
                });
            }
        }
    }
    log.push(format!("章节内部页发现 {} 个任务", tabs.len()));
    tabs
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(index: usize, name: &str, status: &str, compulsory: bool, section: &str) -> RawTaskRow {
        RawTaskRow {
            index: Some(index),
            name: name.into(),
            status: status.into(),
            compulsory,
            section: section.into(),
            element: None,
        }
    }

    fn unit_tab(index: usize, id: &str, label: &str) -> UnitTab {
        let (display, is_preview) = parse_unit_label(label);
        UnitTab {
            index,
            unit_id: id.into(),
            label: label.into(),
            display,
            is_preview,
        }
    }

    // tests/test_core_modules.py::test_parse_unit_label
    #[test]
    fn test_parse_unit_label() {
        assert_eq!(
            parse_unit_label("Unit 3 Food"),
            ("Unit 3".to_string(), false)
        );
        assert_eq!(parse_unit_label("unit12"), ("Unit 12".to_string(), false));
        assert_eq!(
            parse_unit_label("  Preview  "),
            ("预备单元 · Preview".to_string(), true)
        );
        assert_eq!(
            parse_unit_label("导学"),
            ("预备单元 · 导学".to_string(), true)
        );
        assert_eq!(
            parse_unit_label("Introduction"),
            ("预备单元 · Introduction".to_string(), true)
        );
        assert_eq!(parse_unit_label(""), ("其他单元".to_string(), false));
        assert_eq!(parse_unit_label("Week 3"), ("Week 3".to_string(), false));
        assert!(is_placeholder_unit_label(" · "));
        assert!(!is_placeholder_unit_label("Unit 1"));
    }

    // tests/test_core_modules.py::test_player_directory_target
    #[test]
    fn test_player_directory_target() {
        let url =
            "https://ucontent.unipus.cn/courseware?courseResourceId=20000980824#/courseware/unit1";
        assert_eq!(
            player_directory_target(url),
            ("20000980824".to_string(), "unit1".to_string())
        );
        let callback = "https://ucontent.unipus.cn/#/courseware/u5?sourceCallBackUrl=https%3A%2F%2Fucloud.unipus.cn%2Fapp%2Fcmgt%2Fresource-detail%2F12345%3FcourseResourceId%3D12345";
        assert_eq!(
            player_directory_target(callback),
            ("12345".to_string(), "u5".to_string())
        );
        assert_eq!(
            player_directory_target("https://ucloud.unipus.cn/home"),
            (String::new(), String::new())
        );
        assert_eq!(
            player_directory_target("https://ucontent.unipus.cn/?courseResourceId=abc"),
            (String::new(), String::new())
        );
        assert_eq!(
            split_url("HTTPS://Example.COM:443/a/b?x=1#frag").hostname,
            "example.com"
        );
        assert_eq!(query_value("b=2&a=1&a=3", "a").as_deref(), Some("1"));
        assert_eq!(query_value("q=a%20b+c", "q").as_deref(), Some("a b c"));
    }

    // tests/test_core_modules.py::test_format_task_display_deduplicates_sections
    #[test]
    fn test_format_task_display_deduplicates_sections() {
        assert_eq!(
            format_task_display(true, "Unit 1", "Reading / Reading", "Task A", "已完成"),
            "[必修] · Unit 1 · Reading · Task A · 已完成"
        );
        assert_eq!(
            format_task_display(false, "Unit 1", "Reading / Task A", "task a", ""),
            "[选修] · Unit 1 · Reading · task a"
        );
        assert_eq!(
            format_task_display(true, "Unit 1", "", "Task A", ""),
            "[必修] · Unit 1 · Task A"
        );
    }

    // tests/test_core_modules.py::test_status_key_handles_negations_and_chinese_english
    #[test]
    fn test_status_key_handles_negations_and_chinese_english() {
        assert_eq!(status_key("进行中"), TaskStatus::Doing);
        assert_eq!(status_key("未达标"), TaskStatus::Doing);
        assert_eq!(status_key("Not Completed"), TaskStatus::Doing);
        assert_eq!(status_key("not yet finished"), TaskStatus::Doing);
        assert_eq!(status_key("Not Done"), TaskStatus::Todo);
        assert_eq!(status_key("未开始"), TaskStatus::Todo);
        assert_eq!(status_key("已完成"), TaskStatus::Done);
        assert_eq!(status_key("Done"), TaskStatus::Done);
        assert_eq!(status_key("Passed"), TaskStatus::Done);
        assert_eq!(status_key("locked"), TaskStatus::Unknown);
        assert_eq!(status_key(""), TaskStatus::Unknown);
        assert_eq!(TaskStatus::NeedsUpload.as_str(), "needs_upload");
        assert_eq!(TaskStatus::NeedsUpload.text(), "未知");
        assert_eq!(TaskStatus::Doing.text(), "进行中");
        assert!(is_placeholder_status("加载中..."));
        assert!(is_placeholder_status("Loading.."));
        assert!(!is_placeholder_status("进行中"));
    }

    // _resolve_unit_display：重复/占位标签用面板名修正
    #[test]
    fn test_resolve_unit_display_uses_panel_name_for_duplicates() {
        assert_eq!(
            resolve_unit_display("Unit 1", false, "Unit 1", false, "Unit 2"),
            ("Unit 1".to_string(), false)
        );
        assert_eq!(
            resolve_unit_display("预备单元 · ", true, "", true, "Unit 2 Reading"),
            ("Unit 2".to_string(), false)
        );
        assert_eq!(
            resolve_unit_display("Unit 1", false, "Unit 1", true, "导学 Intro"),
            ("导学 Intro".to_string(), true)
        );
        assert_eq!(
            resolve_unit_display("Unit 1", false, "Unit 1", true, ""),
            ("Unit 1".to_string(), false)
        );
        assert_eq!(unit_id_from_tab_id("id-unit3-tab"), "unit3");
        assert_eq!(unit_id_from_tab_id("tab"), "");
    }

    // collect_unit 纯逻辑：行名去重计数、跳过空名、扫描日志文案
    #[test]
    fn test_build_unit_tasks_counts_and_scan_message() {
        let info = unit_tab(1, "u1", "Unit 1");
        let rows = vec![
            row(0, "Task A", "已完成", true, "Reading"),
            row(1, "", "进行中", false, "Reading"),
            row(2, "Task A", "进行中", true, "Reading"),
            row(3, "Task B", "locked", false, ""),
        ];
        let (tabs, message) = build_unit_tasks(
            &info,
            "Unit 1",
            false,
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/1",
            rows,
            6,
        );
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs[0].name_occurrence, 0);
        assert_eq!(tabs[1].name_occurrence, 1);
        assert_eq!(tabs[1].l1_idx, 1);
        assert_eq!(tabs[0].status, TaskStatus::Done);
        assert_eq!(tabs[1].status, TaskStatus::Doing);
        assert_eq!(
            tabs[0].display,
            "[必修] · Unit 1 · Reading · Task A · 已完成"
        );
        assert_eq!(tabs[0].unit_id, "u1");
        assert_eq!(tabs[0].element, Some(0));
        assert_eq!(
            message,
            "单元 Unit 1：扫描到 3 个任务（候选元素 6 个，因 getClientRects()=0 跳过 2 个）"
        );
    }

    // tests/test_core_modules.py::test_describe_directory_page_state_falls_back_when_script_fails
    #[test]
    fn test_describe_directory_page_state_falls_back_when_script_fails() {
        let state =
            DirectoryPageState::from_script_result(None, "https://ucloud.unipus.cn/x", "Course");
        assert_eq!(state.url, "https://ucloud.unipus.cn/x");
        assert_eq!(state.title, "Course");
        assert_eq!(state.task_count, 0);
        assert!(!state.spinning);
        let value = json!({"url": "u", "title": "t", "ready_state": "complete", "body_head": "b", "unit_count": 2, "task_count": 5, "spinning": true});
        let state = DirectoryPageState::from_script_result(Some(&value), "fallback", "");
        assert_eq!(state.unit_count, 2);
        assert_eq!(state.task_count, 5);
        assert!(state.spinning);
        let state =
            DirectoryPageState::from_script_result(Some(&json!("not a dict")), "fallback", "");
        assert_eq!(state.url, "fallback");
    }

    // tests/test_core_modules.py::test_enrich_task_grading_logs_unlinked_compulsory_warnings
    #[test]
    fn test_enrich_task_grading_logs_unlinked_compulsory_warnings() {
        struct FakeSource;
        impl CatalogSource for FakeSource {
            fn fetch_json(&self, url: &str) -> Result<Value, String> {
                if url.starts_with("/api/account/user/info") {
                    return Ok(
                        json!({"code": 1, "success": true, "value": {"userInfo": {"appUserId": 7, "ssoId": "s1"}}}),
                    );
                }
                Ok(json!({"code": 1, "value": {"list": [
                    {"nodeId": "u1", "role": "unit", "name": "Unit 1 Reading", "children": [
                        {"role": "section", "name": "Reading", "children": [
                            {"role": "node", "name": "Task A", "children": [
                                {"nodeId": 1, "role": "task", "name": "Part", "scoreTaskFlag": true, "score": 88, "finishProgress": 100}
                            ]},
                            {"nodeId": 2, "role": "task", "name": "Mobile Only", "scoreTaskFlag": true, "finishProgress": 10}
                        ]}
                    ]}
                ]}}))
            }
        }
        let mut tasks = vec![TaskInfo {
            l1_title: "Task A".into(),
            section: "Reading".into(),
            unit_id: "u1".into(),
            unit_label: "预备单元 · ".into(),
            status: TaskStatus::Unknown,
            status_text: "locked".into(),
            ..TaskInfo::default()
        }];
        let messages = enrich_task_grading(
            &mut tasks,
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/99/",
            Some(&FakeSource),
        );
        assert_eq!(tasks[0].status, TaskStatus::Done);
        assert_eq!(tasks[0].status_text, "已完成");
        assert_eq!(tasks[0].is_scored, Some(true));
        assert_eq!(tasks[0].score, Some(88.0));
        assert_eq!(tasks[0].unit_label, "Unit 1");
        assert_eq!(tasks[0].leaf_nodes.as_ref().map(|l| l.len()), Some(1));
        assert!(messages.contains(&"正在读取学习记录中的计分标记...".to_string()));
        assert!(messages
            .contains(&"叶子映射：1 个任务行有子任务点，0 个无叶子，0 个未匹配".to_string()));
        assert!(messages.contains(&"计分标记：计分 1，不计分 0，未知 0".to_string()));
        assert!(messages.contains(&"学习记录里已有 1 个任务带分数".to_string()));
        assert!(messages.iter().any(|m| m.starts_with(
            "[警告] Unit 1 学习记录中有 1 项「Reading」必修/计分任务未完成（Mobile Only）"
        )));
        assert!(
            tasks[0].display.ends_with(" · 已有 88 分"),
            "{}",
            tasks[0].display
        );
        assert!(tasks[0].display.contains(" · 计分 · "));
    }

    // 路由不是 resource-detail（或未注入数据源）时不读接口，任务标记为计分未知
    #[test]
    fn test_enrich_task_grading_without_records_keeps_unknown() {
        let mut tasks = vec![TaskInfo {
            l1_title: "A".into(),
            unit_id: "u1".into(),
            display: "[必修] · A".into(),
            ..TaskInfo::default()
        }];
        let messages =
            enrich_task_grading(&mut tasks, "https://ucloud.unipus.cn/home", Some(&NoSource));
        assert_eq!(tasks[0].is_scored, None);
        assert!(messages.contains(
            &"计分标记：计分 0，不计分 0，未知 1；未知任务不会被排除，请按需检查学习记录"
                .to_string()
        ));
        assert_eq!(tasks[0].display, "[必修] · A · 计分未知");
        struct NoSource;
        impl CatalogSource for NoSource {
            fn fetch_json(&self, _url: &str) -> Result<Value, String> {
                panic!("不应发请求");
            }
        }
        let mut tasks2 = vec![TaskInfo {
            l1_title: "A".into(),
            unit_id: "u1".into(),
            ..TaskInfo::default()
        }];
        let messages2 = enrich_task_grading(
            &mut tasks2,
            "https://ucloud.unipus.cn/app/cmgt/resource-detail/5",
            Some(&FailingSource),
        );
        assert!(
            messages2.contains(&"学习记录计分标记读取失败，保留任务并标记为计分未知".to_string())
        );
        assert_eq!(tasks2[0].is_scored, None);
        struct FailingSource;
        impl CatalogSource for FailingSource {
            fn fetch_json(&self, _url: &str) -> Result<Value, String> {
                Err("network".into())
            }
        }
    }

    // fetch_study_records：校验业务码 / 用户信息 / list 结构，失败计入 failed（与 JS 一致）
    #[test]
    fn test_fetch_study_records_validates_payload() {
        struct Source(Vec<Value>);
        impl CatalogSource for Source {
            fn fetch_json(&self, _url: &str) -> Result<Value, String> {
                Ok(self.0.first().cloned().unwrap_or(Value::Null))
            }
        }
        assert_eq!(
            fetch_study_records(&Source(vec![]), "", &["u1".into()])
                .unwrap()
                .failed,
            1
        );
        assert_eq!(
            fetch_study_records(
                &Source(vec![json!({"code": 0, "value": {}})]),
                "9",
                &["u1".into()]
            )
            .unwrap()
            .failed,
            1
        );
        assert_eq!(
            fetch_study_records(
                &Source(vec![
                    json!({"code": 1, "value": {"userInfo": {"appUserId": 1}}})
                ]),
                "9",
                &["u1".into()]
            )
            .unwrap()
            .failed,
            1
        );
        struct ListSource;
        impl CatalogSource for ListSource {
            fn fetch_json(&self, url: &str) -> Result<Value, String> {
                if url.starts_with("/api/account/user/info") {
                    Ok(json!({"code": 1, "value": {"userInfo": {"appUserId": 1, "ssoId": 2}}}))
                } else {
                    assert!(
                        url.contains("nodeId=u1")
                            && url.contains("id=9")
                            && url.contains("appUserId=1")
                            && url.contains("ssoId=2")
                    );
                    Ok(json!({"code": 1, "value": {"list": [{"nodeId": "u1", "role": "unit"}]}}))
                }
            }
        }
        let result = fetch_study_records(&ListSource, "9", &["u1".into()]).unwrap();
        assert_eq!(result.units.len(), 1);
        assert_eq!(result.failed, 0);
        assert_eq!(result.units[0].tree.len(), 1);
    }

    // 单元切换判定：同签名需稳定一段时间；非 dict 状态重置稳定性
    #[test]
    fn test_unit_switch_judge_stability_and_identical_signature() {
        let before = UnitPanelState {
            active: false,
            signature: "A".into(),
            ..UnitPanelState::default()
        };
        let mut judge = UnitSwitchJudge::new(Some(before.clone()), 2.5);
        let same = UnitPanelState {
            active: true,
            ready: true,
            signature: "A".into(),
            ..UnitPanelState::default()
        };
        assert_eq!(judge.evaluate(Some(&same), 0.0, false), Some(false));
        assert_eq!(
            judge.evaluate(None, 1.0, false),
            None,
            "非 dict 结果重置稳定性"
        );
        assert_eq!(judge.evaluate(Some(&same), 2.0, false), Some(false));
        assert_eq!(judge.evaluate(Some(&same), 4.4, false), Some(false));
        assert_eq!(judge.evaluate(Some(&same), 4.5, false), Some(true));
        let mut judge = UnitSwitchJudge::new(Some(before.clone()), 2.5);
        let linked = UnitPanelState {
            active: true,
            ready: true,
            linked: true,
            ..UnitPanelState::default()
        };
        assert_eq!(judge.evaluate(Some(&linked), 0.0, false), Some(true));
        let changed = UnitPanelState {
            active: true,
            ready: true,
            signature: "B".into(),
            ..UnitPanelState::default()
        };
        assert_eq!(judge.evaluate(Some(&changed), 0.0, false), Some(true));
        let inactive = UnitPanelState {
            active: false,
            ready: true,
            ..UnitPanelState::default()
        };
        assert_eq!(judge.evaluate(Some(&inactive), 0.0, false), Some(false));
        assert_eq!(
            judge.evaluate(Some(&same), 0.0, true),
            Some(true),
            "旧任务元素全部消失即视为切换"
        );
        let mut judge = UnitSwitchJudge::new(
            Some(UnitPanelState {
                active: true,
                ..UnitPanelState::default()
            }),
            2.5,
        );
        assert_eq!(
            judge.evaluate(Some(&same), 0.0, false),
            Some(true),
            "切换前已激活直接通过"
        );
        assert!(judge
            .timeout_message(12.0, Some(&same))
            .starts_with("切换Unit超时(12s, active=true, ready=true, tasks=0)"));
    }

    // 扫描停止时不给旧任务打“锁定单元”标签（test_scan_does_not_label_old_tasks_as_locked_unit）
    #[test]
    fn test_scan_course_directory_stops_without_labeling_old_tasks() {
        let mut browser = FakeBrowser::default();
        browser.stopped = true;
        let mut log = Vec::new();
        let tabs = scan_course_directory(&mut browser, false, &mut log);
        assert!(tabs.is_empty());
        assert_eq!(log, vec!["课程目录扫描已停止".to_string()]);
    }

    // 播放器页面缺少 courseResourceId 时的失败日志
    #[test]
    fn test_scan_course_directory_reports_missing_resource() {
        let mut browser = FakeBrowser::default();
        browser.publish = true;
        browser.url = "https://ucontent.unipus.cn/#/courseware/u1".into();
        let mut log = Vec::new();
        let tabs = scan_course_directory(&mut browser, false, &mut log);
        assert!(tabs.is_empty());
        assert_eq!(
            log,
            vec![
                "播放器任务扫描失败: 播放器地址缺少 courseResourceId，无法定位课程目录".to_string()
            ]
        );
    }

    // 从播放器跳转并仅扫描当前单元
    #[test]
    fn test_scan_course_directory_current_unit_only() {
        let mut browser = FakeBrowser::default_fixture();
        browser.publish = true;
        browser.url = "https://ucontent.unipus.cn/?courseResourceId=77#/courseware/u2".into();
        let mut log = Vec::new();
        let tabs = scan_course_directory(&mut browser, true, &mut log);
        assert_eq!(
            browser.navigations,
            vec!["https://ucloud.unipus.cn/app/cmgt/resource-detail/77"]
        );
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].l1_title, "Task U2");
        assert_eq!(tabs[0].unit_id, "u2");
        assert_eq!(
            tabs[0].display,
            "[必修] · Unit 2 · Task U2 · 已完成 · 计分未知"
        );
        assert!(log.contains(&"课程目录页，找到 2 个 Unit".to_string()));
        assert!(log.contains(&"仅扫描当前单元: Unit 2（不切换其它单元）".to_string()));
        assert!(log.contains(
            &"单元 Unit 2：扫描到 1 个任务（候选元素 1 个，因 getClientRects()=0 跳过 0 个）"
                .to_string()
        ));
        assert!(log.iter().any(|m| m.contains("正在读取")));
    }

    // 全量扫描：单元切换失败则跳过该单元并记录日志
    #[test]
    fn test_scan_course_directory_skips_unit_that_failed_to_load() {
        let mut browser = FakeBrowser::default_fixture();
        browser.select_fail.insert("u1".to_string());
        let mut log = Vec::new();
        let tabs = scan_course_directory(&mut browser, false, &mut log);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].unit_id, "u2");
        assert!(log.contains(&"单元 Unit 1 未确认加载完成，跳过扫描".to_string()));
    }

    // 章节内部页回退
    #[test]
    fn test_build_chapter_tabs_fallback() {
        let level1 = vec![
            LevelTab {
                title: "Chapter 1".into(),
            },
            LevelTab {
                title: "Chapter 2".into(),
            },
        ];
        let level2 = vec![
            vec![],
            vec![
                LevelTab {
                    title: "Part A".into(),
                },
                LevelTab {
                    title: "Part B".into(),
                },
            ],
        ];
        let tabs = build_chapter_tabs(&level1, &level2);
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs[0].display, "Chapter 1");
        assert_eq!(tabs[0].l2_idx, -1);
        assert_eq!(tabs[1].display, "  - Part A");
        assert_eq!(tabs[1].is_l2, true);
        assert_eq!(tabs[1].l1_idx, 1);
        assert_eq!(tabs[2].l2_idx, 1);
        assert!(tabs
            .iter()
            .all(|t| t.is_compulsory && t.status == TaskStatus::Unknown));
    }

    // 任务目录筛选辅助与序列化键名
    #[test]
    fn test_task_catalog_helpers_and_serialization() {
        let mut tasks = build_chapter_tabs(&[LevelTab { title: "A".into() }], &[]);
        tasks[0].id = "task-0".into();
        tasks.push(TaskInfo {
            id: "task-1".into(),
            l1_title: "B".into(),
            is_compulsory: true,
            unit_id: "u1".into(),
            ..TaskInfo::default()
        });
        tasks.push(TaskInfo {
            id: "task-2".into(),
            l1_title: "C".into(),
            is_compulsory: true,
            unit_id: "u1".into(),
            status: TaskStatus::Done,
            ..TaskInfo::default()
        });
        let catalog = TaskCatalog::new(tasks);
        assert_eq!(
            catalog.default_selection(false),
            vec!["task-0".to_string(), "task-1".to_string()]
        );
        assert_eq!(
            catalog.by_id("task-2").map(|t| t.l1_title.as_str()),
            Some("C")
        );
        assert_eq!(catalog.by_unit("u1").len(), 2);
        assert_eq!(catalog.unit_groups().len(), 2);
        assert_eq!(catalog.status_counts().get(&TaskStatus::Done), Some(&1));
        let json = serde_json::to_value(&catalog.0[1]).unwrap();
        assert_eq!(json["l1_idx"], 0);
        assert_eq!(json["l2_idx"], -1);
        assert_eq!(json["_unit_id"], "u1");
        assert_eq!(json["_name_occurrence"], 0);
        assert_eq!(json["status"], "unknown");
        assert_eq!(json["is_scored"], Value::Null);
        let back: TaskInfo = serde_json::from_value(json).unwrap();
        assert_eq!(back, catalog.0[1]);
        let status: TaskStatus = serde_json::from_str("\"doing\"").unwrap();
        assert_eq!(status, TaskStatus::Doing);
        let status: TaskStatus = serde_json::from_str("\"something-else\"").unwrap();
        assert_eq!(status, TaskStatus::Unknown);
    }

    /// 测试用假浏览器：内存中的单元页签与任务行。
    #[derive(Default)]
    struct FakeBrowser {
        url: String,
        publish: bool,
        stopped: bool,
        tabs: Vec<UnitTab>,
        rows: HashMap<String, Vec<RawTaskRow>>,
        element_counts: HashMap<String, usize>,
        panel_name: String,
        select_fail: HashSet<String>,
        navigations: Vec<String>,
        level1: Vec<LevelTab>,
        level2: Vec<Vec<LevelTab>>,
        active_unit: Option<String>,
    }

    impl FakeBrowser {
        fn default_fixture() -> Self {
            FakeBrowser {
                url: "https://ucloud.unipus.cn/app/cmgt/resource-detail/77".into(),
                tabs: vec![unit_tab(0, "u1", "Unit 1"), unit_tab(1, "u2", "Unit 2")],
                rows: HashMap::from([
                    (
                        "u1".to_string(),
                        vec![row(0, "Task U1", "进行中", true, "")],
                    ),
                    (
                        "u2".to_string(),
                        vec![row(0, "Task U2", "已完成", true, "")],
                    ),
                ]),
                element_counts: HashMap::from([("u1".to_string(), 1), ("u2".to_string(), 1)]),
                level1: vec![LevelTab {
                    title: "Chapter".into(),
                }],
                level2: vec![],
                ..FakeBrowser::default()
            }
        }
    }

    impl CatalogSource for FakeBrowser {
        fn fetch_json(&self, _url: &str) -> Result<Value, String> {
            Err("no source".into())
        }
    }

    impl DirectoryBrowser for FakeBrowser {
        fn current_url(&self) -> String {
            self.url.clone()
        }
        fn navigate(&mut self, url: &str) -> Result<(), String> {
            self.url = url.to_string();
            self.navigations.push(url.to_string());
            self.tabs = FakeBrowser::default_fixture().tabs.clone();
            self.rows = FakeBrowser::default_fixture().rows.clone();
            self.element_counts = FakeBrowser::default_fixture().element_counts.clone();
            self.active_unit = None;
            Ok(())
        }
        fn is_publish_page(&self) -> bool {
            self.publish
        }
        fn is_stopped(&self) -> bool {
            self.stopped
        }
        fn unit_tabs(&self) -> Result<Vec<UnitTab>, String> {
            Ok(self.tabs.clone())
        }
        fn active_unit_index(&self, tabs: &[UnitTab]) -> Option<usize> {
            self.active_unit
                .as_deref()
                .and_then(|id| tabs.iter().position(|tab| tab.unit_id == id))
                .or_else(|| {
                    let route = self.url.split('#').nth(1).unwrap_or("");
                    tabs.iter().position(|tab| route.contains(&tab.unit_id))
                })
                .or_else(|| tabs.first().map(|_| 0))
        }
        fn unit_panel_name(&self) -> String {
            self.panel_name.clone()
        }
        fn select_unit(&mut self, tab: &UnitTab) -> Result<(), String> {
            if self.select_fail.contains(&tab.unit_id) {
                Err("切换Unit超时".into())
            } else {
                self.url = format!(
                    "https://ucloud.unipus.cn/app/cmgt/resource-detail/77#{}",
                    tab.unit_id
                );
                self.active_unit = Some(tab.unit_id.clone());
                Ok(())
            }
        }
        fn wait_visible_statuses_settled(&self) -> Result<(), String> {
            Ok(())
        }
        fn read_tasks(&self) -> Result<Vec<RawTaskRow>, String> {
            let index = self.active_unit_index(&self.tabs).unwrap_or(0);
            Ok(self
                .rows
                .get(&self.tabs[index].unit_id)
                .cloned()
                .unwrap_or_default())
        }
        fn task_item_count(&self) -> usize {
            let index = self.active_unit_index(&self.tabs).unwrap_or(0);
            *self
                .element_counts
                .get(&self.tabs[index].unit_id)
                .unwrap_or(&0)
        }
        fn wait(&self, _duration: Duration) {}
        fn level1_tabs(&self) -> Vec<LevelTab> {
            self.level1.clone()
        }
        fn click_level1(&mut self, _index: usize) -> bool {
            true
        }
        fn level2_tabs(&self) -> Vec<LevelTab> {
            self.level2.first().cloned().unwrap_or_default()
        }
    }

    #[test]
    fn test_scan_tasks_falls_back_to_chapter_tabs() {
        let mut browser = FakeBrowser::default_fixture();
        browser.tabs.clear();
        let mut log = Vec::new();
        let tabs = scan_tasks(&mut browser, false, &mut log);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].display, "Chapter");
        assert_eq!(
            log.last().map(String::as_str),
            Some("章节内部页发现 1 个任务")
        );
    }
}
