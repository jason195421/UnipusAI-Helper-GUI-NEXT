use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{json, Value};
use unipus_core::answer_api::{
    self, child_answers, default_cache_path, fetch_answers, AnswerCache, GetClient, HttpResponse,
};
use unipus_core::{dispatch_json, json_util::as_text};

const DEFAULT_TIMEOUT: f64 = 30.0;

static REQUEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempBody(PathBuf);

impl TempBody {
    fn read(&self) -> Result<Vec<u8>, String> {
        fs::read(&self.0).map_err(|e| format!("无法读取 curl 响应: {e}"))
    }
}

impl Drop for TempBody {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// HTTP client for the CLI. Delegating transport to `curl` keeps the Rust
/// core free of C toolchain dependencies while preserving the no-redirect,
/// timeout and header behaviour of the Python urllib client.
struct CurlClient;

impl GetClient for CurlClient {
    fn get(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout: f64,
    ) -> Result<HttpResponse, String> {
        let counter = REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = TempBody(std::env::temp_dir().join(format!(
            "unipus-rust-{}-{}-{}.body",
            std::process::id(),
            counter,
            url.len()
        )));
        let mut args: Vec<String> = vec![
            "-sS".into(),
            "--max-time".into(),
            timeout.to_string(),
            "-o".into(),
            temp.0.to_string_lossy().to_string(),
            "-w".into(),
            "%{http_code}".into(),
        ];
        for (key, value) in headers {
            args.push("-H".into());
            args.push(format!("{}: {}", key, value));
        }
        args.push(url.to_string());
        let output = Command::new("curl").args(&args).output().map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        let status = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<u16>()
            .map_err(|_| format!("curl returned invalid status: {}", String::from_utf8_lossy(&output.stdout)))?;
        let body = temp.read()?;
        Ok(HttpResponse { status, body })
    }
}

fn print_help() {
    println!("UnipusAI-Helper Rust CLI");
    println!();
    println!("Usage:");
    println!("  unipus-cli call <command> '<json-args>'   Call a Rust core command");
    println!("  unipus-cli answer-api [--url URL | --instance ID --node ID]");
    println!("                        [--open-id ID] [--no-cache] [--json]");
    println!("  unipus-cli commands                      List available commands");
}

fn command_list() -> Vec<&'static str> {
    vec![
        "accuracy.parse_target_accuracy",
        "accuracy.effective_score_threshold",
        "accuracy.normalize_tf",
        "accuracy.format_numbered",
        "accuracy.apply_to_blank_list",
        "accuracy.apply_to_items",
        "answer_api.mask_open_id",
        "answer_api.build_token",
        "answer_api.parse_player_url",
        "answer_api.open_id_from_token",
        "answer_api.validate_answer_api_host",
        "answer_api.decrypt_answers",
        "answer_api.child_answers",
        "answer_api.flatten_items",
        "answer_api.is_objective_answers",
        "answer_api.today_stamp",
        "answer_api.task_key",
        "answer_api.cache_get",
        "answer_api.cache_put",
        "answer_api.cache_clear",
        "answer_api.redact_error_text",
        "task_grading.build_unit_names",
        "task_grading.build_record_index",
        "task_grading.build_grading_index",
        "task_grading.build_leaf_index",
        "task_grading.task_key",
        "task_grading.score_text",
        "task_grading.leaf_type_text",
        "task_grading.leaf_is_automatable",
        "task_grading.leaf_exclusion_reason",
        "task_grading.summarize_leaf_completion",
        "task_grading.summarize_automatable_completion",
        "task_grading.leaf_detail_rows",
        "task_grading.row_status_text",
        "task_grading.leaf_excluded_text",
        "task_grading.leaf_pending_text",
        "task_grading.attach_task_leaves",
        "task_grading.assign_task_scoring",
        "task_grading.assign_task_records",
        "task_grading.grading_text",
        "task_grading.selectable_task",
        "task_grading.find_unlinked_study_records",
        "task_grading.format_unlinked_study_record_warnings",
        "record_skip.normalize_skip_record_mode",
        "record_skip.is_record_question",
        "record_skip.is_follow_aloud_question",
        "record_skip.should_skip_record_question",
        "record_skip.should_skip_publish_group_fast",
        "update_check.version_key",
        "update_check.compare_versions",
        "update_check.is_newer_version",
        "update_check.normalize_version",
        "update_check.extract_app_version",
        "text_match.best_sentence_positions",
        "text_match.keyword_positions",
        "browser.normalize_browser",
        "browser.get_spec",
        "config.default_config",
        "config.normalize_config",
        "config.load_config",
        "config.save_config",
        "config.is_config_ready",
        "runtime.platform_id",
        "runtime.project_root",
        "runtime.bundled_ffmpeg_dir",
        "runtime.bundled_whisper_model",
    ]
}

fn run_call(args: &[String]) -> i32 {
    if args.len() < 2 {
        eprintln!("用法: unipus-cli call <command> '<json-args>'");
        return 2;
    }
    let command = &args[0];
    let raw_args = &args[1];
    let parsed_args = match serde_json::from_str::<Value>(raw_args) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("JSON 参数格式错误: {error}");
            return 2;
        }
    };
    let payload = json!({"command": command, "args": parsed_args});
    println!("{}", dispatch_json(&payload.to_string()));
    0
}

fn run_answer_api(args: &[String]) -> i32 {
    let mut url = String::new();
    let mut instance = String::new();
    let mut node = String::new();
    let mut open_id = String::new();
    let mut no_cache = false;
    let mut as_json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--url" => {
                i += 1;
                url = args.get(i).cloned().unwrap_or_default();
            }
            "--instance" => {
                i += 1;
                instance = args.get(i).cloned().unwrap_or_default();
            }
            "--node" => {
                i += 1;
                node = args.get(i).cloned().unwrap_or_default();
            }
            "--open-id" => {
                i += 1;
                open_id = args.get(i).cloned().unwrap_or_default();
            }
            "--no-cache" => no_cache = true,
            "--json" => as_json = true,
            other => {
                eprintln!("未知参数: {}", other);
                return 2;
            }
        }
        i += 1;
    }
    if !url.is_empty() && (instance.is_empty() || node.is_empty()) {
        match answer_api::parse_player_url(&url) {
            Ok((parsed_instance, parsed_node)) => {
                instance = parsed_instance;
                node = parsed_node;
            }
            Err(exc) => {
                println!("解析地址失败：{}", exc);
                return 2;
            }
        }
    }
    if instance.is_empty() || node.is_empty() {
        print_help();
        return 2;
    }

    let cache = AnswerCache::new(Some(default_cache_path()), !no_cache, answer_api::MAX_CACHE_ENTRIES);
    let (items, k, version) = if let Some(cached) = cache.get(&instance, &node, None, None) {
        (
            cached
                .get("items")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default(),
            as_text(cached.get("k").unwrap_or(&Value::Null)),
            cached.get("publish_version").cloned().unwrap_or(Value::Null),
        )
    } else {
        let client = CurlClient;
        let open_id_value = if open_id.is_empty() {
            Value::String(answer_api::PLACEHOLDER_OPEN_ID.to_string())
        } else {
            Value::String(open_id)
        };
        let result = fetch_answers(
            &instance,
            &node,
            &open_id_value,
            answer_api::DEFAULT_SECRET,
            answer_api::DEFAULT_HOST,
            DEFAULT_TIMEOUT,
            &client,
            2,
            &|seconds| std::thread::sleep(Duration::from_secs_f64(seconds)),
            &|message| println!("{}", message),
        );
        if result.get("ok") != Some(&json!(true)) {
            println!(
                "接口失败：code={} {}",
                as_text(result.get("code").unwrap_or(&Value::Null)),
                as_text(result.get("message").unwrap_or(&Value::Null))
            );
            return 1;
        }
        let items = result.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let k = as_text(result.get("k").unwrap_or(&Value::Null));
        let version = result.get("publish_version").cloned().unwrap_or(Value::Null);
        cache.put(&instance, &node, &k, &items, &version, None);
        (items, k, version)
    };

    if as_json {
        println!(
            "{}",
            json!({
                "instance": instance,
                "node": node,
                "k": k,
                "publish_version": version,
                "items": items
            })
        );
        return 0;
    }
    println!("课程实例: {}", instance);
    println!("任务节点: {}  (k={}, publish_version={})", node, k, version);
    for (index, item) in items.iter().enumerate() {
        let values = child_answers(item).unwrap_or_default();
        println!("  大题 {}: {} 个小题", index + 1, values.len());
        for (number, answers) in values.iter().enumerate() {
            println!(
                "    小题 {}: {}",
                number + 1,
                answers.first().map(|s| s.as_str()).unwrap_or("<无答案，走 AI>")
            );
        }
    }
    0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = if args.is_empty() {
        print_help();
        0
    } else {
        match args[0].as_str() {
            "call" => run_call(&args[1..]),
            "answer-api" => run_answer_api(&args[1..]),
            "commands" => {
                for command in command_list() {
                    println!("{}", command);
                }
                0
            }
            "--help" | "-h" | "help" => {
                print_help();
                0
            }
            other => {
                eprintln!("未知子命令: {}", other);
                2
            }
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_rejects_malformed_json() {
        assert_eq!(run_call(&["accuracy.normalize_tf".into(), "{broken".into()]), 2);
    }

    #[test]
    fn temp_body_reports_read_errors_and_cleans_up() {
        let counter = REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "unipus-rust-test-{}-{}.body",
            std::process::id(),
            counter
        ));
        let temp = TempBody(path.clone());
        assert!(temp.read().is_err());
        fs::write(&path, b"response").unwrap();
        assert_eq!(temp.read().unwrap(), b"response");
        drop(temp);
        assert!(!path.exists());
    }
}
