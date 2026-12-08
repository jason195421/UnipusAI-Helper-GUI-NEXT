//! Rust port of `unipus_helper/task_grading.py`.

use std::collections::{HashMap, HashSet};

use fancy_regex::Regex;
use serde_json::{json, Map, Value};

use crate::json_util::{as_f64, as_i64, as_text, casefold, is_int_number, is_number, object, strip, JsonMap};

pub type TaskKey = (String, Vec<String>, String);

fn clean(text: &str) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    casefold(strip(&collapsed))
}

fn path(section: &str) -> Vec<String> {
    section
        .split('/')
        .map(clean)
        .filter(|part| !part.is_empty())
        .collect()
}

fn is_leaf_node(node: &Value) -> bool {
    let Some(map) = object(node) else { return false };
    if matches!(
        map.get("role").map(as_text).as_deref(),
        Some("unit") | Some("section") | Some("node")
    ) {
        return false;
    }
    !matches!(map.get("children"), Some(Value::Array(children)) if !children.is_empty())
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round_ties_even() / 10.0
}

fn aggregate_leaf_children(children: &[&Value]) -> Option<JsonMap> {
    if children.is_empty() || !children.iter().all(|child| is_leaf_node(child)) {
        return None;
    }
    let flags: Vec<Option<bool>> = children
        .iter()
        .map(|child| object(child).and_then(|m| m.get("scoreTaskFlag")).and_then(|v| v.as_bool()))
        .collect();
    let scored = if flags.iter().any(|f| *f == Some(true)) {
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
    for child in children {
        let map = object(child)?;
        let raw_score = map.get("score");
        if let Some(score) = raw_score.filter(|v| is_number(v)).and_then(as_f64) {
            if (0.0..=100.0).contains(&score) {
                simple_scores.push(score);
                if map.get("scoreTaskFlag").and_then(|v| v.as_bool()) == Some(true) {
                    scored_scores.push(score);
                    if let Some(weight) = map
                        .get("taskQuesTotalScore")
                        .filter(|v| is_number(v))
                        .and_then(as_f64)
                        .filter(|w| *w > 0.0)
                    {
                        weighted_sum += score * weight;
                        weight_total += weight;
                    }
                }
            }
        }
    }
    let score = if weight_total > 0.0 {
        Some(round1(weighted_sum / weight_total))
    } else if !scored_scores.is_empty() {
        Some(round1(scored_scores.iter().sum::<f64>() / scored_scores.len() as f64))
    } else if !simple_scores.is_empty() {
        Some(round1(simple_scores.iter().sum::<f64>() / simple_scores.len() as f64))
    } else {
        None
    };

    let progresses: Vec<f64> = children
        .iter()
        .filter_map(|child| object(child).and_then(|m| m.get("finishProgress")))
        .filter(|v| is_number(v))
        .filter_map(as_f64)
        .collect();
    let progress = if progresses.len() == children.len() && progresses.iter().all(|p| *p >= 100.0) {
        Some(100)
    } else if progresses.iter().any(|p| *p > 0.0) {
        let avg = progresses.iter().sum::<f64>() / children.len() as f64;
        Some(avg.round_ties_even() as i64).map(|v| v.clamp(1, 99))
    } else if progresses.iter().any(|p| *p == 0.0) {
        Some(0)
    } else {
        None
    };

    let mut record = Map::new();
    record.insert("scored".into(), scored.map(Value::Bool).unwrap_or(Value::Null));
    record.insert("score".into(), score.map(|v| json!(v)).unwrap_or(Value::Null));
    record.insert(
        "progress".into(),
        progress.map(|v| json!(v)).unwrap_or(Value::Null),
    );
    Some(record)
}

pub fn build_unit_names(units: &[Value]) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for unit in units {
        let Some(map) = object(unit) else { continue };
        let Some(unit_id) = map.get("unit_id").filter(|v| !matches!(v, Value::Null)).map(as_text) else {
            continue;
        };
        if unit_id.is_empty() {
            continue;
        }
        let Some(tree) = map.get("tree").and_then(|v| v.as_array()) else { continue };
        for root in tree {
            let Some(root) = object(root) else { continue };
            if root.get("nodeId").map(as_text).as_deref() == Some(unit_id.as_str())
                && root.get("role").map(as_text).as_deref() == Some("unit")
            {
                let label = root
                    .get("name")
                    .filter(|v| !matches!(v, Value::Null))
                    .or_else(|| root.get("caption").filter(|v| !matches!(v, Value::Null)))
                    .map(as_text)
                    .unwrap_or_default();
                let label = strip(&label);
                if !label.is_empty() {
                    names.insert(unit_id.clone(), label.split_whitespace().collect::<Vec<_>>().join(" "));
                }
                break;
            }
        }
    }
    names
}

pub fn build_record_index(units: &[Value]) -> HashMap<TaskKey, Option<Value>> {
    let mut candidates: HashMap<TaskKey, Vec<Value>> = HashMap::new();
    let mut container_candidates: HashMap<TaskKey, Vec<Value>> = HashMap::new();

    fn visit(
        node: &Value,
        unit_id: &str,
        parents: &[String],
        candidates: &mut HashMap<TaskKey, Vec<Value>>,
        containers: &mut HashMap<TaskKey, Vec<Value>>,
    ) {
        let Some(map) = object(node) else { return };
        let name = [
            map.get("caption").filter(|v| !matches!(v, Value::Null)).map(as_text).unwrap_or_default(),
            map.get("name").filter(|v| !matches!(v, Value::Null)).map(as_text).unwrap_or_default(),
        ]
        .iter()
        .map(|s| strip(s))
        .collect::<Vec<_>>()
        .join(" ");
        let name = strip(&name).to_string();
        let children = map.get("children").and_then(|v| v.as_array());
        if let Some(children) = children.filter(|c| !c.is_empty()) {
            if map.get("role").map(as_text).as_deref() == Some("node") && !name.is_empty() {
                let refs: Vec<&Value> = children.iter().collect();
                if let Some(record) = aggregate_leaf_children(&refs) {
                    let key = (
                        unit_id.to_string(),
                        parents.iter().map(|p| clean(p)).collect(),
                        clean(&name),
                    );
                    containers.entry(key).or_default().push(Value::Object(record));
                }
            }
            let mut next = parents.to_vec();
            if !name.is_empty() {
                next.push(name);
            }
            for child in children {
                visit(child, unit_id, &next, candidates, containers);
            }
        } else if !matches!(
            map.get("role").map(as_text).as_deref(),
            Some("unit") | Some("section") | Some("node")
        ) && !name.is_empty()
        {
            let mut record = Map::new();
            record.insert(
                "scored".into(),
                map.get("scoreTaskFlag")
                    .and_then(|v| v.as_bool())
                    .map(Value::Bool)
                    .unwrap_or(Value::Null),
            );
            record.insert(
                "score".into(),
                map.get("score")
                    .filter(|v| is_number(v))
                    .and_then(as_f64)
                    .filter(|s| (0.0..=100.0).contains(s))
                    .map(|s| json!(round1(s)))
                    .unwrap_or(Value::Null),
            );
            record.insert(
                "progress".into(),
                map.get("finishProgress")
                    .filter(|v| is_number(v))
                    .and_then(as_f64)
                    .map(|p| json!(p as i64))
                    .unwrap_or(Value::Null),
            );
            let key = (
                unit_id.to_string(),
                parents.iter().map(|p| clean(p)).collect(),
                clean(&name),
            );
            candidates.entry(key).or_default().push(Value::Object(record));
        }
    }

    for unit in units {
        let Some(map) = object(unit) else { continue };
        let Some(unit_id) = map.get("unit_id").filter(|v| !matches!(v, Value::Null)).map(as_text) else {
            continue;
        };
        if unit_id.is_empty() {
            continue;
        }
        let Some(tree) = map.get("tree").and_then(|v| v.as_array()) else { continue };
        for root in tree {
            let Some(root) = object(root) else { continue };
            if root.get("nodeId").map(as_text).as_deref() == Some(unit_id.as_str())
                && root.get("role").map(as_text).as_deref() == Some("unit")
            {
                for child in root.get("children").and_then(|v| v.as_array()).map_or(&[][..], |v| v.as_slice()) {
                    visit(child, &unit_id, &[], &mut candidates, &mut container_candidates);
                }
                break;
            }
        }
    }

    let mut merged: HashMap<TaskKey, Option<Value>> = HashMap::new();
    for (key, records) in candidates {
        merged.insert(key, if records.len() == 1 { Some(records[0].clone()) } else { None });
    }
    for (key, records) in container_candidates {
        merged.entry(key).or_insert_with(|| {
            if records.len() == 1 { Some(records[0].clone()) } else { None }
        });
    }
    merged
}

pub fn build_grading_index(units: &[Value]) -> HashMap<TaskKey, Value> {
    build_record_index(units)
        .into_iter()
        .filter_map(|(key, record)| {
            record.and_then(|value| object(&value).and_then(|m| m.get("scored").cloned()))
                .map(|scored| (key, scored))
        })
        .collect()
}

pub fn score_text(score: Option<&Value>) -> String {
    match score {
        Some(Value::Number(number)) => number.as_f64().map(|v| format!("{}", v)).unwrap_or_default(),
        _ => String::new(),
    }
}

pub fn task_scoring(index: &HashMap<TaskKey, Value>, unit_id: &str, section: &str, name: &str) -> Option<Value> {
    index.get(&(unit_id.to_string(), path(section), clean(name))).cloned()
}

pub fn task_key(unit_id: Option<&str>, section: &str, name: &str) -> TaskKey {
    (
        unit_id.unwrap_or("").to_string(),
        path(section),
        clean(name),
    )
}

fn task_keys(tasks: &[Value]) -> Vec<TaskKey> {
    tasks
        .iter()
        .map(|task| {
            let map = object(task);
            let unit_id = map.and_then(|m| m.get("_unit_id")).map(as_text).unwrap_or_default();
            let section = map.and_then(|m| m.get("section")).map(as_text).unwrap_or_default();
            let name = map.and_then(|m| m.get("l1_title")).map(as_text).unwrap_or_default();
            (unit_id, path(&section), clean(&name))
        })
        .collect()
}

fn leaf_record(node: &Value) -> JsonMap {
    let map = object(node).cloned().unwrap_or_default();
    let progress = map.get("finishProgress").filter(|v| is_number(v)).and_then(as_i64);
    let name = map
        .get("name")
        .filter(|v| !matches!(v, Value::Null))
        .or_else(|| map.get("caption").filter(|v| !matches!(v, Value::Null)))
        .map(as_text)
        .unwrap_or_default();
    let mut record = Map::new();
    record.insert("nodeId".into(), json!(as_text(map.get("nodeId").unwrap_or(&Value::Null))));
    record.insert("tabType".into(), json!(as_text(map.get("tabType").unwrap_or(&Value::Null))));
    record.insert("name".into(), json!(strip(&name).to_string()));
    record.insert("finishProgress".into(), progress.map(|v| json!(v)).unwrap_or(Value::Null));
    record
}

pub fn build_leaf_index(units: &[Value]) -> HashMap<TaskKey, Option<Vec<JsonMap>>> {
    fn collect_leaves(node: &Value) -> Vec<JsonMap> {
        let Some(map) = object(node) else { return Vec::new() };
        let children = map.get("children").and_then(|v| v.as_array());
        match children {
            Some(children) if !children.is_empty() => children.iter().flat_map(collect_leaves).collect(),
            _ if is_leaf_node(node) => vec![leaf_record(node)],
            _ => Vec::new(),
        }
    }

    fn visit(
        node: &Value,
        unit_id: &str,
        parents: &[String],
        found: &mut HashMap<TaskKey, Vec<Vec<JsonMap>>>,
    ) {
        let Some(map) = object(node) else { return };
        let name = [
            map.get("caption").filter(|v| !matches!(v, Value::Null)).map(as_text).unwrap_or_default(),
            map.get("name").filter(|v| !matches!(v, Value::Null)).map(as_text).unwrap_or_default(),
        ]
        .iter()
        .map(|s| strip(s))
        .collect::<Vec<_>>()
        .join(" ");
        let name = strip(&name).to_string();
        let children = map.get("children").and_then(|v| v.as_array());
        if let Some(children) = children.filter(|c| !c.is_empty()) {
            if map.get("role").map(as_text).as_deref() == Some("node") && !name.is_empty() {
                let key = (
                    unit_id.to_string(),
                    parents.iter().map(|p| clean(p)).collect(),
                    clean(&name),
                );
                found.entry(key).or_default().push(collect_leaves(node));
            }
            let mut next = parents.to_vec();
            if !name.is_empty() {
                next.push(name);
            }
            for child in children {
                visit(child, unit_id, &next, found);
            }
        }
    }

    let mut found: HashMap<TaskKey, Vec<Vec<JsonMap>>> = HashMap::new();
    for unit in units {
        let Some(map) = object(unit) else { continue };
        let Some(unit_id) = map.get("unit_id").filter(|v| !matches!(v, Value::Null)).map(as_text) else {
            continue;
        };
        if unit_id.is_empty() {
            continue;
        }
        let Some(tree) = map.get("tree").and_then(|v| v.as_array()) else { continue };
        for root in tree {
            let Some(root) = object(root) else { continue };
            if root.get("nodeId").map(as_text).as_deref() == Some(unit_id.as_str())
                && root.get("role").map(as_text).as_deref() == Some("unit")
            {
                for child in root.get("children").and_then(|v| v.as_array()).map_or(&[][..], |v| v.as_slice()) {
                    visit(child, &unit_id, &[], &mut found);
                }
                break;
            }
        }
    }
    found
        .into_iter()
        .map(|(key, values)| {
            (
                key,
                if values.len() == 1 { Some(values[0].clone()) } else { None },
            )
        })
        .collect()
}

static MANUAL_UPLOAD_RE: std::sync::LazyLock<Regex> =
    std::sync::LazyLock::new(|| Regex::new(r"上传|附件|拍照").unwrap());
static PLACEHOLDER_STATUS_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
    Regex::new(r"(?i)^(?:已锁定|加载中\.{0,3}|loading\.{0,3}|locked)$").unwrap()
});

pub fn leaf_type_text(tab_type: Option<&str>) -> String {
    let value = tab_type.unwrap_or("");
    match value {
        "text" => "文本",
        "task" => "任务",
        "video" => "视频",
        "discussion" => "讨论",
        "ut" => "单元测试",
        "" => "未知",
        other => other,
    }
    .to_string()
}

pub fn leaf_is_automatable(leaf: &JsonMap) -> bool {
    let tab_type = leaf.get("tabType").map(as_text).unwrap_or_default();
    if tab_type == "discussion" {
        return false;
    }
    if tab_type == "task" {
        let name = leaf.get("name").map(as_text).unwrap_or_default();
        if MANUAL_UPLOAD_RE.is_match(&name).unwrap_or(false) {
            return false;
        }
    }
    true
}

pub fn leaf_exclusion_reason(leaf: &JsonMap) -> String {
    let tab_type = leaf.get("tabType").map(as_text).unwrap_or_default();
    if tab_type == "discussion" {
        return "讨论区需人工参与".to_string();
    }
    if tab_type == "task" {
        let name = leaf.get("name").map(as_text).unwrap_or_default();
        if MANUAL_UPLOAD_RE.is_match(&name).unwrap_or(false) {
            return "需手动上传附件".to_string();
        }
    }
    String::new()
}

fn leaf_progress(leaf: &JsonMap, fresh: Option<&JsonMap>) -> Option<Value> {
    let node_id = leaf.get("nodeId").map(as_text).unwrap_or_default();
    match fresh {
        Some(map) => map.get(&node_id).cloned(),
        None => leaf.get("finishProgress").cloned(),
    }
}

fn leaf_complete(progress: Option<&Value>) -> bool {
    progress
        .filter(|v| is_number(v))
        .and_then(as_f64)
        .map(|p| p >= 100.0)
        .unwrap_or(false)
}

fn leaf_identity(leaf: &JsonMap) -> JsonMap {
    let mut map = Map::new();
    for key in ["nodeId", "tabType", "name"] {
        map.insert(key.to_string(), leaf.get(key).cloned().unwrap_or(json!("")));
    }
    map
}

pub fn summarize_leaf_completion(
    leaves: &[JsonMap],
    fresh: Option<&JsonMap>,
) -> JsonMap {
    let mut completed = 0usize;
    let mut pending = Vec::new();
    for leaf in leaves {
        let progress = leaf_progress(leaf, fresh);
        if leaf_complete(progress.as_ref()) {
            completed += 1;
        } else {
            pending.push(Value::Object(leaf_identity(leaf)));
        }
    }
    let mut result = Map::new();
    result.insert("total".into(), json!(leaves.len()));
    result.insert("completed".into(), json!(completed));
    result.insert("pending".into(), Value::Array(pending));
    result.insert("complete".into(), json!(!leaves.is_empty() && completed == leaves.len()));
    result
}

pub fn summarize_automatable_completion(
    leaves: &[JsonMap],
    fresh: Option<&JsonMap>,
) -> JsonMap {
    let required: Vec<JsonMap> = leaves.iter().filter(|leaf| leaf_is_automatable(leaf)).cloned().collect();
    let mut excluded = Vec::new();
    for leaf in leaves {
        if leaf_is_automatable(leaf) {
            continue;
        }
        let progress = leaf_progress(leaf, fresh);
        let mut item = leaf_identity(leaf);
        item.insert(
            "finishProgress".into(),
            progress
                .as_ref()
                .filter(|v| is_number(v))
                .and_then(as_i64)
                .map(|v| json!(v))
                .unwrap_or(Value::Null),
        );
        item.insert("excludedReason".into(), json!(leaf_exclusion_reason(leaf)));
        excluded.push(Value::Object(item));
    }
    let mut summary = summarize_leaf_completion(&required, fresh);
    summary.insert("excluded".into(), Value::Array(excluded));
    summary.insert("excludedCount".into(), json!(excluded_count(leaves)));
    summary
}

fn excluded_count(leaves: &[JsonMap]) -> usize {
    leaves.iter().filter(|leaf| !leaf_is_automatable(leaf)).count()
}

pub fn leaf_detail_rows(leaves: &[JsonMap], fresh: Option<&JsonMap>) -> Vec<JsonMap> {
    let mut rows = Vec::new();
    for leaf in leaves {
        let progress = leaf_progress(leaf, fresh);
        let complete = leaf_complete(progress.as_ref());
        let automatable = leaf_is_automatable(leaf);
        let reason = leaf_exclusion_reason(leaf);
        let progress_int = progress.as_ref().filter(|v| is_number(v)).and_then(as_i64);
        let state_text = if automatable {
            if complete {
                "已完成".to_string()
            } else if progress.is_none() {
                "未完成：平台未返回进度".to_string()
            } else {
                format!("未完成：{}%", progress_int.unwrap_or(0))
            }
        } else {
            format!(
                "未计入：{}{}",
                reason,
                if complete { "（已完成）" } else { "" }
            )
        };
        let mut row = JsonMap::new();
        row.insert("nodeId".into(), json!(as_text(leaf.get("nodeId").unwrap_or(&Value::Null))));
        row.insert("tabType".into(), json!(as_text(leaf.get("tabType").unwrap_or(&Value::Null))));
        row.insert(
            "typeText".into(),
            json!(leaf_type_text(Some(&as_text(leaf.get("tabType").unwrap_or(&Value::Null))))),
        );
        let name = as_text(leaf.get("name").unwrap_or(&Value::Null));
        let fallback = as_text(leaf.get("nodeId").unwrap_or(&Value::Null));
        row.insert("name".into(), json!(if name.is_empty() { fallback } else { name }));
        row.insert("finishProgress".into(), progress_int.map(|v| json!(v)).unwrap_or(Value::Null));
        row.insert(
            "progressText".into(),
            json!(progress_int.map(|v| v.to_string()).unwrap_or_else(|| "—".to_string())),
        );
        row.insert("counted".into(), json!(automatable));
        row.insert("countedText".into(), json!(if automatable { "计入" } else { "未计入" }));
        row.insert("excludedReason".into(), json!(reason));
        row.insert("complete".into(), json!(complete));
        row.insert("reason".into(), json!(if complete { String::new() } else { state_text.clone() }));
        row.insert("stateText".into(), json!(state_text));
        rows.push(row);
    }
    rows
}

pub fn row_status_text(status: &str) -> String {
    match status {
        "done" => "已完成",
        "doing" => "进行中",
        "todo" => "未开始",
        _ => "未知",
    }
    .to_string()
}

fn text_or_qmark(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(value) if !matches!(value, Value::Null) => as_text(value),
        _ => "?".to_string(),
    }
}

fn join_items(items: Vec<String>, limit: usize) -> String {
    let mut text = items.iter().take(limit).cloned().collect::<Vec<_>>().join("、");
    if items.len() > limit {
        text.push_str(&format!(" …(+{})", items.len() - limit));
    }
    text
}

pub fn leaf_excluded_text(excluded: &[Value], limit: usize) -> String {
    let parts: Vec<String> = excluded
        .iter()
        .map(|item| {
            let map = object(item).cloned().unwrap_or_default();
            format!(
                "{}:{}",
                text_or_qmark(map.get("tabType")),
                text_or_qmark(map.get("nodeId"))
            )
        })
        .collect();
    join_items(parts, limit)
}

pub fn leaf_pending_text(pending: &[Value], limit: usize) -> String {
    let parts: Vec<String> = pending
        .iter()
        .map(|item| {
            let map = object(item).cloned().unwrap_or_default();
            format!(
                "{}:{}",
                text_or_qmark(map.get("tabType")),
                text_or_qmark(map.get("nodeId"))
            )
        })
        .collect();
    join_items(parts, limit)
}

pub fn attach_task_leaves(tasks: &mut [Value], index: &HashMap<TaskKey, Option<Vec<JsonMap>>>) {
    let keys = task_keys(tasks);
    let mut counts: HashMap<TaskKey, usize> = HashMap::new();
    for key in &keys {
        *counts.entry(key.clone()).or_default() += 1;
    }
    for (task, key) in tasks.iter_mut().zip(keys) {
        let Some(map) = object_mut(task) else { continue };
        let leaves = if !key.0.is_empty() && counts.get(&key) == Some(&1) {
            index.get(&key).cloned().flatten()
        } else {
            None
        };
        map.insert(
            "_leaf_nodes".into(),
            leaves
                .map(|rows| Value::Array(rows.into_iter().map(Value::Object).collect()))
                .unwrap_or(Value::Null),
        );
    }
}

fn object_mut(value: &mut Value) -> Option<&mut JsonMap> {
    match value {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

pub fn assign_task_scoring(tasks: &mut [Value], index: &HashMap<TaskKey, Value>) {
    let keys = task_keys(tasks);
    let mut counts: HashMap<TaskKey, usize> = HashMap::new();
    for key in &keys {
        *counts.entry(key.clone()).or_default() += 1;
    }
    for (task, key) in tasks.iter_mut().zip(keys) {
        let Some(map) = object_mut(task) else { continue };
        let scored = if !key.0.is_empty() && counts.get(&key) == Some(&1) {
            index.get(&key).cloned()
        } else {
            None
        };
        map.insert("is_scored".into(), scored.unwrap_or(Value::Null));
    }
}

pub fn assign_task_records(tasks: &mut [Value], index: &HashMap<TaskKey, Option<Value>>) {
    let keys = task_keys(tasks);
    let mut counts: HashMap<TaskKey, usize> = HashMap::new();
    for key in &keys {
        *counts.entry(key.clone()).or_default() += 1;
    }
    for (task, key) in tasks.iter_mut().zip(keys) {
        let Some(map) = object_mut(task) else { continue };
        let record = if !key.0.is_empty() && counts.get(&key) == Some(&1) {
            index.get(&key).cloned().flatten()
        } else {
            None
        };
        let record = record.and_then(|v| object(&v).cloned()).unwrap_or_default();
        let scored = record.get("scored").cloned().unwrap_or(Value::Null);
        let score = record.get("score").cloned().unwrap_or(Value::Null);
        let progress = record.get("progress").cloned().unwrap_or(Value::Null);
        map.insert("is_scored".into(), scored);
        map.insert("score".into(), score.clone());
        map.insert("progress".into(), progress.clone());
        if map.get("status").map(as_text).as_deref() == Some("unknown") && is_int_number(&progress) {
            let status_text = map.get("status_text").map(as_text).unwrap_or_default();
            let placeholder = status_text.is_empty()
                || PLACEHOLDER_STATUS_RE.is_match(&status_text).unwrap_or(false);
            let progress_i = as_i64(&progress).unwrap_or(0);
            if progress_i >= 100 {
                map.insert("status".into(), json!("done"));
                if placeholder {
                    map.insert("status_text".into(), json!("已完成"));
                }
            } else if progress_i > 0 {
                map.insert("status".into(), json!("doing"));
                if placeholder {
                    map.insert("status_text".into(), json!("进行中"));
                }
            }
        }
    }
}

pub fn grading_text(scored: Option<bool>) -> String {
    match scored {
        Some(true) => "计分",
        Some(false) => "不计分",
        None => "计分未知",
    }
    .to_string()
}

pub fn selectable_task(task: &JsonMap, exclude_ungraded: bool) -> bool {
    !(exclude_ungraded && task.get("is_scored") == Some(&Value::Bool(false)))
}

pub fn find_unlinked_study_records(
    units: &[Value],
    tasks: &[Value],
    unit_names: Option<&HashMap<String, String>>,
) -> Vec<JsonMap> {
    if units.is_empty() || tasks.is_empty() {
        return Vec::new();
    }
    let scanned_units: HashSet<String> = tasks
        .iter()
        .filter_map(|t| object(t))
        .filter_map(|m| m.get("_unit_id").filter(|v| !matches!(v, Value::Null)).map(as_text))
        .filter(|s| !s.is_empty())
        .collect();
    if scanned_units.is_empty() {
        return Vec::new();
    }
    let linked_keys: HashSet<TaskKey> = tasks
        .iter()
        .filter_map(|t| object(t))
        .filter(|m| m.get("_unit_id").is_some_and(|v| !matches!(v, Value::Null)))
        .map(|m| {
            task_key(
                Some(&m.get("_unit_id").map(as_text).unwrap_or_default()),
                &m.get("section").map(as_text).unwrap_or_default(),
                &m.get("l1_title").map(as_text).unwrap_or_default(),
            )
        })
        .collect();
    let mut unit_labels: HashMap<String, String> = HashMap::new();
    for task in tasks {
        let Some(map) = object(task) else { continue };
        let unit_id = map.get("_unit_id").map(as_text).unwrap_or_default();
        let label = map.get("unit_label").map(as_text).unwrap_or_default();
        let label = strip(&label);
        if !unit_id.is_empty() && !label.is_empty() {
            unit_labels.entry(unit_id).or_insert_with(|| label.to_string());
        }
    }
    let api_names = unit_names.cloned().unwrap_or_default();
    let mut grouped: HashMap<(String, String), Vec<String>> = HashMap::new();
    let mut group_order: Vec<(String, String)> = Vec::new();

    fn visit(
        node: &Value,
        unit_id: &str,
        parents: &[String],
        top_module: &str,
        linked: &HashSet<TaskKey>,
        grouped: &mut HashMap<(String, String), Vec<String>>,
        order: &mut Vec<(String, String)>,
    ) {
        let Some(map) = object(node) else { return };
        let name = [
            map.get("caption").filter(|v| !matches!(v, Value::Null)).map(as_text).unwrap_or_default(),
            map.get("name").filter(|v| !matches!(v, Value::Null)).map(as_text).unwrap_or_default(),
        ]
        .iter()
        .map(|s| strip(s))
        .collect::<Vec<_>>()
        .join(" ");
        let name = strip(&name).to_string();
        let key: TaskKey = (
            unit_id.to_string(),
            parents.iter().map(|p| clean(p)).collect(),
            clean(&name),
        );
        if !name.is_empty() && linked.contains(&key) {
            return;
        }
        let module_name = if top_module.is_empty() { name.clone() } else { top_module.to_string() };
        let children = map.get("children").and_then(|v| v.as_array());
        if let Some(children) = children.filter(|c| !c.is_empty()) {
            let mut next = parents.to_vec();
            if !name.is_empty() {
                next.push(name);
            }
            for child in children {
                visit(child, unit_id, &next, &module_name, linked, grouped, order);
            }
            return;
        }
        if !is_leaf_node(node) || name.is_empty() {
            return;
        }
        let important = map.get("scoreTaskFlag").and_then(|v| v.as_bool()) == Some(true)
            || map.get("required").and_then(|v| v.as_bool()) == Some(true)
            || map.get("isRequired").and_then(|v| v.as_bool()) == Some(true);
        let done = map
            .get("finishProgress")
            .filter(|v| is_number(v))
            .and_then(as_f64)
            .map(|p| p >= 100.0)
            .unwrap_or(false);
        if !important || done {
            return;
        }
        let group_key = (unit_id.to_string(), module_name.clone());
        if !grouped.contains_key(&group_key) {
            order.push(group_key.clone());
        }
        grouped.entry(group_key).or_default().push(name);
    }

    for unit in units {
        let Some(map) = object(unit) else { continue };
        let unit_id = map.get("unit_id").map(as_text).unwrap_or_default();
        if unit_id.is_empty() || !scanned_units.contains(&unit_id) {
            continue;
        }
        let Some(tree) = map.get("tree").and_then(|v| v.as_array()) else { continue };
        for root in tree {
            let Some(root) = object(root) else { continue };
            if root.get("nodeId").map(as_text).as_deref() == Some(unit_id.as_str())
                && root.get("role").map(as_text).as_deref() == Some("unit")
            {
                for child in root.get("children").and_then(|v| v.as_array()).map_or(&[][..], |v| v.as_slice()) {
                    visit(child, &unit_id, &[], "", &linked_keys, &mut grouped, &mut group_order);
                }
                break;
            }
        }
    }

    group_order
        .into_iter()
        .map(|(unit_id, module_name)| {
            let items = grouped.get(&(unit_id.clone(), module_name.clone())).cloned().unwrap_or_default();
            let mut result = JsonMap::new();
            result.insert("unit_id".into(), json!(unit_id.clone()));
            let unit_name = unit_labels
                .get(&unit_id)
                .or_else(|| api_names.get(&unit_id))
                .cloned()
                .unwrap_or_else(|| unit_id.clone());
            result.insert("unit_name".into(), json!(unit_name));
            result.insert("module".into(), json!(module_name));
            result.insert("count".into(), json!(items.len()));
            result.insert("items".into(), Value::Array(items.into_iter().map(Value::String).collect()));
            result
        })
        .collect()
}

pub fn format_unlinked_study_record_warnings(groups: &[JsonMap], sample_limit: usize) -> Vec<String> {
    groups
        .iter()
        .map(|group| {
            let items: Vec<String> = group
                .get("items")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().map(as_text).collect())
                .unwrap_or_default();
            let mut sample = items.iter().take(sample_limit).cloned().collect::<Vec<_>>().join("、");
            if items.len() > sample_limit {
                sample.push_str(" 等");
            }
            let sample_part = if sample.is_empty() { String::new() } else { format!("（{}）", sample) };
            format!(
                "[警告] {} 学习记录中有 {} 项「{}」必修/计分任务未完成{}，「教程目录」中无对应入口，请前往对应模块（如手机端 App）单独完成",
                as_text(group.get("unit_name").unwrap_or(&Value::Null)),
                as_text(group.get("count").unwrap_or(&Value::Null)),
                as_text(group.get("module").unwrap_or(&Value::Null)),
                sample_part
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_record_index_with_weighted_scores() {
        let units = vec![json!({
            "unit_id": "u1",
            "tree": [{
                "nodeId": "u1", "role": "unit", "name": "Unit 1", "children": [{
                    "role": "section", "name": "Reading", "children": [
                        {"role": "task", "name": "Pre-reading", "scoreTaskFlag": true, "score": 85.46, "finishProgress": 100},
                        {"role": "node", "caption": "Quiz Group", "children": [
                            {"role": "task", "name": "Part 1", "scoreTaskFlag": true, "score": 100, "taskQuesTotalScore": 3, "finishProgress": 100},
                            {"role": "task", "name": "Part 2", "scoreTaskFlag": true, "score": 60, "taskQuesTotalScore": 1, "finishProgress": 50}
                        ]}
                    ]
                }]
            }]
        })];
        let index = build_record_index(&units);
        let pre = index.get(&("u1".into(), vec!["reading".into()], "pre-reading".into())).unwrap().as_ref().unwrap();
        assert_eq!(pre["score"], json!(85.5));
        let quiz = index.get(&("u1".into(), vec!["reading".into()], "quiz group".into())).unwrap().as_ref().unwrap();
        assert_eq!(quiz["score"], json!(90.0));
        assert_eq!(quiz["progress"], json!(75));
    }

    #[test]
    fn summarizes_leaves_and_exclusions() {
        let leaves = vec![
            json!({"nodeId": "g1", "tabType": "text", "name": "Reading", "finishProgress": 100}),
            json!({"nodeId": "g2", "tabType": "discussion", "name": "讨论", "finishProgress": null}),
        ]
        .into_iter()
        .map(|v| object(&v).unwrap().clone())
        .collect::<Vec<_>>();
        let strict = summarize_leaf_completion(&leaves, None);
        assert_eq!(strict["complete"], json!(false));
        let relaxed = summarize_automatable_completion(&leaves, None);
        assert_eq!(relaxed["complete"], json!(true));
        assert_eq!(relaxed["excludedCount"], json!(1));
    }
}
