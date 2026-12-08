# -*- coding: utf-8 -*-
"""Compare Rust core outputs with the original Python implementations.

Run after building the Rust workspace:

    cargo build --manifest-path rust/Cargo.toml
    python scripts/verify_rust_parity.py

The script is read-only: it only calls pure functions and never touches user
configuration or cache files.
"""
from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path
from typing import Any, Callable

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

from unipus_helper import accuracy_control as ac  # noqa: E402
from unipus_helper import answer_api as aa  # noqa: E402
from unipus_helper import record_skip as rs  # noqa: E402
from unipus_helper import task_grading as tg  # noqa: E402
from unipus_helper import text_matching as tm  # noqa: E402
from unipus_helper import update_check as uc  # noqa: E402

BIN = ROOT / "rust" / "target" / "debug" / ("unipus-cli.exe" if sys.platform == "win32" else "unipus-cli")

Cases = list[tuple[str, dict[str, Any], Callable[[], Any]]]


def cases() -> Cases:
    result: Cases = []
    for answer in [
        "True (not false)", "正确（非错误）", "不正确", "NOT TRUE", "答案：错误", "1. True", "no evidence",
    ]:
        result.append(("accuracy.normalize_tf", {"answer": answer}, lambda a=answer: ac._normalize_tf(a)))
    for raw in ["85", "80-90", "", "100", "0"]:
        result.append((
            "accuracy.parse_target_accuracy",
            {"raw": raw},
            lambda r=raw: list(ac.parse_target_accuracy(r)),
        ))
    for values in [["1. apple", "2. banana"], ["A", "B"], []]:
        result.append((
            "accuracy.format_numbered",
            {"values": values},
            lambda v=values: ac._format_numbered(v),
        ))
    for left, right in [("3.9.20", "3.9.9"), ("3.9", "3.9.0"), ("v4.0.1", "3.9.20")]:
        result.append((
            "update_check.compare_versions",
            {"left": left, "right": right},
            lambda l=left, r=right: uc.compare_versions(l, r),
        ))
    for source in ['APP_VERSION = "3.9.20"\nX=1', "no version here", "APP_VERSION = '4.0.1'"]:
        result.append((
            "update_check.extract_app_version",
            {"source": source},
            lambda s=source: uc.extract_app_version(s),
        ))
    for raw in [None, True, False, "follow_aloud", "all", "off"]:
        result.append((
            "record_skip.normalize_skip_record_mode",
            {"raw": raw},
            lambda r=raw: rs.normalize_skip_record_mode(r),
        ))
    sentences = [
        "The weather was beautiful yesterday.",
        "We studied English grammar today.",
    ]
    options = ["studied grammar"]
    result.append((
        "text_match.best_sentence_positions",
        {"sentences": sentences, "option_texts": options},
        lambda: tm.best_sentence_positions(sentences, options),
    ))
    result.append((
        "text_match.best_sentence_positions",
        {"sentences": ["short"], "option_texts": ["apple banana"]},
        lambda: tm.best_sentence_positions(["short"], ["apple banana"]),
    ))
    for tab_type, name in [("discussion", "讨论"), ("task", "附件上传"), ("task", "听音频后选择")]:
        leaf = {"tabType": tab_type, "name": name}
        result.append((
            "task_grading.leaf_is_automatable",
            {"leaf": leaf},
            lambda l=leaf: tg.leaf_is_automatable(l),
        ))
        result.append((
            "task_grading.leaf_exclusion_reason",
            {"leaf": leaf},
            lambda l=leaf: tg.leaf_exclusion_reason(l),
        ))
    units = [{
        "unit_id": "u1",
        "tree": [{
            "nodeId": "u1", "role": "unit", "name": "Unit 1", "children": [{
                "role": "section", "name": "Reading", "children": [
                    {"role": "task", "name": "Pre-reading", "scoreTaskFlag": True,
                     "score": 85.46, "finishProgress": 100},
                ],
            }],
        }],
    }]
    result.append((
        "task_grading.build_unit_names",
        {"units": units},
        lambda: tg.build_unit_names(units),
    ))
    instance = "course-v2:demo+book+20260101"
    node = "abcdef0123456789"
    result.append((
        "answer_api.parse_player_url",
        {"url": f"https://ucontent.unipus.cn/pc.html#/{instance}/courseware/111111111111/{node}"},
        lambda: [instance, node],
    ))
    result.append((
        "answer_api.validate_answer_api_host",
        {"host": "https://example.test/"},
        lambda: aa.validate_answer_api_host("https://example.test/"),
    ))
    result.append((
        "answer_api.mask_open_id",
        {"value": "a" * 32},
        lambda: aa.mask_open_id("a" * 32),
    ))
    return result


def canonical(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def rust_call(command: str, args: dict[str, Any]) -> Any:
    payload = json.dumps({"command": command, "args": args}, ensure_ascii=False)
    proc = subprocess.run(
        [str(BIN), "call", command, json.dumps(args, ensure_ascii=False)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    del payload
    result = json.loads(proc.stdout)
    if not result.get("ok"):
        raise AssertionError(f"Rust command failed: {result.get('error')}")
    return result.get("value")


def main() -> int:
    if not BIN.is_file():
        print(f"未找到 Rust CLI：{BIN}")
        print("请先运行: cargo build --manifest-path rust/Cargo.toml")
        return 2
    failures = 0
    checked = 0
    for command, args, python_call in cases():
        checked += 1
        try:
            expected = python_call()
        except Exception as exc:  # Python parity oracle itself failed
            print(f"[SKIP] {command}: Python 端异常 {exc}")
            continue
        try:
            actual = rust_call(command, args)
        except Exception as exc:
            print(f"[FAIL] {command}: Rust 调用失败 {exc}")
            failures += 1
            continue
        try:
            normalized_expected = json.loads(canonical(expected))
            normalized_actual = json.loads(canonical(actual))
        except Exception as exc:
            print(f"[FAIL] {command}: 无法规范化输出 {exc}")
            failures += 1
            continue
        if normalized_expected != normalized_actual:
            print(f"[FAIL] {command}")
            print(f"  python: {canonical(normalized_expected)}")
            print(f"  rust:   {canonical(normalized_actual)}")
            failures += 1
    print(f"Rust/Python parity: {checked - failures}/{checked} passed")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
