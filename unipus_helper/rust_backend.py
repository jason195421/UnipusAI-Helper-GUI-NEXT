"""Desktop-side adapter for the Rust core.

The Qt/QML and Selenium layers still live in Python. Business rules exposed by
the Rust workspace are served by one persistent JSON-lines ``unipus bridge``
process, so desktop calls share Rust implementations instead of duplicating
them in Python.
"""
from __future__ import annotations

import atexit
from functools import lru_cache
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import threading
from typing import Any


def _resource_root() -> Path:
    if getattr(sys, "frozen", False):
        root = getattr(sys, "_MEIPASS", None)
        if root:
            return Path(root)
    return Path(__file__).resolve().parent.parent


def _rust_target() -> tuple[str | None, str]:
    if sys.platform == "win32":
        return "x86_64-pc-windows-msvc", "unipus.exe"
    return None, "unipus"


class RustBackendError(RuntimeError):
    """Rust bridge missing or stopped responding."""


class _RustClient:
    def __init__(self) -> None:
        self._lock = threading.RLock()
        self._process: subprocess.Popen[str] | None = None
        self._binary: Path | None = None

    def _candidates(self) -> list[Path]:
        override = os.environ.get("UNIPUS_RUST_CLI", "").strip()
        candidates = [Path(override)] if override else []
        root = _resource_root()
        target, filename = _rust_target()
        candidates.extend((root / "rust" / filename, root / "rust" / "unipus"))
        if target:
            candidates.extend((
                root / "rust" / "target" / target / "release" / filename,
                root / "rust" / "target" / target / "debug" / filename,
            ))
        candidates.extend((
            root / "rust" / "target" / "release" / filename,
            root / "rust" / "target" / "debug" / filename,
        ))
        if getattr(sys, "frozen", False):
            executable_root = Path(sys.executable).resolve().parent
            candidates.extend((
                executable_root / "rust" / filename,
                executable_root / "_internal" / "rust" / filename,
                executable_root / "Contents" / "Resources" / "rust" / filename,
                executable_root.parent / "Resources" / "rust" / filename,
            ))
        return candidates

    def _build_source_binary(self) -> Path:
        if getattr(sys, "frozen", False):
            raise RustBackendError(
                "桌面包缺少 Rust 后端 unipus 可执行文件，请重新构建或安装完整桌面包"
            )
        root = _resource_root()
        target, filename = _rust_target()
        target_dir = root / "rust" / "target"
        if target:
            target_dir /= target
        output = target_dir / "release" / filename
        cargo = shutil.which("cargo")
        if not cargo:
            raise RustBackendError("桌面版需要 Rust stable。请先构建 rust/crates/unipus-cli")

        command = [cargo]
        if target:
            command = [cargo, "+stable-x86_64-pc-windows-msvc"]
        command.extend(("build", "--manifest-path", str(root / "rust" / "Cargo.toml"),
                        "-p", "unipus-cli", "--release", "--locked"))
        if target:
            command.extend(("--target", target))

        if sys.platform == "win32":
            vsdevcmd = self._find_vsdevcmd()
            if vsdevcmd:
                command_text = subprocess.list2cmdline(command)
                shell_command = f'"{vsdevcmd}" -arch=x64 -host_arch=x64 && {command_text}'
                result = subprocess.run(
                    [os.environ.get("ComSpec", "cmd.exe"), "/d", "/s", "/c", shell_command],
                    cwd=root, capture_output=True, text=True, encoding="utf-8", errors="replace",
                )
            else:
                result = subprocess.run(
                    command, cwd=root, capture_output=True, text=True,
                    encoding="utf-8", errors="replace",
                )
        else:
            result = subprocess.run(
                command, cwd=root, capture_output=True, text=True,
                encoding="utf-8", errors="replace",
            )
        if result.returncode != 0 or not output.is_file():
            details = (result.stderr or result.stdout or "").strip()[-1800:]
            raise RustBackendError(f"Rust 桌面后端构建失败。{details}")
        return output

    @staticmethod
    def _find_vsdevcmd() -> str | None:
        vs_install = os.environ.get("VSINSTALLDIR")
        if vs_install:
            candidate = Path(vs_install) / "Common7" / "Tools" / "VsDevCmd.bat"
            if candidate.is_file():
                return str(candidate)
        vswhere = Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")) / \
            "Microsoft Visual Studio" / "Installer" / "vswhere.exe"
        if not vswhere.is_file():
            return None
        try:
            result = subprocess.run(
                [str(vswhere), "-latest", "-products", "*", "-property", "installationPath"],
                capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=10,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        install = result.stdout.strip()
        candidate = Path(install) / "Common7" / "Tools" / "VsDevCmd.bat" if install else None
        return str(candidate) if candidate and candidate.is_file() else None

    def _start(self) -> None:
        binary = next((path for path in self._candidates() if path.is_file()), None)
        if binary is None:
            binary = self._build_source_binary()
        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if sys.platform == "win32" else 0
        try:
            self._process = subprocess.Popen(
                [str(binary), "bridge"], cwd=str(_resource_root()),
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                text=True, encoding="utf-8", errors="replace", bufsize=1,
                creationflags=creationflags,
            )
        except OSError as error:
            raise RustBackendError(f"无法启动 Rust 桌面后端：{error}") from error
        self._binary = binary

    def call(self, op: str, **values: Any) -> Any:
        with self._lock:
            if self._process is None or self._process.poll() is not None:
                self._close_locked()
                self._start()
            process = self._process
            assert process is not None and process.stdin is not None and process.stdout is not None
            request = {"op": op, **values}
            try:
                process.stdin.write(json.dumps(request, ensure_ascii=False, separators=(",", ":")) + "\n")
                process.stdin.flush()
                response_line = process.stdout.readline()
            except (OSError, BrokenPipeError) as error:
                self._close_locked()
                raise RustBackendError(f"Rust 桌面后端通信失败：{error}") from error
            if not response_line:
                code = process.poll()
                self._close_locked()
                raise RustBackendError(f"Rust 桌面后端已退出（状态 {code}）")
            try:
                response = json.loads(response_line)
            except json.JSONDecodeError as error:
                self._close_locked()
                raise RustBackendError("Rust 桌面后端返回了无效响应") from error
            if not response.get("ok"):
                message = str(response.get("error") or "Rust 操作失败")
                if any(token in message for token in ("必须是", "必须是 0–100", "区间", "数值", "invalid", "not found")):
                    raise ValueError(message)
                raise RustBackendError(message)
            return response.get("value")

    def _close_locked(self) -> None:
        process, self._process = self._process, None
        self._binary = None
        if process is None:
            return
        try:
            if process.stdin:
                process.stdin.close()
        except OSError:
            pass
        if process.poll() is None:
            try:
                process.terminate()
                process.wait(timeout=2)
            except (OSError, subprocess.TimeoutExpired):
                process.kill()

    def close(self) -> None:
        with self._lock:
            self._close_locked()


_CLIENT = _RustClient()
atexit.register(_CLIENT.close)


def rust_call(op: str, **values: Any) -> Any:
    return _CLIENT.call(op, **values)


def parse_target_accuracy(raw: Any) -> tuple[float, float, str]:
    value = rust_call("accuracy.parse_target", raw=raw)
    return float(value["low"]), float(value["high"]), str(value["label"])


def effective_score_threshold(score_threshold: float, target_range: tuple[float, float],
                              is_record_or_subjective: bool,
                              record_score_threshold: float) -> float:
    return float(rust_call(
        "accuracy.effective_threshold", score_threshold=score_threshold,
        target_range=list(target_range), subjective=bool(is_record_or_subjective),
        record_score_threshold=record_score_threshold,
    ))


def normalize_true_false(answer: str) -> str:
    return str(rust_call("accuracy.normalize_tf", answer=str(answer or "")))


_normalize_tf = normalize_true_false


def format_numbered(values: list[Any] | tuple[Any, ...]) -> str:
    normalized = [str(value or "") for value in values]
    return str(rust_call("accuracy.format_numbered", values=normalized))


def normalize_skip_record_mode(raw: Any) -> str:
    return str(rust_call("record.normalize_mode", raw=raw))


def normalize_browser(raw: Any) -> str:
    return str(rust_call("browser.normalize", raw=raw))


def _question_wire(question: Any) -> dict[str, Any]:
    q_type = getattr(question, "q_type", None)
    if q_type is None and isinstance(question, dict):
        q_type = question.get("q_type", question.get("type"))
    if hasattr(q_type, "name"):
        q_type = q_type.name
    elif q_type is not None:
        q_type = str(q_type)

    def item_value(item: Any) -> dict[str, Any]:
        if isinstance(item, dict):
            return {key: value for key, value in item.items()
                    if key not in {"element", "input"}}
        return {}

    def attr(name: str, default: Any = None) -> Any:
        if isinstance(question, dict):
            return question.get(name, default)
        return getattr(question, name, default)

    options = []
    for option in attr("options", []) or []:
        if isinstance(option, dict):
            values = option
        else:
            values = {"letter": getattr(option, "letter", ""),
                      "text": getattr(option, "text", ""),
                      "is_selected": getattr(option, "is_selected", False)}
        options.append({"letter": str(values.get("letter") or ""),
                        "text": str(values.get("text") or ""),
                        "is_selected": bool(values.get("is_selected", False)),
                        "element": None})
    blanks = [item_value(item) for item in (attr("banked_blanks", []) or [])]
    records = [item_value(item) for item in (attr("record_items", []) or [])]
    links = [item_value(item) for item in (attr("link_items", []) or [])]
    inputs = list(attr("inputs", []) or [])
    return {
        "number": int(attr("number", 0) or 0), "text": str(attr("text", "") or ""),
        "q_type": q_type or "TEXT", "element": None,
        "options": options, "inputs": list(range(1, len(inputs) + 1)),
        "banked_options": [str(value) for value in (attr("banked_options", []) or [])],
        "banked_blanks": blanks, "directions": str(attr("directions", "") or ""),
        "group": None, "needs_upload": bool(attr("needs_upload", False)),
        "blank_count": int(attr("blank_count", 0) or 0), "record_items": records,
        "link_items": links, "is_evaluation": bool(attr("is_evaluation", False)),
        "question_id": str(attr("question_id", "") or ""),
        "group_key": str(attr("group_key", "") or ""),
        "speaking_intent": attr("speaking_intent"),
        "recording_limit_seconds": attr("recording_limit_seconds"),
    }


def is_record_question(question: Any) -> bool:
    return bool(rust_call("record.is_record_question", question=_question_wire(question)))


def is_follow_aloud_question(question: Any) -> bool:
    return bool(rust_call("record.is_follow_aloud_question", question=_question_wire(question)))


def should_skip_record_question(question: Any, mode: Any) -> bool:
    return bool(rust_call("record.should_skip_question", question=_question_wire(question), mode=mode))


def should_skip_publish_group_fast(group_type: str, mode: Any) -> bool | None:
    value = rust_call("record.should_skip_group", group_type=group_type or "", mode=mode)
    return value if isinstance(value, bool) else None


def best_sentence_positions(sentences: list[str] | tuple[str, ...],
                            option_texts: list[str] | tuple[str, ...],
                            minimum_score: float = 0.34) -> list[int] | None:
    return rust_call("text.best_sentence_positions", sentences=list(sentences),
                     options=list(option_texts), minimum_score=minimum_score)


def keyword_positions(corpus: str, option_texts: list[str] | tuple[str, ...],
                      minimum_score: float = 0.34) -> list[int] | None:
    return rust_call("text.keyword_positions", corpus=corpus,
                     options=list(option_texts), minimum_score=minimum_score)


def row_status_text(status: str) -> str:
    return str(rust_call("grading.row_status_text", status=status))


@lru_cache(maxsize=1)
def read_grading_js() -> str:
    return str(rust_call("grading.read_grading_js"))


def task_key(unit_id: Any, section: Any, name: Any) -> tuple[str, tuple[str, ...], str]:
    value = rust_call("grading.task_key", unit_id=str(unit_id or ""),
                      section=str(section or ""), name=str(name or ""))
    return str(value[0]), tuple(value[1]), str(value[2])


def score_text(score: Any) -> str:
    value = None if score is None else float(score)
    return str(rust_call("grading.score_text", score=value))


def grading_text(scored: Any) -> str:
    value = scored if type(scored) is bool else None
    return str(rust_call("grading.grading_text", scored=value))


def selectable_task(task: dict[str, Any], exclude_ungraded: bool = False) -> bool:
    return bool(rust_call("grading.selectable_task", task=_task_wire(task),
                          exclude_ungraded=bool(exclude_ungraded)))


class RustIndex(dict):
    """Python mapping projection carrying the serialized Rust index for follow-up calls."""

    def __init__(self, kind: str, entries: list[Any]):
        super().__init__((_python_key(key), value) for key, value in entries)
        self.kind = kind
        self.entries = entries


def _python_key(key: Any) -> tuple[str, tuple[str, ...], str]:
    return str(key[0]), tuple(str(part) for part in key[1]), str(key[2])


def build_unit_names(units: list[dict[str, Any]]) -> dict[str, str]:
    return rust_call("grading.build_unit_names", units=units)


def build_record_index(units: list[dict[str, Any]]) -> RustIndex:
    entries = rust_call("grading.build_record_index", units=units)
    return RustIndex("records", entries)


def build_grading_index(units: list[dict[str, Any]]) -> RustIndex:
    entries = rust_call("grading.build_grading_index", units=units)
    return RustIndex("scoring", entries)


def build_leaf_index(units: list[dict[str, Any]]) -> RustIndex:
    entries = rust_call("grading.build_leaf_index", units=units)
    return RustIndex("leaves", entries)


def _task_wire(task: dict[str, Any]) -> dict[str, Any]:
    """Strip UI-only live WebElement data while preserving the Rust TaskInfo fields."""
    fields = (
        "id", "l1_idx", "l2_idx", "l1_title", "l2_title", "display", "is_l2",
        "is_compulsory", "unit_label", "unit_is_preview", "section", "status",
        "status_text", "_unit_idx", "_unit_id", "_section_title", "_name_occurrence",
        "_directory_url", "is_scored", "score", "progress", "_leaf_nodes",
        "_leaf_summary", "score_abnormal", "session_score", "upload_notes",
        "skip_reason", "unverified_reason", "unit_name",
    )
    value = {key: task.get(key) for key in fields if key in task}
    if "_leaf_nodes" in value and value["_leaf_nodes"] is not None:
        value["_leaf_nodes"] = [{key: leaf.get(key) for key in ("nodeId", "tabType", "name", "finishProgress")}
                                for leaf in value["_leaf_nodes"]]
    return value


def _merge_task_results(tasks: list[dict[str, Any]], values: list[dict[str, Any]], *, leaves=False) -> None:
    for task, value in zip(tasks, values):
        if leaves:
            task["_leaf_nodes"] = value.get("_leaf_nodes")
        else:
            for key in ("is_scored", "score", "progress", "status", "status_text"):
                if key in value:
                    task[key] = value[key]


def _index_entries(index: Any) -> list[Any]:
    if isinstance(index, RustIndex):
        return index.entries
    return [
        [[str(key[0]), [str(part) for part in key[1]], str(key[2])], value]
        for key, value in index.items()
    ]


def assign_task_records(tasks: list[dict[str, Any]], index: RustIndex | dict) -> None:
    values = rust_call("grading.assign_task_records", tasks=[_task_wire(task) for task in tasks],
                       index=_index_entries(index))
    _merge_task_results(tasks, values)


def assign_task_scoring(tasks: list[dict[str, Any]], index: RustIndex | dict) -> None:
    values = rust_call("grading.assign_task_scoring", tasks=[_task_wire(task) for task in tasks],
                       index=_index_entries(index))
    _merge_task_results(tasks, values)


def attach_task_leaves(tasks: list[dict[str, Any]], index: RustIndex | dict) -> None:
    values = rust_call("grading.attach_task_leaves", tasks=[_task_wire(task) for task in tasks],
                       index=_index_entries(index))
    _merge_task_results(tasks, values, leaves=True)


def _leaf_values(leaves: list[dict[str, Any]]) -> list[dict[str, Any]]:
    return [{"nodeId": str(item.get("nodeId") or ""),
             "tabType": str(item.get("tabType") or ""),
             "name": str(item.get("name") or ""),
             "finishProgress": item.get("finishProgress")}
            for item in (leaves or [])]


def summarize_leaf_completion(leaves: list[dict[str, Any]], fresh_progress=None) -> dict[str, Any]:
    return rust_call("grading.summarize_leaf_completion", leaves=_leaf_values(leaves),
                     progress=fresh_progress)


def summarize_automatable_completion(leaves: list[dict[str, Any]], fresh_progress=None) -> dict[str, Any]:
    return rust_call("grading.summarize_automatable_completion", leaves=_leaf_values(leaves),
                     progress=fresh_progress)


def leaf_detail_rows(leaves: list[dict[str, Any]], fresh_progress=None) -> list[dict[str, Any]]:
    return rust_call("grading.leaf_detail_rows", leaves=_leaf_values(leaves),
                     progress=fresh_progress)


def leaf_excluded_text(excluded: list[dict[str, Any]], limit: int = 3) -> str:
    values = [{
        "nodeId": str(item.get("nodeId", item.get("node_id", "")) or ""),
        "tabType": str(item.get("tabType", item.get("tab_type", "")) or ""),
        "name": str(item.get("name") or ""),
        "finishProgress": item.get("finishProgress", item.get("finish_progress")),
        "excludedReason": str(item.get("excludedReason", item.get("excluded_reason", "")) or ""),
    } for item in (excluded or [])]
    return str(rust_call("grading.leaf_excluded_text", excluded=values, limit=limit))


def leaf_pending_text(pending: list[dict[str, Any]], limit: int = 5) -> str:
    values = [{
        "nodeId": str(item.get("nodeId", item.get("node_id", "")) or ""),
        "tabType": str(item.get("tabType", item.get("tab_type", "")) or ""),
        "name": str(item.get("name") or ""),
    } for item in (pending or [])]
    return str(rust_call("grading.leaf_pending_text", pending=values, limit=limit))


def find_unlinked_study_records(units, tasks, unit_names=None):
    values = rust_call("grading.find_unlinked_study_records", units=units,
                       tasks=[_task_wire(task) for task in tasks], unit_names=unit_names)
    return [{
        "unit_id": item.get("unitId", item.get("unit_id", "")),
        "unit_name": item.get("unitName", item.get("unit_name", "")),
        "module": item.get("module", ""),
        "count": item.get("count", 0),
        "items": item.get("items", []),
    } for item in values]


def format_unlinked_study_record_warnings(groups, sample_limit=2):
    values = [{
        "unitId": item.get("unit_id", item.get("unitId", "")),
        "unitName": item.get("unit_name", item.get("unitName", "")),
        "module": item.get("module", ""),
        "count": item.get("count", 0),
        "items": item.get("items", []),
    } for item in (groups or [])]
    return rust_call("grading.format_unlinked_study_record_warnings", groups=values,
                     sample_limit=sample_limit)


def is_leaf_node(node: Any) -> bool:
    return bool(rust_call("grading.is_leaf_node", node=node))


def aggregate_leaf_children(children):
    return rust_call("grading.aggregate_leaf_children", children=children)


def leaf_type_text(tab_type: str) -> str:
    return str(rust_call("grading.leaf_type_text", tab_type=tab_type))


def leaf_is_automatable(leaf: dict[str, Any]) -> bool:
    return bool(rust_call("grading.leaf_is_automatable", leaf=_leaf_values([leaf])[0]))


def leaf_exclusion_reason(leaf: dict[str, Any]) -> str:
    return str(rust_call("grading.leaf_exclusion_reason", leaf=_leaf_values([leaf])[0]))


class AccuracyController:
    """Stateful facade whose control decisions are made by Rust."""

    def __init__(self, low: float, high: float) -> None:
        result = rust_call("accuracy.controller.create", low=float(low), high=float(high))
        self._id = str(result["id"])
        self._info = result["info"]

    @classmethod
    def from_config_value(cls, raw: Any) -> "AccuracyController":
        result = rust_call("accuracy.controller.create", raw=raw)
        instance = cls.__new__(cls)
        instance._id = str(result["id"])
        instance._info = result["info"]
        return instance

    def _refresh(self) -> None:
        self._info = rust_call("accuracy.controller.info", controller=self._id)

    @property
    def enabled(self) -> bool:
        return bool(self._info["enabled"])

    @property
    def target_range(self) -> tuple[float, float]:
        return float(self._info["low"]), float(self._info["high"])

    @property
    def label(self) -> str:
        return str(self._info["label"])

    @property
    def _debt(self) -> float:
        self._refresh()
        return float(self._info["debt"])

    def reset(self) -> None:
        self._info = rust_call("accuracy.controller.reset", controller=self._id)

    def plan_wrong_indices(self, total_items: int, enforce_submit_floor: bool = False):
        result = rust_call("accuracy.controller.plan_wrong_indices", controller=self._id,
                           total_items=int(total_items),
                           enforce_submit_floor=bool(enforce_submit_floor))
        self._info = result["info"]
        return set(result["indices"]), float(result["rate"])

    def apply_to_blank_list(self, answers, hints=None, banked_options=None,
                            enforce_submit_floor=False):
        result = rust_call(
            "accuracy.controller.apply_to_blank_list", controller=self._id,
            answers=list(answers), hints=hints, banked_options=banked_options,
            enforce_submit_floor=bool(enforce_submit_floor),
        )
        self._info = result["info"]
        return result["answers"], int(result["changed"])

    def apply_to_items(self, items, enforce_submit_floor=False):
        payload = [{"question": _question_wire(question), "answer": str(answer or "")}
                   for question, answer in items]
        result = rust_call(
            "accuracy.controller.apply_to_items", controller=self._id,
            items=payload, enforce_submit_floor=bool(enforce_submit_floor),
        )
        self._info = result["info"]
        return result["answers"], int(result["changed"])

    def __del__(self) -> None:
        controller_id = getattr(self, "_id", None)
        if controller_id:
            try:
                rust_call("accuracy.controller.drop", controller=controller_id)
            except Exception:
                pass
