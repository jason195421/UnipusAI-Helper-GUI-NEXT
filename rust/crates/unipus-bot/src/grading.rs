//! 任务判分规则（移植自 unipus_helper/task_grading.py）。
//!
//! 只包含纯函数与数据模型：学习记录树的解析（计分/分数/进度归属到目录行）、
//! 叶子（子任务点）完成度汇总与明细文案、未关联必修任务的识别与告警文案。
//! 学习记录本身由 crate::catalog::CatalogSource 注入，本模块不发任何请求；
//! 浏览器端脚本 READ_GRADING_JS 直接复用 unipus_browser::scripts 中的同名常量。

use std::collections::{BTreeMap, HashMap, HashSet};

use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::{TaskInfo, TaskStatus};

/// 学习记录读取脚本（浏览器内执行，与 Python 同名常量逐字节一致）。
pub use unipus_browser::scripts::READ_GRADING_JS;

/// 行状态文案（STATUS_TEXT）。
pub const STATUS_TEXT: [(&str, &str); 4] = [
    ("done", "已完成"),
    ("doing", "进行中"),
    ("todo", "未开始"),
    ("unknown", "未知"),
];

/// 叶子类型文案（TAB_TYPE_TEXT）。
pub const TAB_TYPE_TEXT: [(&str, &str); 5] = [
    ("text", "文本"),
    ("task", "任务"),
    ("video", "视频"),
    ("discussion", "讨论"),
    ("ut", "单元测试"),
];

/// 助手不处理的叶子类型（NON_AUTOMATABLE_TAB_TYPES）。
pub const NON_AUTOMATABLE_TAB_TYPES: [&str; 1] = ["discussion"];

/// “上传/附件/拍照”类任务需手动完成（MANUAL_UPLOAD_TASK_PATTERN）。
pub static MANUAL_UPLOAD_TASK_PATTERN: Lazy<Regex> =
    Lazy::new(|| Regex::new("上传|附件|拍照").expect("内置正则必须合法"));

/// 目录行状态占位文案（已锁定 / 加载中… / loading… / locked）。
pub static PLACEHOLDER_STATUS_PATTERN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^(已锁定|加载中\.{0,3}|loading\.{0,3}|locked)$").expect("内置正则必须合法")
});

/// READ_GRADING_JS 回调结果中的单个单元：{unit_id, tree}。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StudyUnit {
    #[serde(rename = "unit_id")]
    pub unit_id: String,
    #[serde(default)]
    pub tree: Vec<Value>,
}

/// READ_GRADING_JS 的回调结果：{units: [{unit_id, tree}], failed}。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StudyRecordResult {
    #[serde(default)]
    pub units: Vec<StudyUnit>,
    #[serde(default)]
    pub failed: usize,
}

/// 目录行 / 容器节点的统一键：(单元 id, 分节路径, 行名)，各段已清洗并小写。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RecordKey {
    pub unit_id: String,
    pub path: Vec<String>,
    pub name: String,
}

/// 一个目录行对应的计分记录（叶子或容器聚合）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TaskRecord {
    /// 平台 scoreTaskFlag：true/false，缺失或混合为 None。
    pub scored: Option<bool>,
    /// 0..100 的分数（一位小数）。
    pub score: Option<f64>,
    /// 0..100 的完成进度。
    pub progress: Option<i64>,
}

/// 行键 → 记录。值为 None 表示同键多条、无法确定归属（与 Python 的 None 值一致）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecordIndex(pub BTreeMap<RecordKey, Option<TaskRecord>>);

impl RecordIndex {
    /// 与 Python index.get(key) 一致：缺失或重复键（None）都返回 None。
    pub fn get(&self, key: &RecordKey) -> Option<TaskRecord> {
        self.0.get(key).copied().flatten()
    }

    /// 该键是否存在多条记录（值为 None）。
    pub fn is_ambiguous(&self, key: &RecordKey) -> bool {
        matches!(self.0.get(key), Some(None))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// 叶子（子任务点）记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeafNode {
    #[serde(rename = "nodeId")]
    pub node_id: String,
    #[serde(rename = "tabType")]
    pub tab_type: String,
    pub name: String,
    #[serde(rename = "finishProgress")]
    pub finish_progress: Option<i64>,
}

/// 行键 → 该行容器下全部叶子。None 表示同键多条容器。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeafIndex(pub BTreeMap<RecordKey, Option<Vec<LeafNode>>>);

impl LeafIndex {
    pub fn get(&self, key: &RecordKey) -> Option<&[LeafNode]> {
        self.0.get(key).and_then(|v| v.as_deref())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// 行键 → 是否计分（build_grading_index）。
pub type GradingIndex = BTreeMap<RecordKey, bool>;

/// 叶子引用（汇总里的 pending 条目）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeafRef {
    #[serde(rename = "nodeId")]
    pub node_id: String,
    #[serde(rename = "tabType")]
    pub tab_type: String,
    pub name: String,
}

/// 按叶子判定的完成度（summarize_leaf_completion）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeafCompletionSummary {
    pub total: usize,
    pub completed: usize,
    pub pending: Vec<LeafRef>,
    pub complete: bool,
}

/// 放宽口径：只统计助手可推进的叶子（summarize_automatable_completion）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomatableCompletionSummary {
    #[serde(flatten)]
    pub summary: LeafCompletionSummary,
    pub excluded: Vec<ExcludedLeaf>,
    pub excluded_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcludedLeaf {
    #[serde(rename = "nodeId")]
    pub node_id: String,
    #[serde(rename = "tabType")]
    pub tab_type: String,
    pub name: String,
    #[serde(rename = "finishProgress")]
    pub finish_progress: Option<i64>,
    pub excluded_reason: String,
}

/// 逐叶子明细行（leaf_detail_rows）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeafDetailRow {
    #[serde(rename = "nodeId")]
    pub node_id: String,
    #[serde(rename = "tabType")]
    pub tab_type: String,
    pub type_text: String,
    pub name: String,
    #[serde(rename = "finishProgress")]
    pub finish_progress: Option<i64>,
    pub progress_text: String,
    pub counted: bool,
    pub counted_text: String,
    pub excluded_reason: String,
    pub complete: bool,
    pub reason: String,
    pub state_text: String,
}

/// 学习记录中未关联到目录入口的必修/计分任务分组。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnlinkedStudyGroup {
    pub unit_id: String,
    pub unit_name: String,
    pub module: String,
    pub count: usize,
    pub items: Vec<String>,
}

// ---------------------------------------------------------------------------
// 基础清洗
// ---------------------------------------------------------------------------

fn collapse_spaces_into(out: &mut String, text: &str) {
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_space = true;
        } else {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch);
        }
    }
}

/// 空白归一为单空格并去首尾（不转小写）。
pub fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    collapse_spaces_into(&mut out, text);
    out
}

/// 等价于 Python _clean：空白归一为单空格、去首尾、小写。
///
/// 与 Python 的差异：Python 使用 casefold()，这里使用 to_lowercase()；
/// 对中英文任务名结果一致，仅对 ß、ﬁ 等特殊连字有差别。
pub fn clean_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    collapse_spaces_into(&mut out, text);
    out.to_lowercase()
}

/// 等价于 Python _path：按 "/" 拆分、逐段清洗、丢弃空段。
pub fn path_parts(section: &str) -> Vec<String> {
    section
        .split('/')
        .map(clean_text)
        .filter(|part| !part.is_empty())
        .collect()
}

/// 等价于 Python task_key(unit_id, section, name)。
pub fn task_key(unit_id: &str, section: &str, name: &str) -> RecordKey {
    RecordKey {
        unit_id: unit_id.to_string(),
        path: path_parts(section),
        name: clean_text(name),
    }
}

/// Python str(x or '') 语义：None / 空串 / 0 视为空，其它转字符串。
fn truthy_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Number(n)) => {
            if n.as_f64() == Some(0.0) {
                String::new()
            } else {
                n.to_string()
            }
        }
        Some(Value::Bool(true)) => "True".to_string(),
        _ => String::new(),
    }
}

fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// caption + " " + name 去首尾（Python visit 里的 name 计算）。
fn joined_name(node: &Value) -> String {
    let caption = text_of(node.get("caption"));
    let name = text_of(node.get("name"));
    let joined = format!("{} {}", caption.trim(), name.trim());
    joined.trim().to_string()
}

/// name or caption（Python 的 node.get('name') or node.get('caption')）。
fn name_or_caption(node: &Value) -> String {
    let name = truthy_text(node.get("name"));
    if !name.is_empty() {
        return name;
    }
    truthy_text(node.get("caption"))
}

fn children_of(node: &Value) -> Vec<&Value> {
    match node.get("children") {
        Some(Value::Array(items)) if !items.is_empty() => items.iter().collect(),
        _ => Vec::new(),
    }
}

fn role_of(node: &Value) -> Option<&str> {
    node.get("role").and_then(Value::as_str)
}

fn is_structural_role(node: &Value) -> bool {
    matches!(role_of(node), Some("unit" | "section" | "node"))
}

/// 与 Python _is_leaf_node 一致：非 unit/section/node 且没有非空 children。
pub fn is_leaf_node(node: &Value) -> bool {
    node.is_object() && !is_structural_role(node) && children_of(node).is_empty()
}

/// 数值型字段（Python 的 type(x) in (int, float)，布尔不算）。
fn numeric(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64)
}

fn is_bool(value: Option<&Value>, expected: bool) -> bool {
    matches!(value, Some(Value::Bool(b)) if *b == expected)
}

/// 等价于 Python round(x, 1)：按浮点数的精确十进制展开四舍六入五取偶。
fn round1(value: f64) -> f64 {
    format!("{:.1}", value).parse::<f64>().unwrap_or(value)
}

/// 等价于 Python int(round(x))（五取偶）。
fn round_half_even(value: f64) -> i64 {
    format!("{:.0}", value)
        .parse::<f64>()
        .map(|v| v as i64)
        .unwrap_or(0)
}

fn progress_of(node: &Value) -> Option<i64> {
    numeric(node.get("finishProgress")).map(|p| p as i64)
}

// ---------------------------------------------------------------------------
// 学习记录树解析
// ---------------------------------------------------------------------------

/// 等价于 Python _aggregate_leaf_children：全部子项都是叶子才聚合。
pub fn aggregate_leaf_children<'a>(
    children: impl IntoIterator<Item = &'a Value>,
) -> Option<TaskRecord> {
    let children: Vec<&Value> = children.into_iter().collect();
    if children.is_empty() || !children.iter().all(|c| is_leaf_node(c)) {
        return None;
    }
    let flags: Vec<Option<bool>> = children
        .iter()
        .map(|child| child.get("scoreTaskFlag").and_then(Value::as_bool))
        .collect();
    let scored = if flags.contains(&Some(true)) {
        Some(true)
    } else if flags.iter().all(|f| *f == Some(false)) {
        Some(false)
    } else {
        None
    };

    let mut weighted_sum = 0.0;
    let mut weight_total = 0.0;
    let mut simple_scores = Vec::new();
    let mut scored_scores = Vec::new();
    for child in &children {
        let raw_score = numeric(child.get("score"));
        if let Some(val) = raw_score.filter(|v| (0.0..=100.0).contains(v)) {
            simple_scores.push(val);
            if is_bool(child.get("scoreTaskFlag"), true) {
                scored_scores.push(val);
                if let Some(weight) = numeric(child.get("taskQuesTotalScore")).filter(|w| *w > 0.0)
                {
                    weighted_sum += val * weight;
                    weight_total += weight;
                }
            }
        }
    }
    let score = if weight_total > 0.0 {
        Some(round1(weighted_sum / weight_total))
    } else if !scored_scores.is_empty() {
        Some(round1(
            scored_scores.iter().sum::<f64>() / scored_scores.len() as f64,
        ))
    } else if !simple_scores.is_empty() {
        Some(round1(
            simple_scores.iter().sum::<f64>() / simple_scores.len() as f64,
        ))
    } else {
        None
    };

    let numeric_progress: Vec<f64> = children
        .iter()
        .filter_map(|c| numeric(c.get("finishProgress")))
        .collect();
    let progress = if numeric_progress.len() == children.len()
        && numeric_progress.iter().all(|p| *p >= 100.0)
    {
        Some(100)
    } else if numeric_progress.iter().any(|p| *p > 0.0) {
        let avg = numeric_progress.iter().sum::<f64>() / children.len() as f64;
        Some(round_half_even(avg).clamp(1, 99))
    } else if numeric_progress.contains(&0.0) {
        Some(0)
    } else {
        None
    };

    Some(TaskRecord {
        scored,
        score,
        progress,
    })
}

fn leaf_record(node: &Value) -> LeafNode {
    LeafNode {
        node_id: truthy_text(node.get("nodeId")),
        tab_type: truthy_text(node.get("tabType")),
        name: name_or_caption(node).trim().to_string(),
        finish_progress: progress_of(node),
    }
}

fn unit_roots(unit: &StudyUnit) -> impl Iterator<Item = &Value> {
    unit.tree.iter().filter(move |root| {
        root.get("nodeId").and_then(Value::as_str) == Some(unit.unit_id.as_str())
            && role_of(root) == Some("unit")
    })
}

/// 等价于 Python build_unit_names：unit 根节点的 name or caption（空白归一）。
pub fn build_unit_names(units: &[StudyUnit]) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for unit in units {
        if unit.unit_id.is_empty() {
            continue;
        }
        if let Some(root) = unit_roots(unit).next() {
            let label = collapse_spaces(&name_or_caption(root));
            if !label.is_empty() {
                names.insert(unit.unit_id.clone(), label);
            }
        }
    }
    names
}

fn record_key(unit_id: &str, parents: &[String], name: &str) -> RecordKey {
    RecordKey {
        unit_id: unit_id.to_string(),
        path: parents.iter().map(|p| clean_text(p)).collect(),
        name: clean_text(name),
    }
}

fn next_parents(parents: &[String], name: &str) -> Vec<String> {
    let mut next = parents.to_vec();
    if !name.is_empty() {
        next.push(name.to_string());
    }
    next
}

fn is_node_container(node: &Value) -> bool {
    role_of(node) == Some("node")
}

/// 等价于 Python build_record_index：叶子键优先，容器键不冲突时补充；同键多条 → None。
pub fn build_record_index(units: &[StudyUnit]) -> RecordIndex {
    let mut leaf_candidates: BTreeMap<RecordKey, Vec<TaskRecord>> = BTreeMap::new();
    let mut container_candidates: BTreeMap<RecordKey, Vec<TaskRecord>> = BTreeMap::new();

    fn visit(
        node: &Value,
        unit_id: &str,
        parents: &[String],
        leaf_candidates: &mut BTreeMap<RecordKey, Vec<TaskRecord>>,
        container_candidates: &mut BTreeMap<RecordKey, Vec<TaskRecord>>,
    ) {
        if !node.is_object() {
            return;
        }
        let name = joined_name(node);
        let children = children_of(node);
        if !children.is_empty() {
            if is_node_container(node) && !name.is_empty() {
                if let Some(record) = aggregate_leaf_children(children.iter().copied()) {
                    container_candidates
                        .entry(record_key(unit_id, parents, &name))
                        .or_default()
                        .push(record);
                }
            }
            let next = next_parents(parents, &name);
            for child in children {
                visit(child, unit_id, &next, leaf_candidates, container_candidates);
            }
        } else if !is_structural_role(node) && !name.is_empty() {
            let record = TaskRecord {
                scored: node.get("scoreTaskFlag").and_then(Value::as_bool),
                score: numeric(node.get("score"))
                    .filter(|v| (0.0..=100.0).contains(v))
                    .map(round1),
                progress: progress_of(node),
            };
            leaf_candidates
                .entry(record_key(unit_id, parents, &name))
                .or_default()
                .push(record);
        }
    }

    for unit in units {
        if unit.unit_id.is_empty() {
            continue;
        }
        if let Some(root) = unit_roots(unit).next() {
            for child in children_of(root) {
                visit(
                    child,
                    &unit.unit_id,
                    &[],
                    &mut leaf_candidates,
                    &mut container_candidates,
                );
            }
        }
    }

    let mut merged: BTreeMap<RecordKey, Option<TaskRecord>> = leaf_candidates
        .into_iter()
        .map(|(key, mut records)| (key, (records.len() == 1).then(|| records.remove(0))))
        .collect();
    for (key, mut records) in container_candidates {
        if !merged.contains_key(&key) {
            merged.insert(key, (records.len() == 1).then(|| records.remove(0)));
        }
    }
    RecordIndex(merged)
}

/// 等价于 Python build_grading_index：只保留能确定的计分标记。
pub fn build_grading_index(units: &[StudyUnit]) -> GradingIndex {
    build_record_index(units)
        .0
        .into_iter()
        .filter_map(|(key, record)| record.and_then(|r| r.scored).map(|scored| (key, scored)))
        .collect()
}

fn collect_leaves(node: &Value) -> Vec<LeafNode> {
    let children = children_of(node);
    if !children.is_empty() {
        return children.into_iter().flat_map(collect_leaves).collect();
    }
    if is_leaf_node(node) {
        vec![leaf_record(node)]
    } else {
        Vec::new()
    }
}

/// 等价于 Python build_leaf_index：容器行键 → 其下全部叶子（递归，含嵌套容器）；重复键 → None。
pub fn build_leaf_index(units: &[StudyUnit]) -> LeafIndex {
    let mut found: BTreeMap<RecordKey, Vec<Vec<LeafNode>>> = BTreeMap::new();

    fn visit(
        node: &Value,
        unit_id: &str,
        parents: &[String],
        found: &mut BTreeMap<RecordKey, Vec<Vec<LeafNode>>>,
    ) {
        if !node.is_object() {
            return;
        }
        let name = joined_name(node);
        let children = children_of(node);
        if !children.is_empty() {
            if is_node_container(node) && !name.is_empty() {
                found
                    .entry(record_key(unit_id, parents, &name))
                    .or_default()
                    .push(node.children_to_leaves());
            }
            let next = next_parents(parents, &name);
            for child in children {
                visit(child, unit_id, &next, found);
            }
        }
    }

    for unit in units {
        if unit.unit_id.is_empty() {
            continue;
        }
        for root in unit_roots(unit) {
            for child in children_of(root) {
                visit(child, &unit.unit_id, &[], &mut found);
            }
        }
    }
    LeafIndex(
        found
            .into_iter()
            .map(|(key, mut lists)| (key, (lists.len() == 1).then(|| lists.remove(0))))
            .collect(),
    )
}

trait LeafCollector {
    fn children_to_leaves(&self) -> Vec<LeafNode>;
}

impl LeafCollector for Value {
    fn children_to_leaves(&self) -> Vec<LeafNode> {
        children_of(self)
            .into_iter()
            .flat_map(collect_leaves)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// 叶子判定与文案
// ---------------------------------------------------------------------------

pub fn leaf_type_text(tab_type: &str) -> String {
    if tab_type.is_empty() {
        return "未知".to_string();
    }
    TAB_TYPE_TEXT
        .iter()
        .find(|(key, _)| *key == tab_type)
        .map(|(_, text)| (*text).to_string())
        .unwrap_or_else(|| tab_type.to_string())
}

/// 助手能否实际推进该叶子：discussion 与需手动上传的 task 返回 false。
pub fn leaf_is_automatable(leaf: &LeafNode) -> bool {
    if NON_AUTOMATABLE_TAB_TYPES.contains(&leaf.tab_type.as_str()) {
        return false;
    }
    !(leaf.tab_type == "task" && MANUAL_UPLOAD_TASK_PATTERN.is_match(&leaf.name))
}

pub fn leaf_exclusion_reason(leaf: &LeafNode) -> &'static str {
    if leaf.tab_type == "discussion" {
        return "讨论区需人工参与";
    }
    if leaf.tab_type == "task" && MANUAL_UPLOAD_TASK_PATTERN.is_match(&leaf.name) {
        return "需手动上传附件";
    }
    ""
}

fn leaf_progress<'a>(
    leaf: &'a LeafNode,
    fresh: Option<&'a HashMap<String, Option<i64>>>,
) -> Option<&'a i64> {
    match fresh {
        Some(map) => map.get(&leaf.node_id).and_then(|p| p.as_ref()),
        None => leaf.finish_progress.as_ref(),
    }
}

fn leaf_complete(progress: Option<&i64>) -> bool {
    matches!(progress, Some(p) if *p >= 100)
}

/// 等价于 Python summarize_leaf_completion：finishProgress 为数值且 >= 100 才算完成。
pub fn summarize_leaf_completion(
    leaves: &[LeafNode],
    fresh_progress: Option<&HashMap<String, Option<i64>>>,
) -> LeafCompletionSummary {
    let mut completed = 0;
    let mut pending = Vec::new();
    for leaf in leaves {
        if leaf_complete(leaf_progress(leaf, fresh_progress)) {
            completed += 1;
        } else {
            pending.push(LeafRef {
                node_id: leaf.node_id.clone(),
                tab_type: leaf.tab_type.clone(),
                name: leaf.name.clone(),
            });
        }
    }
    LeafCompletionSummary {
        total: leaves.len(),
        completed,
        complete: !leaves.is_empty() && pending.is_empty(),
        pending,
    }
}

/// 等价于 Python summarize_automatable_completion：只统计可推进的叶子，单列被排除项。
pub fn summarize_automatable_completion(
    leaves: &[LeafNode],
    fresh_progress: Option<&HashMap<String, Option<i64>>>,
) -> AutomatableCompletionSummary {
    let required: Vec<LeafNode> = leaves
        .iter()
        .filter(|l| leaf_is_automatable(l))
        .cloned()
        .collect();
    let excluded: Vec<ExcludedLeaf> = leaves
        .iter()
        .filter(|l| !leaf_is_automatable(l))
        .map(|leaf| ExcludedLeaf {
            node_id: leaf.node_id.clone(),
            tab_type: leaf.tab_type.clone(),
            name: leaf.name.clone(),
            finish_progress: leaf_progress(leaf, fresh_progress).copied(),
            excluded_reason: leaf_exclusion_reason(leaf).to_string(),
        })
        .collect();
    let excluded_count = excluded.len();
    AutomatableCompletionSummary {
        summary: summarize_leaf_completion(&required, fresh_progress),
        excluded,
        excluded_count,
    }
}

/// 等价于 Python leaf_detail_rows：界面/日志用的逐叶子明细。
pub fn leaf_detail_rows(
    leaves: &[LeafNode],
    fresh_progress: Option<&HashMap<String, Option<i64>>>,
) -> Vec<LeafDetailRow> {
    leaves
        .iter()
        .map(|leaf| {
            let progress = leaf_progress(leaf, fresh_progress).copied();
            let complete = leaf_complete(progress.as_ref());
            let automatable = leaf_is_automatable(leaf);
            let reason = leaf_exclusion_reason(leaf);
            let state_text = if automatable {
                if complete {
                    "已完成".to_string()
                } else if progress.is_none() {
                    "未完成：平台未返回进度".to_string()
                } else {
                    format!("未完成：{}%", progress.unwrap_or(0))
                }
            } else {
                format!(
                    "未计入：{}{}",
                    reason,
                    if complete { "（已完成）" } else { "" }
                )
            };
            LeafDetailRow {
                node_id: leaf.node_id.clone(),
                tab_type: leaf.tab_type.clone(),
                type_text: leaf_type_text(&leaf.tab_type),
                name: if leaf.name.is_empty() {
                    leaf.node_id.clone()
                } else {
                    leaf.name.clone()
                },
                finish_progress: progress,
                progress_text: progress
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "—".to_string()),
                counted: automatable,
                counted_text: if automatable { "计入" } else { "未计入" }.to_string(),
                excluded_reason: reason.to_string(),
                complete,
                reason: if complete {
                    String::new()
                } else {
                    state_text.clone()
                },
                state_text,
            }
        })
        .collect()
}

pub fn row_status_text(status: &str) -> &'static str {
    STATUS_TEXT
        .iter()
        .find(|(key, _)| *key == status)
        .map(|(_, text)| *text)
        .unwrap_or("未知")
}

fn refs_text(parts: &[String], limit: usize) -> String {
    let mut text = parts
        .iter()
        .take(limit)
        .cloned()
        .collect::<Vec<_>>()
        .join("、");
    if parts.len() > limit {
        text.push_str(&format!(" …(+{})", parts.len() - limit));
    }
    text
}

fn tab_node_text(tab_type: &str, node_id: &str) -> String {
    format!(
        "{}:{}",
        if tab_type.is_empty() { "?" } else { tab_type },
        if node_id.is_empty() { "?" } else { node_id }
    )
}

/// 被排除叶子的摘要文案（leaf_excluded_text，默认最多 3 条）。
pub fn leaf_excluded_text(excluded: &[ExcludedLeaf], limit: Option<usize>) -> String {
    let parts: Vec<String> = excluded
        .iter()
        .map(|item| tab_node_text(&item.tab_type, &item.node_id))
        .collect();
    refs_text(&parts, limit.unwrap_or(3))
}

/// 未完成叶子的摘要文案（leaf_pending_text，默认最多 5 条）。
pub fn leaf_pending_text(pending: &[LeafRef], limit: Option<usize>) -> String {
    let parts: Vec<String> = pending
        .iter()
        .map(|item| tab_node_text(&item.tab_type, &item.node_id))
        .collect();
    refs_text(&parts, limit.unwrap_or(5))
}

// ---------------------------------------------------------------------------
// 目录行赋值
// ---------------------------------------------------------------------------

fn task_key_of(task: &TaskInfo) -> RecordKey {
    task_key(&task.unit_id, &task.section, &task.l1_title)
}

fn task_key_counts(tasks: &[TaskInfo]) -> (Vec<RecordKey>, HashMap<RecordKey, usize>) {
    let keys: Vec<RecordKey> = tasks.iter().map(task_key_of).collect();
    let mut counts = HashMap::new();
    for key in &keys {
        *counts.entry(key.clone()).or_insert(0) += 1;
    }
    (keys, counts)
}

/// 行键唯一（且带单元 id）才允许归属，否则 None（Python: key[0] and counts[key] == 1）。
fn unique_record<'a, V>(
    map: &'a BTreeMap<RecordKey, Option<V>>,
    key: &RecordKey,
    counts: &HashMap<RecordKey, usize>,
) -> Option<&'a V> {
    if key.unit_id.is_empty() || counts.get(key).copied() != Some(1) {
        return None;
    }
    map.get(key).and_then(|v| v.as_ref())
}

/// 等价于 Python attach_task_leaves：把行对应叶子挂到任务上；无叶子或无法归属为 None。
pub fn attach_task_leaves(tasks: &mut [TaskInfo], index: &LeafIndex) {
    let (keys, counts) = task_key_counts(tasks);
    for (task, key) in tasks.iter_mut().zip(keys.iter()) {
        task.leaf_nodes = unique_record(&index.0, key, &counts).map(|leaves| leaves.to_vec());
    }
}

/// 等价于 Python assign_task_scoring：只赋 is_scored（索引来自 build_grading_index）。
pub fn assign_task_scoring(tasks: &mut [TaskInfo], index: &GradingIndex) {
    let (keys, counts) = task_key_counts(tasks);
    for (task, key) in tasks.iter_mut().zip(keys.iter()) {
        let scored = if key.unit_id.is_empty() || counts.get(key).copied() != Some(1) {
            None
        } else {
            index.get(key).copied()
        };
        task.is_scored = scored;
    }
}

/// 等价于 Python assign_task_records：赋 is_scored / score / progress，并用进度升级占位状态。
pub fn assign_task_records(tasks: &mut [TaskInfo], index: &RecordIndex) {
    let (keys, counts) = task_key_counts(tasks);
    for (task, key) in tasks.iter_mut().zip(keys.iter()) {
        let record = unique_record(&index.0, key, &counts).copied();
        task.is_scored = record.and_then(|r| r.scored);
        task.score = record.and_then(|r| r.score);
        task.progress = record.and_then(|r| r.progress);
        if task.status == TaskStatus::Unknown {
            if let Some(progress) = task.progress {
                let status_text = task.status_text.trim();
                let is_placeholder =
                    status_text.is_empty() || PLACEHOLDER_STATUS_PATTERN.is_match(status_text);
                if progress >= 100 {
                    task.status = TaskStatus::Done;
                    if is_placeholder {
                        task.status_text = "已完成".to_string();
                    }
                } else if progress > 0 {
                    task.status = TaskStatus::Doing;
                    if is_placeholder {
                        task.status_text = "进行中".to_string();
                    }
                }
            }
        }
    }
}

/// 等价于 Python grading_text：计分 / 不计分 / 计分未知。
pub fn grading_text(scored: Option<bool>) -> &'static str {
    match scored {
        Some(true) => "计分",
        Some(false) => "不计分",
        None => "计分未知",
    }
}

/// 等价于 Python score_text（f"{score:g}"）：80.0 → "80"，85.5 → "85.5"，None → ""。
pub fn score_text(score: Option<f64>) -> String {
    match score {
        Some(v) if v.is_finite() && v.fract() == 0.0 => format!("{}", v as i64),
        Some(v) => format!("{}", v),
        None => String::new(),
    }
}

/// 等价于 Python selectable_task：开启“排除不计分”时不计分任务不可选。
pub fn selectable_task(task: &TaskInfo, exclude_ungraded: bool) -> bool {
    !(exclude_ungraded && task.is_scored == Some(false))
}

// ---------------------------------------------------------------------------
// 未关联的学习记录
// ---------------------------------------------------------------------------

/// 等价于 Python find_unlinked_study_records：找出学习记录中未完成且计分/必修、
/// 但网页目录无对应入口的任务，按 (单元, 顶层模块) 分组并保持出现顺序。
pub fn find_unlinked_study_records(
    units: &[StudyUnit],
    tasks: &[TaskInfo],
    unit_names: Option<&BTreeMap<String, String>>,
) -> Vec<UnlinkedStudyGroup> {
    if units.is_empty() || tasks.is_empty() {
        return Vec::new();
    }
    let mut scanned_units: Vec<&str> = tasks
        .iter()
        .map(|t| t.unit_id.as_str())
        .filter(|u| !u.is_empty())
        .collect();
    scanned_units.sort_unstable();
    scanned_units.dedup();
    if scanned_units.is_empty() {
        return Vec::new();
    }
    let linked_keys: HashSet<RecordKey> = tasks
        .iter()
        .filter(|t| !t.unit_id.is_empty())
        .map(task_key_of)
        .collect();
    let mut unit_labels: BTreeMap<String, String> = BTreeMap::new();
    for task in tasks {
        let label = task.unit_label.trim();
        if !task.unit_id.is_empty() && !label.is_empty() {
            unit_labels
                .entry(task.unit_id.clone())
                .or_insert_with(|| label.to_string());
        }
    }
    let empty_names = BTreeMap::new();
    let api_names = unit_names.unwrap_or(&empty_names);

    fn visit(
        node: &Value,
        unit_id: &str,
        parents: &[String],
        top_module: &str,
        linked_keys: &HashSet<RecordKey>,
        grouped: &mut HashMap<(String, String), Vec<String>>,
        group_order: &mut Vec<(String, String)>,
    ) {
        if !node.is_object() {
            return;
        }
        let name = joined_name(node);
        if !name.is_empty() && linked_keys.contains(&record_key(unit_id, parents, &name)) {
            return;
        }
        let module_name = if top_module.is_empty() {
            name.as_str()
        } else {
            top_module
        };
        let children = children_of(node);
        if !children.is_empty() {
            let next = next_parents(parents, &name);
            for child in children {
                visit(
                    child,
                    unit_id,
                    &next,
                    module_name,
                    linked_keys,
                    grouped,
                    group_order,
                );
            }
            return;
        }
        if !(is_leaf_node(node) && !name.is_empty()) {
            return;
        }
        let important = is_bool(node.get("scoreTaskFlag"), true)
            || is_bool(node.get("required"), true)
            || is_bool(node.get("isRequired"), true);
        let done = matches!(progress_of(node), Some(p) if p >= 100);
        if !important || done {
            return;
        }
        let group_key = (
            unit_id.to_string(),
            if module_name.is_empty() {
                name.clone()
            } else {
                module_name.to_string()
            },
        );
        if !grouped.contains_key(&group_key) {
            group_order.push(group_key.clone());
        }
        grouped.entry(group_key).or_default().push(name);
    }

    let mut grouped: HashMap<(String, String), Vec<String>> = HashMap::new();
    let mut group_order: Vec<(String, String)> = Vec::new();
    for unit in units {
        let unit_id = unit.unit_id.as_str();
        if unit_id.is_empty() || !scanned_units.contains(&unit_id) {
            continue;
        }
        for root in unit_roots(unit) {
            for child in children_of(root) {
                visit(
                    child,
                    unit_id,
                    &[],
                    "",
                    &linked_keys,
                    &mut grouped,
                    &mut group_order,
                );
            }
        }
    }

    group_order
        .into_iter()
        .map(|(unit_id, module)| {
            let items = grouped
                .remove(&(unit_id.clone(), module.clone()))
                .unwrap_or_default();
            UnlinkedStudyGroup {
                unit_name: unit_labels
                    .get(&unit_id)
                    .cloned()
                    .or_else(|| api_names.get(&unit_id).cloned())
                    .unwrap_or_else(|| unit_id.clone()),
                count: items.len(),
                unit_id,
                module,
                items,
            }
        })
        .collect()
}

/// 等价于 Python format_unlinked_study_record_warnings：逐组生成 [警告] 文案。
pub fn format_unlinked_study_record_warnings(
    groups: &[UnlinkedStudyGroup],
    sample_limit: usize,
) -> Vec<String> {
    groups
        .iter()
        .map(|group| {
            let mut sample = group
                .items
                .iter()
                .take(sample_limit)
                .cloned()
                .collect::<Vec<_>>()
                .join("、");
            if group.items.len() > sample_limit {
                sample.push_str(" 等");
            }
            let sample_part = if sample.is_empty() { String::new() } else { format!("（{}）", sample) };
            format!(
                "[警告] {} 学习记录中有 {} 项「{}」必修/计分任务未完成{}，「教程目录」中无对应入口，请前往对应模块（如手机端 App）单独完成",
                group.unit_name, group.count, group.module, sample_part
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn unit(tree: Value) -> StudyUnit {
        StudyUnit {
            unit_id: "u1".into(),
            tree: vec![tree],
        }
    }

    fn container(role: &str, name: &str, children: Vec<Value>) -> Value {
        json!({"role": role, "name": name, "children": children})
    }

    fn leaf_json(
        id: i64,
        role: &str,
        name: &str,
        scored: Option<bool>,
        score: Option<f64>,
        progress: Option<i64>,
    ) -> Value {
        let mut v = json!({"nodeId": id, "role": role, "name": name});
        if let Some(flag) = scored {
            v["scoreTaskFlag"] = json!(flag);
        }
        if let Some(score) = score {
            v["score"] = json!(score);
        }
        if let Some(progress) = progress {
            v["finishProgress"] = json!(progress);
        }
        v
    }

    fn leaf(id: &str, tab_type: &str, name: &str, progress: Option<i64>) -> LeafNode {
        LeafNode {
            node_id: id.into(),
            tab_type: tab_type.into(),
            name: name.into(),
            finish_progress: progress,
        }
    }

    fn task(title: &str, section: &str, unit_id: &str) -> TaskInfo {
        TaskInfo {
            l1_title: title.into(),
            section: section.into(),
            unit_id: unit_id.into(),
            ..TaskInfo::default()
        }
    }

    fn root(children: Vec<Value>) -> Value {
        json!({"nodeId": "u1", "role": "unit", "name": "Unit 1", "children": children})
    }

    // tests/test_core_modules.py::test_build_record_index_leaf_and_container_aggregation
    #[test]
    fn test_build_record_index_leaf_and_container_aggregation() {
        let part1 = leaf_json(1, "task", "Part 1", Some(true), Some(80.0), Some(100));
        let mut part1 = part1;
        part1["taskQuesTotalScore"] = json!(2);
        let mut part2 = leaf_json(2, "video", "Part 2", Some(false), Some(60.0), Some(0));
        part2["taskQuesTotalScore"] = json!(1);
        let task_a = container("node", "Task A", vec![part1, part2]);
        let task_b1 = leaf_json(3, "task", "Task B", Some(false), Some(70.0), Some(50));
        let task_b2 = leaf_json(4, "task", "Task B", Some(true), Some(90.0), Some(100));
        let task_c = leaf_json(5, "task", "Task C", Some(true), Some(85.5), Some(30));
        let units = vec![unit(root(vec![container(
            "section",
            "Reading",
            vec![task_a, task_b1, task_b2, task_c],
        )]))];

        let index = build_record_index(&units);
        let key_a = task_key("u1", "Reading", "task a");
        let key_b = task_key("u1", "Reading", "Task B");
        let key_c = task_key("u1", "reading", "TASK C");
        let record_a = index.get(&key_a).expect("容器聚合记录");
        assert_eq!(record_a.scored, Some(true));
        assert_eq!(record_a.score, Some(80.0));
        assert_eq!(record_a.progress, Some(50));
        assert!(index.is_ambiguous(&key_b), "重复键必须标记为无法归属");
        assert_eq!(index.get(&key_b), None);
        let record_c = index.get(&key_c).expect("叶子记录");
        assert_eq!(
            record_c,
            TaskRecord {
                scored: Some(true),
                score: Some(85.5),
                progress: Some(30)
            }
        );
        // 保留 Task A 的容器聚合记录及其两个叶子记录。
        assert_eq!(index.len(), 5);
        assert_eq!(
            index.get(&task_key("u1", "Reading/Task A", "Part 1")),
            Some(TaskRecord {
                scored: Some(true),
                score: Some(80.0),
                progress: Some(100),
            })
        );
        assert_eq!(
            index.get(&task_key("u1", "Reading/Task A", "Part 2")),
            Some(TaskRecord {
                scored: Some(false),
                score: Some(60.0),
                progress: Some(0),
            })
        );
        assert!(build_grading_index(&units).get(&key_a) == Some(&true));
        assert!(!build_grading_index(&units).contains_key(&key_b));
    }

    // tests/test_core_modules.py::test_build_unit_names_normalizes_whitespace
    #[test]
    fn test_build_unit_names_normalizes_whitespace() {
        let units = vec![
            unit(
                json!({"nodeId": "u1", "role": "unit", "name": "Unit 2   Culture", "children": []}),
            ),
            StudyUnit {
                unit_id: "u2".into(),
                tree: vec![
                    json!({"nodeId": "u2", "role": "unit", "caption": " Preview ", "children": []}),
                ],
            },
            StudyUnit {
                unit_id: "u3".into(),
                tree: vec![json!({"nodeId": "u3", "role": "section", "name": "Not Unit"})],
            },
            StudyUnit {
                unit_id: "".into(),
                tree: vec![json!({"nodeId": "", "role": "unit", "name": "Empty"})],
            },
        ];
        let names = build_unit_names(&units);
        assert_eq!(names.get("u1").map(String::as_str), Some("Unit 2 Culture"));
        assert_eq!(names.get("u2").map(String::as_str), Some("Preview"));
        assert!(!names.contains_key("u3"));
        assert!(!names.contains_key(""));
    }

    // tests/test_core_modules.py::test_assign_task_records_upgrades_placeholder_status_and_handles_duplicates
    #[test]
    fn test_assign_task_records_upgrades_placeholder_status_and_handles_duplicates() {
        let units = vec![unit(root(vec![container(
            "section",
            "",
            vec![
                leaf_json(1, "task", "Done Task", Some(true), Some(100.0), Some(100)),
                leaf_json(2, "task", "Doing Task", None, None, Some(40)),
                leaf_json(3, "task", "Locked", Some(false), None, Some(100)),
                leaf_json(4, "task", "Dup", Some(true), None, Some(100)),
                leaf_json(5, "task", "Dup", Some(true), None, Some(100)),
            ],
        )]))];
        let index = build_record_index(&units);
        let mut tasks = vec![
            TaskInfo {
                status_text: "加载中...".into(),
                ..task("Done Task", "", "u1")
            },
            TaskInfo {
                status_text: String::new(),
                ..task("Doing Task", "", "u1")
            },
            TaskInfo {
                status: TaskStatus::Done,
                status_text: "非占位".into(),
                ..task("Locked", "", "u1")
            },
            task("Dup", "", "u1"),
            task("Dup", "", "u1"),
            task("Done Task", "", ""),
        ];
        assign_task_records(&mut tasks, &index);
        assert_eq!(tasks[0].status, TaskStatus::Done);
        assert_eq!(tasks[0].status_text, "已完成");
        assert_eq!(tasks[1].status, TaskStatus::Doing);
        assert_eq!(tasks[1].status_text, "进行中");
        assert_eq!(tasks[2].status, TaskStatus::Done);
        assert_eq!(tasks[2].status_text, "非占位");
        assert_eq!(tasks[3].is_scored, None);
        assert_eq!(tasks[4].is_scored, None);
        assert_eq!(tasks[5].is_scored, None, "无单元 id 的行不归属");
        assert_eq!(tasks[0].score, Some(100.0));
    }

    // tests/test_core_modules.py::test_build_leaf_index_collects_nested_leaves_and_flags_duplicate_rows
    #[test]
    fn test_build_leaf_index_collects_nested_leaves_and_flags_duplicate_rows() {
        let units = vec![unit(root(vec![
            container(
                "node",
                "Multi",
                vec![
                    leaf_json(10, "task", "g1", None, None, Some(100)),
                    container(
                        "node",
                        "Sub",
                        vec![leaf_json(11, "text", "g2", None, None, None)],
                    ),
                ],
            ),
            container(
                "node",
                "Empty",
                vec![leaf_json(12, "video", "g3", None, None, Some(50))],
            ),
            container(
                "node",
                "Row",
                vec![leaf_json(13, "task", "g4", None, None, Some(100))],
            ),
            container(
                "node",
                "Row",
                vec![leaf_json(14, "task", "g5", None, None, Some(100))],
            ),
        ]))];
        let index = build_leaf_index(&units);
        let nested_key = task_key("u1", "", "multi");
        let leaves = index.get(&nested_key).expect("嵌套叶子");
        assert_eq!(
            leaves
                .iter()
                .map(|l| l.node_id.as_str())
                .collect::<Vec<_>>(),
            vec!["10", "11"]
        );
        assert_eq!(leaves[1].name, "g2");
        assert_eq!(leaves[1].finish_progress, None);
        assert_eq!(
            index.get(&task_key("u1", "multi", "sub")).unwrap()[0].node_id,
            "11"
        );
        assert_eq!(
            index.get(&task_key("u1", "", "empty")).unwrap()[0].finish_progress,
            Some(50)
        );
        let row_key = task_key("u1", "", "row");
        assert!(index.get(&row_key).is_none(), "重复容器行 → None");
        assert_eq!(index.len(), 4);
    }

    // tests/test_core_modules.py::test_summarize_leaf_completion_treats_missing_progress_as_incomplete
    #[test]
    fn test_summarize_leaf_completion_treats_missing_progress_as_incomplete() {
        let leaves = vec![
            leaf("g0", "video", "Clip", None),
            leaf("g1", "task", "Quiz", Some(100)),
        ];
        let summary = summarize_leaf_completion(&leaves, None);
        assert_eq!(summary.total, 2);
        assert_eq!(summary.completed, 1);
        assert_eq!(summary.complete, false);
        assert_eq!(summary.pending[0].node_id, "g0");
        let fresh: HashMap<String, Option<i64>> =
            [("g0".to_string(), Some(100)), ("g1".to_string(), Some(100))]
                .into_iter()
                .collect();
        let summary = summarize_leaf_completion(&leaves, Some(&fresh));
        assert!(summary.complete);
        assert_eq!(summary.completed, 2);
        assert!(
            !summarize_leaf_completion(&[], None).complete,
            "无叶子不算完成"
        );
    }

    // tests/test_core_modules.py::test_relaxed_caliber_can_confirm_row_and_records_excluded_leaves
    #[test]
    fn test_relaxed_caliber_can_confirm_row_and_records_excluded_leaves() {
        let leaves = vec![
            leaf("v1", "video", "Watch", Some(100)),
            leaf("d1", "discussion", "Debate", None),
            leaf("t1", "task", "上传附件作业", Some(100)),
        ];
        let summary = summarize_automatable_completion(&leaves, None);
        assert_eq!(summary.summary.total, 1);
        assert_eq!(summary.summary.completed, 1);
        assert!(summary.summary.complete);
        assert_eq!(summary.excluded_count, 2);
        let ids: Vec<&str> = summary
            .excluded
            .iter()
            .map(|e| e.node_id.as_str())
            .collect();
        assert_eq!(ids, vec!["d1", "t1"]);
        assert_eq!(summary.excluded[0].excluded_reason, "讨论区需人工参与");
        assert_eq!(summary.excluded[1].excluded_reason, "需手动上传附件");
        assert_eq!(summary.excluded[1].finish_progress, Some(100));
    }

    // tests/test_core_modules.py::test_listening_objective_task_is_not_manual_upload
    #[test]
    fn test_listening_objective_task_is_not_manual_upload() {
        assert!(leaf_is_automatable(&leaf(
            "a",
            "task",
            "听音频后选择",
            None
        )));
        assert!(leaf_is_automatable(&leaf("b", "task", "听力音频", None)));
        assert!(leaf_is_automatable(&leaf(
            "c",
            "video",
            "Lesson video",
            None
        )));
        let upload = leaf("d", "task", "拍照上传作业", None);
        assert!(!leaf_is_automatable(&upload));
        assert_eq!(leaf_exclusion_reason(&upload), "需手动上传附件");
        let discussion = leaf("e", "discussion", "讨论区", None);
        assert!(!leaf_is_automatable(&discussion));
        assert_eq!(leaf_exclusion_reason(&discussion), "讨论区需人工参与");
        assert_eq!(leaf_exclusion_reason(&leaf("f", "text", "Read", None)), "");
        assert_eq!(leaf_type_text("ut"), "单元测试");
        assert_eq!(leaf_type_text(""), "未知");
        assert_eq!(leaf_type_text("quiz"), "quiz");
    }

    // tests/test_core_modules.py::test_attach_task_leaves_and_pending_text
    #[test]
    fn test_attach_task_leaves_and_pending_text() {
        let units = vec![unit(root(vec![
            container(
                "section",
                "Reading",
                vec![container(
                    "node",
                    "Row",
                    vec![
                        leaf_json(1, "task", "A", None, None, None),
                        leaf_json(2, "text", "B", None, None, None),
                    ],
                )],
            ),
            container(
                "section",
                "Listening",
                vec![
                    container(
                        "node",
                        "Dup",
                        vec![leaf_json(3, "task", "C", None, None, None)],
                    ),
                    container(
                        "node",
                        "Dup",
                        vec![leaf_json(4, "task", "D", None, None, None)],
                    ),
                ],
            ),
        ]))];
        let index = build_leaf_index(&units);
        let mut tasks = vec![
            task("Row", "Reading", "u1"),
            task("Dup", "Listening", "u1"),
            task("Dup", "Listening", "u1"),
            task("Row", "Reading", ""),
        ];
        attach_task_leaves(&mut tasks, &index);
        assert_eq!(tasks[0].leaf_nodes.as_ref().map(|l| l.len()), Some(2));
        assert!(tasks[1].leaf_nodes.is_none());
        assert!(tasks[2].leaf_nodes.is_none());
        assert!(tasks[3].leaf_nodes.is_none());
        let pending: Vec<LeafRef> = (0..9)
            .map(|i| LeafRef {
                node_id: format!("g{}", i),
                tab_type: "text".into(),
                name: String::new(),
            })
            .collect();
        let text = leaf_pending_text(&pending, None);
        assert!(text.starts_with("text:g0、text:g1、text:g2、text:g3、text:g4"));
        assert!(text.ends_with(" …(+4)"), "{}", text);
        assert_eq!(leaf_pending_text(&pending[..2], None), "text:g0、text:g1");
        assert_eq!(leaf_pending_text(&[], None), "");
    }

    // tests/test_core_modules.py::test_formatting_and_selectable_helpers
    #[test]
    fn test_formatting_and_selectable_helpers() {
        assert_eq!(grading_text(Some(true)), "计分");
        assert_eq!(grading_text(Some(false)), "不计分");
        assert_eq!(grading_text(None), "计分未知");
        assert_eq!(score_text(Some(80.0)), "80");
        assert_eq!(score_text(Some(85.5)), "85.5");
        assert_eq!(score_text(None), "");
        let mut t = task("A", "", "u1");
        assert!(selectable_task(&t, true));
        t.is_scored = Some(false);
        assert!(selectable_task(&t, false));
        assert!(!selectable_task(&t, true));
        t.is_scored = None;
        assert!(selectable_task(&t, true));
        let mut graded = GradingIndex::new();
        graded.insert(task_key("u1", "", "a"), false);
        assign_task_scoring(std::slice::from_mut(&mut t), &graded);
        assert_eq!(t.is_scored, Some(false));
        assert_eq!(row_status_text("doing"), "进行中");
        assert_eq!(row_status_text("needs_upload"), "未知");
    }

    // tests/test_core_modules.py::test_find_unlinked_study_records_reports_missing_compulsory_modules
    #[test]
    fn test_find_unlinked_study_records_reports_missing_compulsory_modules() {
        let units = vec![unit(root(vec![
            container(
                "section",
                "Module A",
                vec![
                    container(
                        "node",
                        "Linked Task",
                        vec![leaf_json(1, "task", "Part", Some(true), None, Some(10))],
                    ),
                    leaf_json(2, "task", "Homework 1", None, None, Some(50)),
                    leaf_json(3, "task", "Homework 2", Some(true), None, None),
                    leaf_json(4, "task", "Optional", None, None, None),
                    leaf_json(5, "task", "Finished", Some(true), None, Some(100)),
                ],
            ),
            container(
                "section",
                "Module B",
                vec![leaf_json(6, "ut", "Test", Some(true), None, Some(0))],
            ),
        ]))];
        let mut tasks = vec![task("Linked Task", "Module A", "u1")];
        tasks[0].unit_label = "Unit 1".into();
        let groups = find_unlinked_study_records(&units, &tasks, None);
        assert_eq!(groups.len(), 2, "groups={groups:#?}");
        assert_eq!(groups[0].unit_name, "Unit 1");
        assert_eq!(groups[0].module, "Module A");
        assert_eq!(groups[0].count, 1);
        assert_eq!(groups[0].items, vec!["Homework 2"]);
        assert_eq!(groups[1].module, "Module B");
        assert!(groups[1].items.contains(&"Test".to_string()));
        let mut leaf2 = leaf_json(2, "task", "Homework 1", None, None, None);
        leaf2["required"] = json!(true);
        let mut units_req = units.clone();
        units_req[0].tree[0]["children"][0]["children"][1] = leaf2.clone();
        let groups_req = find_unlinked_study_records(&units_req, &tasks, None);
        assert_eq!(groups_req[0].count, 2, "required=true 也算必修");
        let warnings = format_unlinked_study_record_warnings(&groups, 2);
        assert_eq!(warnings.len(), 2);
        assert_eq!(
            warnings[0],
            "[警告] Unit 1 学习记录中有 1 项「Module A」必修/计分任务未完成（Homework 2），「教程目录」中无对应入口，请前往对应模块（如手机端 App）单独完成"
        );
        assert!(find_unlinked_study_records(&units, &[], None).is_empty());
        let mut other = task("X", "", "u2");
        other.unit_label = "Unit 2".into();
        assert!(
            find_unlinked_study_records(&units, &[other], None).is_empty(),
            "未扫描的单元不统计"
        );
    }

    // tests/test_core_modules.py::test_leaf_detail_rows_texts（leaf_detail_rows 文案）
    #[test]
    fn test_leaf_detail_rows_state_texts() {
        let leaves = vec![
            leaf("g0", "video", "Clip", Some(100)),
            leaf("g1", "text", "Intro", None),
            leaf("g2", "task", "Quiz", Some(40)),
            leaf("g3", "discussion", "Debate", Some(100)),
            leaf("g4", "task", "上传附件", Some(20)),
        ];
        let rows = leaf_detail_rows(&leaves, None);
        assert_eq!(rows[0].state_text, "已完成");
        assert_eq!(rows[0].reason, "");
        assert_eq!(rows[0].counted_text, "计入");
        assert_eq!(rows[0].progress_text, "100");
        assert_eq!(rows[1].state_text, "未完成：平台未返回进度");
        assert_eq!(rows[1].progress_text, "—");
        assert_eq!(rows[2].state_text, "未完成：40%");
        assert_eq!(rows[3].state_text, "未计入：讨论区需人工参与（已完成）");
        assert_eq!(rows[3].counted, false);
        assert_eq!(rows[3].reason, "");
        assert_eq!(rows[4].state_text, "未计入：需手动上传附件");
        assert_eq!(rows[4].type_text, "任务");
        let fresh: HashMap<String, Option<i64>> =
            [("g1".to_string(), Some(100))].into_iter().collect();
        assert_eq!(
            leaf_detail_rows(&leaves, Some(&fresh))[1].state_text,
            "已完成"
        );
        let excluded = vec![ExcludedLeaf {
            node_id: "d1".into(),
            tab_type: "discussion".into(),
            name: "Debate".into(),
            finish_progress: None,
            excluded_reason: "讨论区需人工参与".into(),
        }];
        assert_eq!(leaf_excluded_text(&excluded, None), "discussion:d1");
    }

    // 聚合分数：加权优先，其次计分子项均值，再次全部子项均值
    #[test]
    fn test_aggregate_leaf_children_prefers_weighted_score() {
        let mut a = leaf_json(1, "task", "A", Some(true), Some(80.0), Some(100));
        a["taskQuesTotalScore"] = json!(3);
        let mut b = leaf_json(2, "task", "B", Some(true), Some(90.0), Some(0));
        b["taskQuesTotalScore"] = json!(1);
        let weighted_values = vec![a, b];
        let weighted = aggregate_leaf_children(&weighted_values).unwrap();
        assert_eq!(weighted.score, Some(82.5));
        assert_eq!(weighted.progress, Some(50));
        assert_eq!(weighted.scored, Some(true));

        let c = leaf_json(3, "task", "C", Some(true), Some(80.0), None);
        let d = leaf_json(4, "task", "D", Some(false), Some(60.0), None);
        let simple_values = vec![c, d];
        let simple = aggregate_leaf_children(&simple_values).unwrap();
        assert_eq!(simple.scored, Some(true));
        assert_eq!(simple.score, Some(80.0), "无权重时取计分子项均值");
        assert_eq!(simple.progress, None);

        let mixed_values = vec![
            leaf_json(5, "video", "E", None, Some(101.0), Some(0)),
            leaf_json(6, "task", "F", None, Some(50.0), None),
        ];
        let mixed = aggregate_leaf_children(&mixed_values).unwrap();
        assert_eq!(mixed.score, Some(50.0), "超出 0..100 的分数被忽略");
        assert_eq!(mixed.progress, Some(0));
        let container_values = vec![container("node", "X", vec![])];
        assert!(aggregate_leaf_children(&container_values).is_none());
        assert!(aggregate_leaf_children(Vec::<&Value>::new()).is_none());
    }

    // 与 Python round(x, 1) 的边界行为保持一致
    #[test]
    fn test_round1_matches_python_round() {
        assert_eq!(round1(2.675), 2.7);
        assert_eq!(round1(0.125), 0.1);
        assert_eq!(round1(1.25), 1.2);
        assert_eq!(round1(85.5), 85.5);
        assert_eq!(round_half_even(0.5), 0);
        assert_eq!(round_half_even(1.5), 2);
        assert_eq!(round_half_even(49.5), 50);
        assert_eq!(clean_text("  Unit  TWO  "), "unit two");
        assert_eq!(
            path_parts(" Reading // Listening /"),
            vec!["reading", "listening"]
        );
        assert_eq!(truthy_text(Some(&json!(0))), "");
        assert_eq!(truthy_text(Some(&json!(7))), "7");
    }

    // 任务键计数：同一行名跨单元分别计数
    #[test]
    fn test_task_key_counts_per_unit() {
        let tasks = vec![
            task("Row", "", "u1"),
            task("Row", "", "u2"),
            task("Row", "", "u1"),
        ];
        let (_, counts) = task_key_counts(&tasks);
        assert_eq!(counts.get(&task_key("u1", "", "row")), Some(&2));
        assert_eq!(counts.get(&task_key("u2", "", "row")), Some(&1));
    }
}
