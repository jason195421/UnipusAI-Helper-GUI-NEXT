//! JSON-lines bridge used by the Python desktop UI while the UI shell is migrated.

use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead, Write};

use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use unipus_bot::catalog::TaskInfo;
use unipus_bot::grading::{self, ExcludedLeaf, LeafNode, LeafRef, StudyUnit};
use unipus_core::config::{Browser, SkipRecordMode};
use unipus_core::model::Question;
use unipus_core::text;
use unipus_llm::accuracy::{self, AccuracyController};

struct BridgeState {
    next_controller: u64,
    controllers: HashMap<String, AccuracyController>,
}

impl Default for BridgeState {
    fn default() -> Self {
        Self {
            next_controller: 1,
            controllers: HashMap::new(),
        }
    }
}

pub fn run() -> Result<std::process::ExitCode> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    let mut state = BridgeState::default();
    let mut line = String::new();

    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(request) => match dispatch(&request, &mut state) {
                Ok(value) => json!({"ok": true, "value": value}),
                Err(error) => json!({"ok": false, "error": error.to_string()}),
            },
            Err(error) => json!({"ok": false, "error": format!("invalid bridge request: {error}")}),
        };
        serde_json::to_writer(&mut output, &response)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn field<'a>(request: &'a Value, name: &str) -> Result<&'a Value> {
    request
        .get(name)
        .ok_or_else(|| anyhow!("missing bridge field: {name}"))
}

fn string<'a>(request: &'a Value, name: &str) -> Result<&'a str> {
    field(request, name)?
        .as_str()
        .ok_or_else(|| anyhow!("bridge field {name} must be a string"))
}

fn json_units(request: &Value) -> Result<Vec<StudyUnit>> {
    serde_json::from_value(field(request, "units")?.clone())
        .map_err(|error| anyhow!("invalid study units: {error}"))
}

fn json_leaves(request: &Value) -> Result<Vec<LeafNode>> {
    serde_json::from_value(field(request, "leaves")?.clone())
        .map_err(|error| anyhow!("invalid leaves: {error}"))
}

fn fresh_progress(request: &Value) -> Result<Option<HashMap<String, Option<i64>>>> {
    let Some(value) = request.get("progress") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let map = value
        .as_object()
        .ok_or_else(|| anyhow!("bridge field progress must be an object or null"))?
        .iter()
        .map(|(key, value)| {
            let progress =
                if value.is_null() {
                    None
                } else {
                    Some(value.as_i64().ok_or_else(|| {
                        anyhow!("progress for leaf {key} must be an integer or null")
                    })?)
                };
            Ok((key.clone(), progress))
        })
        .collect::<Result<HashMap<_, _>>>()?;
    Ok(Some(map))
}

fn task_key_value(unit_id: &str, section: &str, name: &str) -> Value {
    let key = grading::task_key(unit_id, section, name);
    json!([key.unit_id, key.path, key.name])
}

fn index_entries<V>(map: &BTreeMap<grading::RecordKey, V>, value: impl Fn(&V) -> Value) -> Value {
    Value::Array(
        map.iter()
            .map(|(key, item)| json!([[key.unit_id, key.path, key.name], value(item)]))
            .collect(),
    )
}

fn task_values(request: &Value) -> Result<Vec<TaskInfo>> {
    serde_json::from_value(field(request, "tasks")?.clone())
        .map_err(|error| anyhow!("invalid task rows: {error}"))
}

fn parse_controller_id(request: &Value) -> Result<String> {
    Ok(string(request, "controller")?.to_string())
}

fn dispatch(request: &Value, state: &mut BridgeState) -> Result<Value> {
    let op = string(request, "op")?;
    match op {
        "accuracy.parse_target" => {
            let (low, high, label) = accuracy::parse_target_accuracy(field(request, "raw")?)?;
            Ok(json!({"low": low, "high": high, "label": label}))
        }
        "accuracy.normalize_tf" => Ok(json!(accuracy::normalize_tf(string(request, "answer")?))),
        "accuracy.format_numbered" => {
            let values = serde_json::from_value::<Vec<String>>(field(request, "values")?.clone())?;
            Ok(json!(accuracy::format_numbered(&values)))
        }
        "accuracy.effective_threshold" => {
            let range = field(request, "target_range")?
                .as_array()
                .filter(|items| items.len() == 2)
                .ok_or_else(|| anyhow!("target_range must contain two numbers"))?;
            let low = range[0]
                .as_f64()
                .ok_or_else(|| anyhow!("invalid target range"))?;
            let high = range[1]
                .as_f64()
                .ok_or_else(|| anyhow!("invalid target range"))?;
            let value = accuracy::effective_score_threshold(
                field(request, "score_threshold")?
                    .as_f64()
                    .ok_or_else(|| anyhow!("invalid score threshold"))?,
                (low, high),
                field(request, "subjective")?
                    .as_bool()
                    .ok_or_else(|| anyhow!("subjective must be bool"))?,
                field(request, "record_score_threshold")?
                    .as_f64()
                    .ok_or_else(|| anyhow!("invalid record score threshold"))?,
            );
            Ok(json!(value))
        }
        "accuracy.controller.create" => {
            let controller = if let Some(raw) = request.get("raw") {
                AccuracyController::from_config_value(raw)?
            } else {
                AccuracyController::new(
                    field(request, "low")?
                        .as_f64()
                        .ok_or_else(|| anyhow!("invalid low target"))?,
                    field(request, "high")?
                        .as_f64()
                        .ok_or_else(|| anyhow!("invalid high target"))?,
                )
            };
            let id = state.next_controller.to_string();
            state.next_controller += 1;
            let info = controller_info(&controller);
            state.controllers.insert(id.clone(), controller);
            Ok(json!({"id": id, "info": info}))
        }
        "accuracy.controller.info" => {
            let id = parse_controller_id(request)?;
            let controller = state
                .controllers
                .get(&id)
                .ok_or_else(|| anyhow!("unknown accuracy controller"))?;
            Ok(controller_info(controller))
        }
        "accuracy.controller.reset" => {
            let id = parse_controller_id(request)?;
            let controller = state
                .controllers
                .get_mut(&id)
                .ok_or_else(|| anyhow!("unknown accuracy controller"))?;
            controller.reset();
            Ok(controller_info(controller))
        }
        "accuracy.controller.drop" => {
            let id = parse_controller_id(request)?;
            state.controllers.remove(&id);
            Ok(Value::Null)
        }
        "accuracy.controller.plan_wrong_indices" => {
            let id = parse_controller_id(request)?;
            let total = field(request, "total_items")?
                .as_u64()
                .ok_or_else(|| anyhow!("invalid total_items"))? as usize;
            let enforce = request
                .get("enforce_submit_floor")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let controller = state
                .controllers
                .get_mut(&id)
                .ok_or_else(|| anyhow!("unknown accuracy controller"))?;
            let (indices, rate) = controller.plan_wrong_indices(total, enforce);
            Ok(json!({"indices": indices, "rate": rate, "info": controller_info(controller)}))
        }
        "accuracy.controller.apply_to_blank_list" => {
            let id = parse_controller_id(request)?;
            let answers =
                serde_json::from_value::<Vec<String>>(field(request, "answers")?.clone())?;
            let hints = request
                .get("hints")
                .filter(|v| !v.is_null())
                .map(|value| serde_json::from_value::<Vec<String>>(value.clone()))
                .transpose()?;
            let options = request
                .get("banked_options")
                .filter(|v| !v.is_null())
                .map(|value| serde_json::from_value::<Vec<String>>(value.clone()))
                .transpose()?;
            let enforce = request
                .get("enforce_submit_floor")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let controller = state
                .controllers
                .get_mut(&id)
                .ok_or_else(|| anyhow!("unknown accuracy controller"))?;
            let (values, changed) = controller.apply_to_blank_list(
                &answers,
                hints.as_deref(),
                options.as_deref(),
                enforce,
            );
            Ok(json!({"answers": values, "changed": changed, "info": controller_info(controller)}))
        }
        "accuracy.controller.apply_to_items" => {
            let id = parse_controller_id(request)?;
            let raw_items = field(request, "items")?
                .as_array()
                .ok_or_else(|| anyhow!("items must be an array"))?;
            let mut questions = Vec::with_capacity(raw_items.len());
            let mut answers = Vec::with_capacity(raw_items.len());
            for item in raw_items {
                questions.push(serde_json::from_value::<Question>(
                    field(item, "question")?.clone(),
                )?);
                answers.push(string(item, "answer")?.to_string());
            }
            let refs = questions
                .iter()
                .zip(answers.iter())
                .map(|(q, answer)| (q, answer.as_str()))
                .collect::<Vec<_>>();
            let enforce = request
                .get("enforce_submit_floor")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let controller = state
                .controllers
                .get_mut(&id)
                .ok_or_else(|| anyhow!("unknown accuracy controller"))?;
            let (values, changed) = controller.apply_to_items(refs, enforce);
            Ok(json!({"answers": values, "changed": changed, "info": controller_info(controller)}))
        }
        "record.normalize_mode" => {
            let raw = request.get("raw").cloned().unwrap_or(Value::Null);
            let mode = SkipRecordMode::parse(&raw)
                .map_err(|_| anyhow!("skip_record_mode 必须是 off、follow_aloud 或 all"))?;
            Ok(json!(mode.as_str()))
        }
        "record.should_skip_group" => {
            let raw = request.get("mode").cloned().unwrap_or(Value::Null);
            let mode = SkipRecordMode::parse(&raw)
                .map_err(|_| anyhow!("skip_record_mode 必须是 off、follow_aloud 或 all"))?;
            let group_type = request
                .get("group_type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Ok(serde_json::to_value(
                unipus_core::record_skip::should_skip_publish_group_fast(group_type, mode),
            )?)
        }
        "record.is_record_question"
        | "record.is_follow_aloud_question"
        | "record.should_skip_question" => {
            let question: Question = serde_json::from_value(field(request, "question")?.clone())?;
            if op == "record.is_record_question" {
                return Ok(json!(unipus_core::record_skip::is_record_question(
                    &question
                )));
            }
            if op == "record.is_follow_aloud_question" {
                return Ok(json!(unipus_core::record_skip::is_follow_aloud_question(
                    &question
                )));
            }
            let raw = request.get("mode").cloned().unwrap_or(Value::Null);
            let mode = SkipRecordMode::parse(&raw)
                .map_err(|_| anyhow!("skip_record_mode 必须是 off、follow_aloud 或 all"))?;
            Ok(json!(
                unipus_core::record_skip::should_skip_record_question(&question, mode)
            ))
        }
        "text.best_sentence_positions" => {
            let sentences =
                serde_json::from_value::<Vec<String>>(field(request, "sentences")?.clone())?;
            let options =
                serde_json::from_value::<Vec<String>>(field(request, "options")?.clone())?;
            let sentence_refs = sentences.iter().map(String::as_str).collect::<Vec<_>>();
            let option_refs = options.iter().map(String::as_str).collect::<Vec<_>>();
            let minimum = request
                .get("minimum_score")
                .and_then(Value::as_f64)
                .unwrap_or(0.34);
            Ok(serde_json::to_value(text::best_sentence_positions(
                &sentence_refs,
                &option_refs,
                minimum,
            ))?)
        }
        "text.keyword_positions" => {
            let corpus = string(request, "corpus")?;
            let options =
                serde_json::from_value::<Vec<String>>(field(request, "options")?.clone())?;
            let refs = options.iter().map(String::as_str).collect::<Vec<_>>();
            let minimum = request
                .get("minimum_score")
                .and_then(Value::as_f64)
                .unwrap_or(0.34);
            Ok(serde_json::to_value(text::keyword_positions(
                corpus, &refs, minimum,
            ))?)
        }
        "browser.normalize" => {
            let raw = request.get("raw").cloned().unwrap_or(Value::Null);
            Ok(json!(Browser::parse(&raw).as_str()))
        }
        "grading.task_key" => Ok(task_key_value(
            request
                .get("unit_id")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            request
                .get("section")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            request
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        )),
        "grading.row_status_text" => {
            Ok(json!(grading::row_status_text(string(request, "status")?)))
        }
        "grading.read_grading_js" => Ok(json!(grading::READ_GRADING_JS)),
        "grading.is_leaf_node" => Ok(json!(grading::is_leaf_node(field(request, "node")?))),
        "grading.aggregate_leaf_children" => {
            let children = field(request, "children")?
                .as_array()
                .ok_or_else(|| anyhow!("children must be an array"))?;
            Ok(serde_json::to_value(grading::aggregate_leaf_children(
                children.iter(),
            ))?)
        }
        "grading.leaf_type_text" => {
            Ok(json!(grading::leaf_type_text(string(request, "tab_type")?)))
        }
        "grading.leaf_is_automatable" => {
            let leaf: LeafNode = serde_json::from_value(field(request, "leaf")?.clone())?;
            Ok(json!(grading::leaf_is_automatable(&leaf)))
        }
        "grading.leaf_exclusion_reason" => {
            let leaf: LeafNode = serde_json::from_value(field(request, "leaf")?.clone())?;
            Ok(json!(grading::leaf_exclusion_reason(&leaf)))
        }
        "grading.score_text" => Ok(json!(grading::score_text(
            request.get("score").and_then(Value::as_f64)
        ))),
        "grading.selectable_task" => {
            let task: TaskInfo = serde_json::from_value(field(request, "task")?.clone())?;
            let exclude_ungraded = request
                .get("exclude_ungraded")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(json!(grading::selectable_task(&task, exclude_ungraded)))
        }
        "grading.grading_text" => {
            let scored = request.get("scored").and_then(Value::as_bool);
            Ok(json!(grading::grading_text(scored)))
        }
        "grading.build_unit_names" => {
            let names = grading::build_unit_names(&json_units(request)?);
            Ok(serde_json::to_value(names)?)
        }
        "grading.build_record_index" => {
            let index = grading::build_record_index(&json_units(request)?);
            Ok(index_entries(&index.0, |record| {
                serde_json::to_value(record).unwrap_or(Value::Null)
            }))
        }
        "grading.build_grading_index" => {
            let index = grading::build_grading_index(&json_units(request)?);
            Ok(index_entries(&index, |scored| json!(scored)))
        }
        "grading.build_leaf_index" => {
            let index = grading::build_leaf_index(&json_units(request)?);
            Ok(index_entries(&index.0, |leaves| {
                serde_json::to_value(leaves).unwrap_or(Value::Null)
            }))
        }
        "grading.leaf_detail_rows" => {
            let leaves = json_leaves(request)?;
            Ok(serde_json::to_value(grading::leaf_detail_rows(
                &leaves,
                fresh_progress(request)?.as_ref(),
            ))?)
        }
        "grading.summarize_leaf_completion" => {
            let leaves = json_leaves(request)?;
            Ok(serde_json::to_value(grading::summarize_leaf_completion(
                &leaves,
                fresh_progress(request)?.as_ref(),
            ))?)
        }
        "grading.summarize_automatable_completion" => {
            let leaves = json_leaves(request)?;
            Ok(serde_json::to_value(
                grading::summarize_automatable_completion(
                    &leaves,
                    fresh_progress(request)?.as_ref(),
                ),
            )?)
        }
        "grading.leaf_excluded_text" => {
            let excluded: Vec<ExcludedLeaf> =
                serde_json::from_value(field(request, "excluded")?.clone())?;
            let limit = request
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n as usize);
            Ok(json!(grading::leaf_excluded_text(&excluded, limit)))
        }
        "grading.leaf_pending_text" => {
            let pending: Vec<LeafRef> = serde_json::from_value(field(request, "pending")?.clone())?;
            let limit = request
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n as usize);
            Ok(json!(grading::leaf_pending_text(&pending, limit)))
        }
        "grading.find_unlinked_study_records" => {
            let units = json_units(request)?;
            let tasks = task_values(request)?;
            let names = request
                .get("unit_names")
                .filter(|v| !v.is_null())
                .map(|value| serde_json::from_value::<BTreeMap<String, String>>(value.clone()))
                .transpose()?;
            Ok(serde_json::to_value(grading::find_unlinked_study_records(
                &units,
                &tasks,
                names.as_ref(),
            ))?)
        }
        "grading.format_unlinked_study_record_warnings" => {
            let groups = field(request, "groups")?;
            let groups: Vec<grading::UnlinkedStudyGroup> = serde_json::from_value(groups.clone())?;
            let sample_limit = request
                .get("sample_limit")
                .and_then(Value::as_u64)
                .unwrap_or(2) as usize;
            Ok(serde_json::to_value(
                grading::format_unlinked_study_record_warnings(&groups, sample_limit),
            )?)
        }
        "grading.attach_task_leaves"
        | "grading.assign_task_records"
        | "grading.assign_task_scoring" => {
            let mut tasks = task_values(request)?;
            let entries = field(request, "index")?
                .as_array()
                .ok_or_else(|| anyhow!("index must be an array"))?;
            if op == "grading.attach_task_leaves" {
                let map = read_leaf_index(entries)?;
                grading::attach_task_leaves(&mut tasks, &grading::LeafIndex(map));
            } else if op == "grading.assign_task_records" {
                let map = read_record_index(entries)?;
                grading::assign_task_records(&mut tasks, &grading::RecordIndex(map));
            } else {
                let map = entries
                    .iter()
                    .map(|entry| {
                        let (unit, section, name) = read_key_entry(entry)?;
                        let value = entry
                            .get(1)
                            .and_then(Value::as_bool)
                            .ok_or_else(|| anyhow!("invalid scored index entry"))?;
                        Ok((grading::task_key(unit, &section.join("/"), name), value))
                    })
                    .collect::<Result<BTreeMap<_, _>>>()?;
                grading::assign_task_scoring(&mut tasks, &map);
            }
            Ok(serde_json::to_value(tasks)?)
        }
        _ => Err(anyhow!("unsupported Rust bridge operation: {op}")),
    }
}

fn controller_info(controller: &AccuracyController) -> Value {
    json!({"low": controller.low(), "high": controller.high(), "enabled": controller.enabled(), "label": controller.label(), "debt": controller.debt()})
}

fn read_key_entry(entry: &Value) -> Result<(&str, Vec<String>, &str)> {
    let pair = entry
        .as_array()
        .ok_or_else(|| anyhow!("invalid index entry"))?;
    let key = pair
        .first()
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("invalid task key"))?;
    let unit = key
        .first()
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("invalid unit id"))?;
    let section = key
        .get(1)
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("invalid section key"))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .ok_or_else(|| anyhow!("invalid section key"))
        })
        .collect::<Result<Vec<_>>>()?;
    let name = key
        .get(2)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("invalid task name"))?;
    Ok((unit, section, name))
}

fn read_record_index(
    entries: &[Value],
) -> Result<BTreeMap<grading::RecordKey, Option<grading::TaskRecord>>> {
    let mut map = BTreeMap::new();
    for entry in entries {
        let (unit, path, name) = read_key_entry(entry)?;
        let key = grading::task_key(unit, &path.join("/"), name);
        let raw = entry
            .get(1)
            .ok_or_else(|| anyhow!("missing record index value"))?;
        let record = if raw.is_null() {
            None
        } else {
            Some(serde_json::from_value(raw.clone())?)
        };
        map.insert(key, record);
    }
    Ok(map)
}

fn read_leaf_index(
    entries: &[Value],
) -> Result<BTreeMap<grading::RecordKey, Option<Vec<LeafNode>>>> {
    let mut map = BTreeMap::new();
    for entry in entries {
        let (unit, path, name) = read_key_entry(entry)?;
        let key = grading::task_key(unit, &path.join("/"), name);
        let raw = entry
            .get(1)
            .ok_or_else(|| anyhow!("missing leaf index value"))?;
        let leaves = if raw.is_null() {
            None
        } else {
            Some(serde_json::from_value(raw.clone())?)
        };
        map.insert(key, leaves);
    }
    Ok(map)
}
