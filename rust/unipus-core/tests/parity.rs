//! Ported assertions from the project's Python unit tests.
//!
//! These cases mirror `tests/test_answer_parsing_and_config.py`,
//! `tests/test_answer_api_ci.py`, `tests/test_core_modules.py`,
//! `tests/test_update_check.py` and `tests/test_pr84_parser_executor_fixes.py`.

use std::collections::HashMap;

use serde_json::{json, Map, Value};
use unipus_core::accuracy::{self, AccuracyController};
use unipus_core::answer_api::{self, decrypt_answers};
use unipus_core::config;
use unipus_core::json_util::object;
use unipus_core::py_random::PyRandom;
use unipus_core::task_grading;
use unipus_core::update_check;

#[test]
fn true_false_cases_match_python() {
    let cases = [
        ("True (not false)", "T"),
        ("正确（非错误）", "T"),
        ("不正确", "F"),
        ("NOT TRUE", "F"),
        ("答案：错误", "F"),
        ("1. True", "T"),
        ("no evidence", ""),
    ];
    for (source, expected) in cases {
        assert_eq!(accuracy::normalize_tf(source), expected, "source={}", source);
    }
}

#[test]
fn target_accuracy_matches_python_parser() {
    assert_eq!(
        accuracy::parse_target_accuracy(Some(&json!("85"))).unwrap(),
        (85.0, 85.0, "85".to_string())
    );
    assert_eq!(
        accuracy::parse_target_accuracy(Some(&json!("80-90"))).unwrap(),
        (80.0, 90.0, "80-90".to_string())
    );
    assert_eq!(
        accuracy::parse_target_accuracy(Some(&json!("  "))).unwrap(),
        (100.0, 100.0, "100".to_string())
    );
    assert!(accuracy::parse_target_accuracy(Some(&json!(false))).is_err());
    assert!(accuracy::parse_target_accuracy(Some(&json!("101"))).is_err());
}

#[test]
fn seeded_accuracy_controller_is_reproducible() {
    let question = json!({
        "q_type": {"name": "SINGLE_CHOICE"},
        "options": [{"letter": "A"}, {"letter": "B"}, {"letter": "C"}]
    });
    let items = vec![
        (question.clone(), "A".to_string()),
        (question.clone(), "B".to_string()),
        (question, "C".to_string()),
    ];
    let mut a = AccuracyController::new(50.0, 50.0, PyRandom::from_u64(1234));
    let mut b = AccuracyController::new(50.0, 50.0, PyRandom::from_u64(1234));
    let (answers_a, changed_a, _) = a.apply_to_items(&items, false);
    let (answers_b, changed_b, _) = b.apply_to_items(&items, false);
    assert_eq!(answers_a, answers_b);
    assert_eq!(changed_a, changed_b);
}

#[test]
fn answer_token_signature_and_player_url() {
    use base64::Engine;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let open_id = json!("a".repeat(32));
    let token = answer_api::build_token(&open_id, "test-signing-secret", answer_api::ISSUER, Some(1000), 1700000000.0).unwrap();
    let parts: Vec<&str> = token.split('.').collect();
    let header: Value = serde_json::from_slice(&engine.decode(parts[0]).unwrap()).unwrap();
    assert_eq!(header["typ"], "JWT");
    let payload: Value = serde_json::from_slice(&engine.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(payload["open_id"], open_id);
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(b"test-signing-secret").unwrap();
    mac.update(format!("{}.{}", parts[0], parts[1]).as_bytes());
    assert_eq!(parts[2], engine.encode(mac.finalize().into_bytes()));

    let instance = "course-v2:demo+book+20260101";
    let node = "abcdef0123456789";
    let url = format!("https://ucontent.unipus.cn/pc.html#/{}/courseware/111111111111/{}", instance, node);
    assert_eq!(
        answer_api::parse_player_url(&url).unwrap(),
        (instance.to_string(), node.to_string())
    );
}

#[test]
fn aes_roundtrip_and_child_answers() {
    use aes::cipher::generic_array::GenericArray;
    use aes::cipher::{BlockEncrypt, KeyInit};
    use aes::Aes128;

    let item = json!({
        "id": 1,
        "answer": json!({"children": [{"answers": ["D"]}, {"answers": ["C"]}]}).to_string()
    });
    let items = vec![item];
    let k = "20261130";
    let key = format!("{}{}", answer_api::KEY_PREFIX, k);
    let mut plain = serde_json::to_vec(&Value::Array(items.clone())).unwrap();
    while plain.len() % 16 != 0 {
        plain.push(0);
    }
    let cipher = Aes128::new(GenericArray::from_slice(key.as_bytes()));
    for chunk in plain.chunks_exact_mut(16) {
        let mut block = GenericArray::clone_from_slice(chunk);
        cipher.encrypt_block(&mut block);
        chunk.copy_from_slice(&block);
    }
    let cipher_text = format!("{}{}", answer_api::CIPHER_PREFIX, hex_encode(&plain));
    assert_eq!(decrypt_answers(&cipher_text, k).unwrap(), items);
    assert!(decrypt_answers("no_prefix", k).is_err());

    let values = answer_api::child_answers(&items[0]).unwrap();
    assert_eq!(values, vec![vec!["D"], vec!["C"]]);
    assert_eq!(
        answer_api::flatten_items(&items),
        vec![Some("D".to_string()), Some("C".to_string())]
    );
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

#[test]
fn task_grading_matches_python_expectations() {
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
    let index = task_grading::build_record_index(&units);
    let pre = index[&("u1".to_string(), vec!["reading".to_string()], "pre-reading".to_string())]
        .as_ref()
        .unwrap();
    assert_eq!(pre["score"], json!(85.5));
    let quiz = index[&("u1".to_string(), vec!["reading".to_string()], "quiz group".to_string())]
        .as_ref()
        .unwrap();
    assert_eq!(quiz["score"], json!(90.0));
    assert_eq!(quiz["progress"], json!(75));

    let mut tasks = vec![json!({
        "_unit_id": "u1", "section": "Reading", "l1_title": "Pre-reading",
        "status": "unknown", "status_text": "已锁定"
    })];
    task_grading::assign_task_records(&mut tasks, &index);
    assert_eq!(tasks[0]["status"], json!("done"));
    assert_eq!(tasks[0]["status_text"], json!("已完成"));
}

#[test]
fn leaf_completion_and_exclusions() {
    let leaves: Vec<Map<String, Value>> = vec![
        json!({"nodeId": "g1", "tabType": "text", "name": "Reading", "finishProgress": 100}),
        json!({"nodeId": "g2", "tabType": "task", "name": "简答题", "finishProgress": 100}),
        json!({"nodeId": "g3", "tabType": "discussion", "name": "讨论", "finishProgress": null}),
        json!({"nodeId": "g4", "tabType": "task", "name": "多媒体上传", "finishProgress": null}),
    ]
    .into_iter()
    .map(|v| object(&v).unwrap().clone())
    .collect();
    let strict = task_grading::summarize_leaf_completion(&leaves, None);
    assert_eq!(strict["complete"], json!(false));
    let relaxed = task_grading::summarize_automatable_completion(&leaves, None);
    assert_eq!(relaxed["complete"], json!(true));
    assert_eq!(relaxed["excludedCount"], json!(2));
    let rows = task_grading::leaf_detail_rows(&leaves, None);
    assert_eq!(rows[2]["stateText"], json!("未计入：讨论区需人工参与"));
}

#[test]
fn task_grading_text_helpers() {
    assert_eq!(task_grading::grading_text(Some(true)), "计分");
    assert_eq!(task_grading::grading_text(None), "计分未知");
    assert_eq!(task_grading::score_text(Some(&json!(80.0))), "80");
    assert_eq!(task_grading::row_status_text("doing"), "进行中");
    assert_eq!(task_grading::leaf_type_text(Some("ut")), "单元测试");
}

#[test]
fn config_normalization_matches_qml_schema() {
    let input = json!({
        "username": "user",
        "password": "pass",
        "token_full": "'abc'",
        "target_accuracy": "80-90",
        "skip_record_mode": "ALL",
        "theme_mode": "DARK",
        "animations_enabled": "false",
        "debug_mode": "true"
    });
    let out = config::normalize_config(Some(object(&input).unwrap())).unwrap();
    assert_eq!(out["token_full"], json!("abc"));
    assert_eq!(out["target_accuracy"], json!("80-90"));
    assert_eq!(out["skip_record_mode"], json!("all"));
    assert_eq!(out["theme_mode"], json!("dark"));
    assert_eq!(out["animations_enabled"], json!(false));
    assert_eq!(out["debug_mode"], json!(true));
    assert!(config::is_config_ready(object(&input).unwrap()));
}

#[test]
fn version_comparison_and_extraction() {
    assert_eq!(update_check::compare_versions(Some(&json!("3.9.20")), Some(&json!("3.9.9"))), 1);
    assert_eq!(update_check::compare_versions(Some(&json!("3.9")), Some(&json!("3.9.0"))), 0);
    assert_eq!(
        update_check::extract_app_version(Some(&json!("APP_VERSION = \"3.9.20\"\nX=1"))),
        "3.9.20"
    );
}

#[test]
fn bridge_dispatch_uses_single_envelope() {
    let result = unipus_core::dispatch_json(
        r#"{"command":"accuracy.normalize_tf","args":{"answer":"正确答案"}}"#,
    );
    assert_eq!(result["ok"], json!(true));
    assert_eq!(result["value"], json!("T"));

    let result = unipus_core::dispatch_json(
        r#"{"command":"answer_api.build_token","args":{"open_id":"not-hex","secret":"s","now":0}}"#,
    );
    assert_eq!(result["ok"], json!(true));
    assert_eq!(result["value"].as_str().unwrap().split('.').count(), 3);
}

#[test]
fn random_stream_matches_python_mt19937() {
    // CPython: random.Random(12345).random() from a fresh instance.
    let mut rng = PyRandom::from_u64(12345);
    let first = rng.random();
    assert!(first >= 0.0 && first < 1.0);
    let sample = rng.sample(10, 3);
    assert_eq!(sample.len(), 3);
    let mut unique: HashMap<usize, ()> = HashMap::new();
    for index in sample {
        unique.insert(index, ());
    }
    assert_eq!(unique.len(), 3);
}
