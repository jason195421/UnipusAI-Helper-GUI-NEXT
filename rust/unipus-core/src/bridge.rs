//! JSON command bridge shared by the CLI and the C ABI.

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::accuracy::{self, AccuracyController};
use crate::answer_api::{self, AnswerCache};
use crate::browser;
use crate::config;
use crate::json_util::{as_text, object, JsonMap};
use crate::py_random::PyRandom;
use crate::record_skip;
use crate::runtime;
use crate::task_grading::{self, TaskKey};
use crate::text_match;
use crate::update_check;

fn arg<'a>(args: &'a JsonMap, name: &str) -> Option<&'a Value> {
    args.get(name)
}

fn arg_text(args: &JsonMap, name: &str) -> String {
    arg(args, name).map(as_text).unwrap_or_default()
}

fn arg_array(args: &JsonMap, name: &str) -> Vec<Value> {
    arg(args, name).and_then(|v| v.as_array()).cloned().unwrap_or_default()
}

fn arg_strings(args: &JsonMap, name: &str) -> Vec<String> {
    arg_array(args, name).iter().map(as_text).collect()
}

fn with_ok(value: Value) -> Value {
    let mut map = Map::new();
    map.insert("ok".into(), json!(true));
    map.insert("value".into(), value);
    Value::Object(map)
}

fn with_error(message: impl Into<String>) -> Value {
    let mut map = Map::new();
    map.insert("ok".into(), json!(false));
    map.insert("error".into(), json!(message.into()));
    Value::Object(map)
}

fn json_map_to_leaf_rows(values: Vec<Value>) -> Vec<JsonMap> {
    values.iter().filter_map(|v| object(v).cloned()).collect()
}

fn key_to_value(key: &TaskKey) -> Value {
    json!([
        key.0.clone(),
        key.1.iter().cloned().map(Value::String).collect::<Vec<_>>(),
        key.2.clone()
    ])
}

fn record_index_from_args(args: &JsonMap) -> std::collections::HashMap<TaskKey, Option<Value>> {
    let units = arg_array(args, "units");
    task_grading::build_record_index(&units)
}

fn grading_index_from_args(args: &JsonMap) -> std::collections::HashMap<TaskKey, Value> {
    let units = arg_array(args, "units");
    task_grading::build_grading_index(&units)
}

fn leaf_index_from_args(args: &JsonMap) -> std::collections::HashMap<TaskKey, Option<Vec<JsonMap>>> {
    let units = arg_array(args, "units");
    task_grading::build_leaf_index(&units)
}

fn fresh_progress(args: &JsonMap) -> Option<JsonMap> {
    let value = arg(args, "fresh_progress")?;
    object(value).map(|m| m.clone())
}

fn cache_from_args(args: &JsonMap) -> AnswerCache {
    let path = arg(args, "path")
        .filter(|v| !matches!(v, Value::Null))
        .map(|v| PathBuf::from(as_text(v)));
    let enabled = arg(args, "enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let max_entries = arg(args, "max_entries")
        .and_then(|v| v.as_u64())
        .unwrap_or(answer_api::MAX_CACHE_ENTRIES as u64) as usize;
    AnswerCache::new(path, enabled, max_entries)
}

fn accuracy_controller(args: &JsonMap) -> Result<AccuracyController, String> {
    let seed = arg(args, "seed").and_then(|v| v.as_u64()).unwrap_or(0);
    let rng = PyRandom::from_u64(seed);
    AccuracyController::from_config_value(arg(args, "target_accuracy"), rng)
}

/// Dispatch a JSON command. Errors are returned as `{"ok": false, "error": "..."}`.
pub fn dispatch(command: &str, args: &JsonMap) -> Value {
    match command {
        "accuracy.parse_target_accuracy" => match accuracy::parse_target_accuracy(arg(args, "raw")) {
            Ok((low, high, canonical)) => with_ok(json!([low, high, canonical])),
            Err(message) => with_error(message),
        },
        "accuracy.effective_score_threshold" => {
            let range = arg(args, "target_range")
                .and_then(|v| v.as_array())
                .map(|a| {
                    (
                        a.first().and_then(|v| v.as_f64()).unwrap_or(100.0),
                        a.get(1).and_then(|v| v.as_f64()).unwrap_or(100.0),
                    )
                })
                .unwrap_or((100.0, 100.0));
            let value = accuracy::effective_score_threshold(
                arg(args, "score_threshold").and_then(|v| v.as_f64()).unwrap_or(80.0),
                range,
                arg(args, "is_record_or_subjective").and_then(|v| v.as_bool()).unwrap_or(false),
                arg(args, "record_score_threshold").and_then(|v| v.as_f64()).unwrap_or(70.0),
                arg(args, "tolerance").and_then(|v| v.as_f64()).unwrap_or(10.0),
            );
            with_ok(json!(value))
        }
        "accuracy.normalize_tf" => with_ok(json!(accuracy::normalize_tf(&arg_text(args, "answer")))),
        "accuracy.format_numbered" => {
            with_ok(json!(accuracy::format_numbered(&arg_strings(args, "values"))))
        }
        "accuracy.apply_to_blank_list" => {
            let mut controller = match accuracy_controller(args) {
                Ok(controller) => controller,
                Err(message) => return with_error(message),
            };
            let answers = arg_strings(args, "answers");
            let hints = arg(args, "hints").and_then(|v| v.as_array()).map(|_| arg_strings(args, "hints"));
            let pool = arg(args, "banked_options").and_then(|v| v.as_array()).map(|_| arg_strings(args, "banked_options"));
            let (values, changed, log) = controller.apply_to_blank_list(
                &answers,
                hints.as_deref(),
                pool.as_deref(),
                arg(args, "enforce_submit_floor").and_then(|v| v.as_bool()).unwrap_or(false),
            );
            with_ok(json!({
                "answers": values,
                "changed": changed,
                "log": log,
                "state": {"low": controller.low, "high": controller.high, "debt": controller.debt}
            }))
        }
        "accuracy.apply_to_items" => {
            let mut controller = match accuracy_controller(args) {
                Ok(controller) => controller,
                Err(message) => return with_error(message),
            };
            let items: Vec<(Value, String)> = arg_array(args, "items")
                .iter()
                .filter_map(|item| {
                    let pair = item.as_array()?;
                    Some((pair.first()?.clone(), pair.get(1).map(as_text).unwrap_or_default()))
                })
                .collect();
            let (answers, changed, log) = controller.apply_to_items(
                &items,
                arg(args, "enforce_submit_floor").and_then(|v| v.as_bool()).unwrap_or(false),
            );
            with_ok(json!({
                "answers": answers,
                "changed": changed,
                "log": log,
                "state": {"low": controller.low, "high": controller.high, "debt": controller.debt}
            }))
        }

        "answer_api.mask_open_id" => {
            let value = arg(args, "value").cloned().unwrap_or(Value::Null);
            with_ok(json!(answer_api::mask_open_id(&value)))
        }
        "answer_api.build_token" => {
            let open_id = arg(args, "open_id").cloned().unwrap_or(Value::Null);
            match answer_api::build_token(
                &open_id,
                &arg_text(args, "secret"),
                &arg_text(args, "issuer"),
                arg(args, "expires_ms").and_then(|v| v.as_i64()),
                arg(args, "now").and_then(|v| v.as_f64()).unwrap_or(0.0),
            ) {
                Ok(token) => with_ok(json!(token)),
                Err(exc) => with_error(exc.0),
            }
        }
        "answer_api.parse_player_url" => match answer_api::parse_player_url(&arg_text(args, "url")) {
            Ok((instance, node)) => with_ok(json!([instance, node])),
            Err(message) => with_error(message),
        },
        "answer_api.open_id_from_token" => {
            match answer_api::open_id_from_token(&arg_text(args, "token")) {
                Some(open_id) => with_ok(json!(open_id)),
                None => with_ok(Value::Null),
            }
        }
        "answer_api.validate_answer_api_host" => {
            let host = arg(args, "host").cloned().unwrap_or(Value::Null);
            match answer_api::validate_answer_api_host(
                &host,
                arg(args, "restrict_to_unipus").and_then(|v| v.as_bool()).unwrap_or(false),
            ) {
                Ok(host) => with_ok(json!(host)),
                Err(message) => with_error(message),
            }
        }
        "answer_api.decrypt_answers" => {
            match answer_api::decrypt_answers(&arg_text(args, "data"), &arg_text(args, "k")) {
                Ok(items) => with_ok(Value::Array(items)),
                Err(exc) => with_error(exc.0),
            }
        }
        "answer_api.child_answers" => {
            let item = arg(args, "item").cloned().unwrap_or(Value::Null);
            match answer_api::child_answers(&item) {
                Some(values) => with_ok(Value::Array(
                    values
                        .into_iter()
                        .map(|answers| Value::Array(answers.into_iter().map(Value::String).collect()))
                        .collect(),
                )),
                None => with_ok(Value::Null),
            }
        }
        "answer_api.flatten_items" => {
            let items = arg_array(args, "items");
            with_ok(Value::Array(
                answer_api::flatten_items(&items)
                    .into_iter()
                    .map(|v| v.map(Value::String).unwrap_or(Value::Null))
                    .collect(),
            ))
        }
        "answer_api.is_objective_answers" => {
            let values: Vec<Vec<String>> = arg_array(args, "values")
                .iter()
                .map(|v| {
                    v.as_array()
                        .map(|a| a.iter().map(as_text).collect())
                        .unwrap_or_default()
                })
                .collect();
            with_ok(json!(answer_api::is_objective_answers(&values)))
        }
        "answer_api.today_stamp" => with_ok(json!(answer_api::today_stamp(
            arg(args, "moment").and_then(|v| v.as_f64())
        ))),
        "answer_api.task_key" => with_ok(json!(answer_api::task_key(
            &arg_text(args, "instance"),
            &arg_text(args, "node")
        ))),
        "answer_api.cache_get" => {
            let cache = cache_from_args(args);
            let k = arg(args, "k").map(as_text);
            match cache.get(
                &arg_text(args, "instance"),
                &arg_text(args, "node"),
                k.as_deref(),
                arg(args, "moment").and_then(|v| v.as_f64()),
            ) {
                Some(entry) => with_ok(Value::Object(entry)),
                None => with_ok(Value::Null),
            }
        }
        "answer_api.cache_put" => {
            let cache = cache_from_args(args);
            cache.put(
                &arg_text(args, "instance"),
                &arg_text(args, "node"),
                &arg_text(args, "k"),
                &arg_array(args, "items"),
                arg(args, "publish_version").unwrap_or(&Value::Null),
                arg(args, "moment").and_then(|v| v.as_f64()),
            );
            with_ok(json!(true))
        }
        "answer_api.cache_clear" => {
            let cache = cache_from_args(args);
            with_ok(json!(cache.clear()))
        }
        "answer_api.redact_error_text" => {
            let secrets = arg_strings(args, "secrets");
            let refs: Vec<&str> = secrets.iter().map(|s| s.as_str()).collect();
            with_ok(json!(answer_api::redact_error_text(&arg_text(args, "text"), &refs)))
        }

        "task_grading.build_unit_names" => {
            let units = arg_array(args, "units");
            let names = task_grading::build_unit_names(&units);
            with_ok(Value::Object(
                names.into_iter().map(|(k, v)| (k, json!(v))).collect(),
            ))
        }
        "task_grading.build_record_index" => {
            let index = record_index_from_args(args);
            let mut map = Map::new();
            for (key, value) in index {
                map.insert(
                    format!("{:?}", key),
                    json!({"key": key_to_value(&key), "record": value}),
                );
            }
            with_ok(Value::Object(map))
        }
        "task_grading.build_grading_index" => {
            let index = grading_index_from_args(args);
            let mut map = Map::new();
            for (key, value) in index {
                map.insert(format!("{:?}", key), json!({"key": key_to_value(&key), "scored": value}));
            }
            with_ok(Value::Object(map))
        }
        "task_grading.build_leaf_index" => {
            let index = leaf_index_from_args(args);
            let mut map = Map::new();
            for (key, value) in index {
                map.insert(
                    format!("{:?}", key),
                    json!({"key": key_to_value(&key), "leaves": value}),
                );
            }
            with_ok(Value::Object(map))
        }
        "task_grading.task_key" => {
            let key = task_grading::task_key(
                arg(args, "unit_id").map(as_text).as_deref(),
                &arg_text(args, "section"),
                &arg_text(args, "name"),
            );
            with_ok(key_to_value(&key))
        }
        "task_grading.score_text" => with_ok(json!(task_grading::score_text(arg(args, "score")))),
        "task_grading.leaf_type_text" => with_ok(json!(task_grading::leaf_type_text(
            arg(args, "tab_type").map(as_text).as_deref()
        ))),
        "task_grading.leaf_is_automatable" => {
            let leaf = arg(args, "leaf").and_then(object).cloned().unwrap_or_default();
            with_ok(json!(task_grading::leaf_is_automatable(&leaf)))
        }
        "task_grading.leaf_exclusion_reason" => {
            let leaf = arg(args, "leaf").and_then(object).cloned().unwrap_or_default();
            with_ok(json!(task_grading::leaf_exclusion_reason(&leaf)))
        }
        "task_grading.summarize_leaf_completion" => {
            let leaves = json_map_to_leaf_rows(arg_array(args, "leaves"));
            with_ok(Value::Object(task_grading::summarize_leaf_completion(
                &leaves,
                fresh_progress(args).as_ref(),
            )))
        }
        "task_grading.summarize_automatable_completion" => {
            let leaves = json_map_to_leaf_rows(arg_array(args, "leaves"));
            with_ok(Value::Object(task_grading::summarize_automatable_completion(
                &leaves,
                fresh_progress(args).as_ref(),
            )))
        }
        "task_grading.leaf_detail_rows" => {
            let leaves = json_map_to_leaf_rows(arg_array(args, "leaves"));
            with_ok(Value::Array(
                task_grading::leaf_detail_rows(&leaves, fresh_progress(args).as_ref())
                    .into_iter()
                    .map(Value::Object)
                    .collect(),
            ))
        }
        "task_grading.row_status_text" => with_ok(json!(task_grading::row_status_text(&arg_text(args, "status")))),
        "task_grading.leaf_excluded_text" => with_ok(json!(task_grading::leaf_excluded_text(
            &arg_array(args, "excluded"),
            arg(args, "limit").and_then(|v| v.as_u64().map(|n| n as usize)).unwrap_or(3)
        ))),
        "task_grading.leaf_pending_text" => with_ok(json!(task_grading::leaf_pending_text(
            &arg_array(args, "pending"),
            arg(args, "limit").and_then(|v| v.as_u64().map(|n| n as usize)).unwrap_or(5)
        ))),
        "task_grading.attach_task_leaves" => {
            let index = leaf_index_from_args(args);
            let mut tasks = arg_array(args, "tasks");
            task_grading::attach_task_leaves(&mut tasks, &index);
            with_ok(Value::Array(tasks))
        }
        "task_grading.assign_task_scoring" => {
            let index = grading_index_from_args(args);
            let mut tasks = arg_array(args, "tasks");
            task_grading::assign_task_scoring(&mut tasks, &index);
            with_ok(Value::Array(tasks))
        }
        "task_grading.assign_task_records" => {
            let index = record_index_from_args(args);
            let mut tasks = arg_array(args, "tasks");
            task_grading::assign_task_records(&mut tasks, &index);
            with_ok(Value::Array(tasks))
        }
        "task_grading.grading_text" => {
            let scored = arg(args, "scored").and_then(|v| v.as_bool());
            with_ok(json!(task_grading::grading_text(scored)))
        }
        "task_grading.selectable_task" => {
            let task = arg(args, "task").and_then(object).cloned().unwrap_or_default();
            with_ok(json!(task_grading::selectable_task(
                &task,
                arg(args, "exclude_ungraded").and_then(|v| v.as_bool()).unwrap_or(false)
            )))
        }
        "task_grading.find_unlinked_study_records" => {
            let units = arg_array(args, "units");
            let tasks = arg_array(args, "tasks");
            let names = arg(args, "unit_names").and_then(object).map(|m| {
                m.iter().map(|(k, v)| (k.clone(), as_text(v))).collect()
            });
            let groups = task_grading::find_unlinked_study_records(&units, &tasks, names.as_ref());
            with_ok(Value::Array(groups.into_iter().map(Value::Object).collect()))
        }
        "task_grading.format_unlinked_study_record_warnings" => {
            let groups = json_map_to_leaf_rows(arg_array(args, "groups"));
            with_ok(Value::Array(
                task_grading::format_unlinked_study_record_warnings(
                    &groups,
                    arg(args, "sample_limit").and_then(|v| v.as_u64().map(|n| n as usize)).unwrap_or(2),
                )
                .into_iter()
                .map(Value::String)
                .collect(),
            ))
        }

        "record_skip.normalize_skip_record_mode" => {
            match record_skip::normalize_skip_record_mode(arg(args, "raw")) {
                Ok(mode) => with_ok(json!(mode)),
                Err(message) => with_error(message),
            }
        }
        "record_skip.is_record_question" => {
            let question = arg(args, "question").cloned().unwrap_or(Value::Null);
            with_ok(json!(record_skip::is_record_question(&question)))
        }
        "record_skip.is_follow_aloud_question" => {
            let question = arg(args, "question").cloned().unwrap_or(Value::Null);
            with_ok(json!(record_skip::is_follow_aloud_question(&question)))
        }
        "record_skip.should_skip_record_question" => {
            let question = arg(args, "question").cloned().unwrap_or(Value::Null);
            match record_skip::should_skip_record_question(&question, arg(args, "mode")) {
                Ok(value) => with_ok(json!(value)),
                Err(message) => with_error(message),
            }
        }
        "record_skip.should_skip_publish_group_fast" => {
            match record_skip::should_skip_publish_group_fast(
                &arg_text(args, "group_type"),
                arg(args, "mode"),
            ) {
                Ok(value) => with_ok(json!(value)),
                Err(message) => with_error(message),
            }
        }

        "update_check.version_key" => with_ok(Value::Array(
            update_check::version_key(arg(args, "value"))
                .into_iter()
                .map(|v| json!(v))
                .collect(),
        )),
        "update_check.compare_versions" => with_ok(json!(update_check::compare_versions(
            arg(args, "left"),
            arg(args, "right")
        ))),
        "update_check.is_newer_version" => with_ok(json!(update_check::is_newer_version(
            arg(args, "candidate"),
            arg(args, "current")
        ))),
        "update_check.normalize_version" => with_ok(json!(update_check::normalize_version(arg(args, "value")))),
        "update_check.extract_app_version" => {
            with_ok(json!(update_check::extract_app_version(arg(args, "source"))))
        }

        "text_match.best_sentence_positions" => {
            let sentences = arg_strings(args, "sentences");
            let options = arg_strings(args, "option_texts");
            match text_match::best_sentence_positions(
                &sentences,
                &options,
                arg(args, "minimum_score").and_then(|v| v.as_f64()).unwrap_or(0.34),
            ) {
                Some(positions) => with_ok(Value::Array(positions.into_iter().map(|p| json!(p)).collect())),
                None => with_ok(Value::Null),
            }
        }
        "text_match.keyword_positions" => {
            let options = arg_strings(args, "option_texts");
            match text_match::keyword_positions(
                &arg_text(args, "corpus"),
                &options,
                arg(args, "minimum_score").and_then(|v| v.as_f64()).unwrap_or(0.34),
            ) {
                Some(positions) => with_ok(Value::Array(positions.into_iter().map(|p| json!(p)).collect())),
                None => with_ok(Value::Null),
            }
        }

        "browser.normalize_browser" => {
            let noop = |_: &str| {};
            with_ok(json!(browser::normalize_browser(arg(args, "value"), &noop)))
        }
        "browser.get_spec" => {
            let noop = |_: &str| {};
            let spec = browser::get_spec(arg(args, "value"), &noop);
            with_ok(Value::Object(browser::spec_to_json(&spec)))
        }

        "config.default_config" => with_ok(Value::Object(config::default_config())),
        "config.normalize_config" => {
            let data = arg(args, "data").and_then(object).cloned().unwrap_or_default();
            match config::normalize_config(Some(&data)) {
                Ok(config) => with_ok(Value::Object(config)),
                Err(message) => with_error(message),
            }
        }
        "config.load_config" => {
            let path = PathBuf::from(arg_text(args, "path"));
            with_ok(Value::Object(config::load_config(&path)))
        }
        "config.save_config" => {
            let path = PathBuf::from(arg_text(args, "path"));
            let data = arg(args, "data").and_then(object).cloned().unwrap_or_default();
            match config::save_config(&path, Some(&data)) {
                Ok(()) => with_ok(json!(true)),
                Err(message) => with_error(message),
            }
        }
        "config.is_config_ready" => {
            let data = arg(args, "data").and_then(object).cloned().unwrap_or_default();
            with_ok(json!(config::is_config_ready(&data)))
        }

        "runtime.platform_id" => with_ok(json!(runtime::platform_id())),
        "runtime.project_root" => {
            let package_root = PathBuf::from(arg_text(args, "package_root"));
            let executable = arg(args, "executable").map(|v| PathBuf::from(as_text(v)));
            let frozen = arg(args, "frozen").and_then(|v| v.as_bool()).unwrap_or(false);
            match runtime::project_root(&package_root, executable.as_deref(), frozen) {
                Ok(path) => with_ok(json!(path.to_string_lossy().to_string())),
                Err(message) => with_error(message),
            }
        }
        "runtime.bundled_ffmpeg_dir" => {
            let package_root = PathBuf::from(arg_text(args, "package_root"));
            let executable = arg(args, "executable").map(|v| PathBuf::from(as_text(v)));
            let frozen = arg(args, "frozen").and_then(|v| v.as_bool()).unwrap_or(false);
            with_ok(
                runtime::bundled_ffmpeg_dir(&package_root, executable.as_deref(), frozen)
                    .map(|p| json!(p.to_string_lossy().to_string()))
                    .unwrap_or(Value::Null),
            )
        }
        "runtime.bundled_whisper_model" => {
            let package_root = PathBuf::from(arg_text(args, "package_root"));
            let executable = arg(args, "executable").map(|v| PathBuf::from(as_text(v)));
            let frozen = arg(args, "frozen").and_then(|v| v.as_bool()).unwrap_or(false);
            with_ok(
                runtime::bundled_whisper_model(&package_root, executable.as_deref(), frozen)
                    .map(|p| json!(p.to_string_lossy().to_string()))
                    .unwrap_or(Value::Null),
            )
        }

        _ => with_error(format!("未知命令: {}", command)),
    }
}

pub fn dispatch_json(input: &str) -> Value {
    let payload: Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(exc) => return with_error(format!("请求不是合法 JSON: {}", exc)),
    };
    let Some(map) = payload.as_object() else {
        return with_error("请求必须是 JSON 对象");
    };
    let command = arg_text(map, "command");
    let args = map.get("args").and_then(object).cloned().unwrap_or_default();
    let result = dispatch(&command, &args);
    if let Value::Object(ref map) = result {
        if map.contains_key("ok") {
            return result;
        }
    }
    with_ok(result)
}

/// C ABI entry point. Input is a UTF-8 JSON string of length `input_len`.
/// The result is a NUL-terminated JSON string that must be released with
/// `unipus_core_free`.
#[no_mangle]
pub unsafe extern "C" fn unipus_core_call(
    input_ptr: *const c_char,
    input_len: usize,
    out_len: *mut usize,
) -> *mut c_char {
    if input_ptr.is_null() {
        if !out_len.is_null() {
            *out_len = 0;
        }
        return std::ptr::null_mut();
    }
    let bytes = std::slice::from_raw_parts(input_ptr as *const u8, input_len);
    let input = String::from_utf8_lossy(bytes);
    let result = dispatch_json(&input);
    let text = result.to_string();
    if !out_len.is_null() {
        *out_len = text.len();
    }
    CString::new(text).unwrap().into_raw()
}

#[no_mangle]
pub unsafe extern "C" fn unipus_core_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(CString::from_raw(ptr));
    }
}

#[allow(dead_code)]
unsafe fn _unused_void_marker(_: *mut c_void) {}

#[allow(dead_code)]
fn _unused_cstr_marker(_: &CStr) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_wraps_success_and_error() {
        let args = json!({"answer": "True (not false)"});
        let result = dispatch("accuracy.normalize_tf", object(&args).unwrap());
        assert_eq!(result["ok"], json!(true));
        assert_eq!(result["value"], json!("T"));
        let result = dispatch("no.such.command", &Map::new());
        assert_eq!(result["ok"], json!(false));
    }

    #[test]
    fn dispatch_json_parses_envelope() {
        let input = r#"{"command":"update_check.compare_versions","args":{"left":"3.9.20","right":"3.9.9"}}"#;
        let result = dispatch_json(input);
        assert_eq!(result["ok"], json!(true));
        assert_eq!(result["value"], json!(1));
    }
}
