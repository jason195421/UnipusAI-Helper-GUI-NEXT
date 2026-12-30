from __future__ import annotations

import copy
import json
import os
import queue
import random
import re
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from datetime import datetime
from pathlib import Path
from types import SimpleNamespace

from .course_catalog import CourseCatalogMixin
from .rust_backend import selectable_task
from .update_check import start_update_check


def log_level(message):
    text = message.casefold()
    if any(word in text for word in ("失败", "异常", "错误", "阻断")) or re.search(r"\b(error|exception|traceback|fatal)\b", text):
        return "error"
    if (any(word in text for word in ("警告", "重试", "超时", "跳过", "待上传", "手动上传", "未找到", "未能", "没有找到", "请手动"))
            or re.search(r"(未|没有).{0,6}(完成|成功|提交|就绪)", text)
            or re.search(r"\b(warning|warn|retry|timeout|skipped)\b", text)):
        return "warning"
    if any(word in text for word in ("成功", "完成", "就绪", "已提交")):
        return "success"
    return "info"

MAX_API_ERROR_SUMMARY = 160

_PARAM_FIELD_HINTS = (
    "max_completion_tokens", "unsupported parameter", "not supported",
    "unrecognized", "unknown parameter", "extra_forbidden",
)
_REGION_BLOCKED_HINTS = (
    "unsupported_country_region_territory",
    "country, region, or territory not supported",
)
_MODEL_MISSING_HINTS = (
    "model_not_found", "does not exist", "not found", "unknown model",
    "invalid model", "模型不存在",
)


def api_error_body(exc, limit=1024):
    """读取并缓存异常响应体（首次读取后挂到 `exc.body`，供错误摘要复用）。"""
    cached = getattr(exc, "body", "")
    if isinstance(cached, str) and cached:
        return cached
    try:
        raw = exc.read(limit)
    except Exception:  # noqa: BLE001
        return ""
    if isinstance(raw, bytes):
        raw = raw.decode("utf-8", "replace")
    body = str(raw or "")
    try:
        exc.body = body
    except Exception:  # noqa: BLE001
        pass
    return body


def api_error_message(payload):
    """从错误 JSON 取 `error.message` / `message` / `detail` 文本。"""
    if not isinstance(payload, dict):
        return ""
    for key in ("message", "detail"):
        value = payload.get(key)
        if isinstance(value, str) and value.strip():
            return value.strip()
    return api_error_message(payload.get("error"))


def api_error_summary(body, limit=MAX_API_ERROR_SUMMARY):
    """压缩空白后的单行错误摘要（优先 JSON 里的 message，退回纯文本；HTML 错误页丢弃）。"""
    text = ""
    if body:
        try:
            text = api_error_message(json.loads(body))
        except (TypeError, ValueError):
            text = "" if str(body).lstrip().startswith("<") else str(body)
    return " ".join(text.split())[:limit]


def rejects_max_tokens_field(text):
    """模型不支持 `max_tokens` 字段名（需改用 `max_completion_tokens`）。"""
    lowered = str(text or "").casefold()
    return "max_tokens" in lowered and any(hint in lowered for hint in _PARAM_FIELD_HINTS)


def is_region_blocked_error(status, body):
    """HTTP 403 + OpenAI 地区受限特征：网络/代理所在地区不受支持。"""
    if int(status or 0) != 403:
        return False
    lowered = str(body or "").casefold()
    return any(hint in lowered for hint in _REGION_BLOCKED_HINTS)


def is_model_missing_error(body):
    lowered = str(body or "").casefold()
    return any(hint in lowered for hint in _MODEL_MISSING_HINTS)


class WorkbenchController(CourseCatalogMixin):
    def __init__(self, driver=None, solver=None, bot=None, app_globals=None):
        self.driver, self.solver, self.bot = driver, solver, bot
        self._globals = app_globals or {}
        self.logger = self._globals.get("logger")
        self.gui_log_queue = self._globals.get("gui_log_queue", queue.Queue())
        for name in ("WebDriverWait", "EC", "By", "NoSuchElementException", "WebDriverHelper"):
            setattr(self, name, self._globals.get(name))
        self._lock = threading.RLock()
        self._closed = threading.Event()
        self._stop_requested = threading.Event()
        self._tasks = []
        self._selected = set()
        self._logs = []
        self._log_id = 0
        self._ready = False
        self._operation = None
        self._worker = None
        self._study_plan = None
        self._study_paused = False
        self._study_submitting = False
        self._study_skip_requested = threading.Event()
        self._study_state_path = self._resolve_study_state_path()
        self._load_study_plan()
        self._status = "正在登录"
        self._error = ""
        self._exclude_ungraded = False
        self._completed = 0
        self._total = 0
        self._api_testing = False
        self._api_status, self._api_ok, self._api_fail = (
            ("未检测", False, False) if self._has_ai_config() else ("未配置 API", False, False)
        )
        self._update = {}
        self._log_worker = threading.Thread(target=self._collect_logs, daemon=True, name="workbench-logs")
        self._log_worker.start()

    def _resolve_study_state_path(self):
        root = self._globals.get("PROJECT_ROOT")
        if root:
            return Path(root) / "study_session.json"
        return None

    def _load_study_plan(self):
        path = self._study_state_path
        if not path:
            return
        try:
            payload = json.loads(path.read_text(encoding="utf-8"))
            if not isinstance(payload, dict) or not isinstance(payload.get("segments"), list):
                return
            segments = []
            for raw in payload["segments"]:
                if not isinstance(raw, dict) or not str(raw.get("task_key") or ""):
                    continue
                try:
                    target_ms = max(1, int(raw.get("target_ms", 0) or 0))
                    elapsed_ms = max(0, min(target_ms, int(raw.get("elapsed_ms", 0) or 0)))
                except (TypeError, ValueError, OverflowError):
                    continue
                segment = {"task_key": str(raw["task_key"]),
                           "title": str(raw.get("title") or ""),
                           "target_ms": target_ms, "elapsed_ms": elapsed_ms}
                if raw.get("submit_state") in ("pending", "done", "failed", "skipped"):
                    segment["submit_state"] = raw["submit_state"]
                if raw.get("skipped"):
                    segment["skipped"] = True
                segments.append(segment)
            if segments:
                try:
                    current_index = max(0, min(len(segments), int(payload.get("current_index", 0) or 0)))
                    total_ms = max(1, int(payload.get("total_ms", 0) or 0))
                except (TypeError, ValueError, OverflowError):
                    current_index, total_ms = 0, sum(item["target_ms"] for item in segments)
                self._study_plan = {
                    "version": 1,
                    "kind": "current" if payload.get("kind") == "current" else "batch",
                    "minutes": max(1, int(payload.get("minutes", max(1, total_ms // 60_000)) or 1)),
                    "total_ms": total_ms,
                    "auto_submit": bool(payload.get("auto_submit")),
                    "mute_media": payload.get("mute_media", True) is not False,
                    "current_url": str(payload.get("current_url") or ""),
                    "current_title": str(payload.get("current_title") or ""),
                    "course_key": str(payload.get("course_key") or ""),
                    "current_index": current_index,
                    "segments": segments,
                }
                self._study_paused = True
        except (OSError, ValueError, TypeError, OverflowError):
            return

    def _persist_study_plan(self):
        path = self._study_state_path
        plan = self._study_plan
        if not path:
            return
        if not plan:
            try:
                path.unlink(missing_ok=True)
            except OSError:
                pass
            return
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            temporary = path.with_suffix(path.suffix + ".tmp")
            temporary.write_text(json.dumps(plan, ensure_ascii=False, indent=2), encoding="utf-8")
            os.replace(temporary, path)
        except OSError as exc:
            if self.logger:
                self.logger.warning("Could not save study progress: %s", exc)

    @staticmethod
    def _study_task_key(task):
        unit_key = str(task.get("_unit_id") or "")
        if not unit_key:
            unit_key = "index:" + str(task.get("_unit_idx", ""))
        return json.dumps([
            str(task.get("unit_label") or task.get("unit_name") or ""),
            unit_key,
            str(task.get("section") or task.get("l2_title") or ""),
            str(task.get("l1_title") or task.get("display") or ""),
            int(task.get("_name_occurrence", 0) or 0),
        ], ensure_ascii=False, separators=(",", ":"))

    @staticmethod
    def _study_course_key(task):
        url = str(task.get("_directory_url") or "").strip()
        match = re.search(r"/resource-detail/([^/?#]+)", url)
        if match:
            return "resource:" + match.group(1)
        match = re.search(r"[?&]courseResourceId=([^&#]+)", url)
        if match:
            return "resource:" + match.group(1)
        return url.rstrip("/")

    def _current_study_page_info(self):
        driver = self.driver or getattr(self.solver, "driver", None)
        if driver is None:
            return None
        try:
            url, title = driver.execute_script("""
                const heading = [...document.querySelectorAll(
                    'h1, h2, [class*=\"taskTypeName\"], [class*=\"task-title\"], [class*=\"taskTitle\"]')]
                    .find(node => node.getClientRects().length &&
                        (node.innerText || node.textContent || '').trim());
                return [location.href, (heading?.innerText || heading?.textContent || document.title || '').trim()];
            """)
        except Exception:
            try:
                url = driver.current_url
                title = ""
            except Exception:
                return None
        url = str(url or "").strip()
        if not url:
            return None
        marker = getattr(self.solver, "_task_page_has_marker", None)
        if callable(marker):
            try:
                found = bool(marker(""))
            except Exception:
                found = False
            player = self._globals.get("PublishPlayer")
            if not found and player is not None:
                try:
                    found = player.find_frame(driver) is not None
                except Exception:
                    pass
            if not found:
                return None
        else:
            try:
                has_marker = driver.execute_script("""
                    return !!document.querySelector(
                        '[data-question-id], [data-ipublish-question-group-type], .editor-content, '
                        + '.question-common-course-page, .layoutBody-container, .layout-reply-container, '
                        + '.question-common-abs-reply, .oral-study-sentence, .question-video-dub-pc, '
                        + '[class*=\"questions--question\"], iframe[src*=\"uexercise.unipus.cn\"]');
                """)
            except Exception:
                has_marker = False
            if not has_marker:
                return None
        return {"url": url, "title": str(title or "").strip()}

    def _current_study_url(self):
        driver = self.driver or getattr(self.solver, "driver", None)
        if driver is None:
            return ""
        try:
            return str(driver.current_url or "").strip()
        except Exception:
            try:
                return str(driver.execute_script("return location.href") or "").strip()
            except Exception:
                return ""

    @staticmethod
    def _study_format_time(milliseconds):
        seconds = max(0, int((float(milliseconds or 0) + 999) // 1000))
        hours, remainder = divmod(seconds, 3600)
        minutes, seconds = divmod(remainder, 60)
        return f"{hours:d}:{minutes:02d}:{seconds:02d}" if hours else f"{minutes:d}:{seconds:02d}"

    def _has_ai_config(self):
        config = getattr(self.bot, "config", None)
        base = str(getattr(config, "base_url", "") or "").strip()
        key = str(getattr(config, "api_key", "") or "").strip()
        model = str(getattr(config, "model", "") or "").strip()
        return bool(base and key and model)

    def check_for_update(self):
        """启动时后台检查新版本，只提示不自动更新；失败或关闭时静默。"""
        config = getattr(self.bot, "config", None)
        enabled = bool(getattr(config, "update_check", True))
        current = str(self._globals.get("APP_VERSION", "") or "")
        return start_update_check(current, enabled=enabled, logger=self.logger,
                                  on_result=self._set_update_result)

    def _set_update_result(self, result):
        with self._lock:
            self._update = {"available": True,
                            "latestVersion": str(result.get("version", "")),
                            "updateUrl": str(result.get("url", ""))}

    def test_api(self):
        with self._lock:
            if self._closed.is_set():
                return {"ok": False, "error": "工作台已关闭。"}
            if self._api_testing:
                return {"ok": False, "error": "正在检测接口，请稍候。"}
            if not self._has_ai_config():
                self._api_status, self._api_ok, self._api_fail = "未配置 API", False, False
                self._add_log("模型接口检测：未配置 API，跳过检测。", "info")
                return {"ok": True}
            self._api_testing = True
            self._api_status, self._api_ok, self._api_fail = "检测中…", False, False
            threading.Thread(target=self._probe_api, daemon=True, name="workbench-api").start()
        return {"ok": True}

    def _api_request(self, config):
        """chat 探活：首次发 `max_tokens=1`，新版模型不支持该字段名时改用
        `max_completion_tokens=16` 重试一次。"""
        base = str(getattr(config, "base_url", "") or "").rstrip("/")
        started = time.monotonic()
        for field, tokens in (("max_tokens", 1), ("max_completion_tokens", 16)):
            payload = json.dumps({
                "model": getattr(config, "model", "") or "",
                "messages": [{"role": "user", "content": "ping"}],
                field: tokens,
            }).encode("utf-8")
            request = urllib.request.Request(
                base + "/chat/completions", data=payload, method="POST",
                headers={"Content-Type": "application/json",
                         "Authorization": "Bearer " + str(getattr(config, "api_key", "") or "")})
            try:
                with urllib.request.urlopen(request, timeout=15) as response:
                    response.read(64)
                return (time.monotonic() - started) * 1000
            except urllib.error.HTTPError as exc:
                if (field == "max_tokens" and int(getattr(exc, "code", 0) or 0) == 400
                        and rejects_max_tokens_field(api_error_body(exc))):
                    continue
                raise

    def _probe_api(self):
        try:
            config = getattr(self.bot, "config", None)
            if not self._has_ai_config():
                status, ok, fail = "未配置 API", False, False
            else:
                probe = getattr(self, "_api_request", None)
                try:
                    elapsed = probe(config) if probe else 0
                    status, ok, fail = "接口正常 · %.1f s" % (elapsed / 1000), True, False
                except urllib.error.HTTPError as exc:
                    code = int(getattr(exc, "code", 0) or 0)
                    body = api_error_body(exc)
                    summary = api_error_summary(body)
                    if is_region_blocked_error(code, body):
                        status = "当前网络/代理地区不受支持 · %d" % code
                    elif code in (401, 403):
                        status = "API Key 无效 · %d" % code
                    elif summary:
                        status = "接口异常 · %d：%s" % (code, summary)
                    else:
                        status = "接口异常 · %d" % code
                    ok, fail = False, True
                except Exception as exc:  # noqa: BLE001
                    status, ok, fail = "接口连不上 · %s" % type(exc).__name__, False, True
            with self._lock:
                self._api_status, self._api_ok, self._api_fail = status, ok, fail
                self._add_log("模型接口检测：%s" % status, "success" if ok else "warning" if fail else "info")
        finally:
            with self._lock:
                self._api_testing = False

    @staticmethod
    def after(ms, callback):
        if ms:
            timer = threading.Timer(ms / 1000, callback)
            timer.daemon = True
            timer.start()
        else:
            callback()

    def enable_scan_button(self):
        with self._lock:
            if self._closed.is_set():
                return
            self._ready = True
            self._status = "就绪"
        self._add_log("账号登录成功，等待扫描课程。", "success")

    def _redact(self, message):
        config = getattr(self.bot, "config", None)
        for name in ("password", "api_key", "token_full", "username"):
            secret = str(getattr(config, name, "") or "")
            if secret:
                message = str(message).replace(secret, "••••")
        return str(message)

    def _add_log(self, message, level="info"):
        message = self._redact(message)
        with self._lock:
            self._log_id += 1
            self._logs.append({"id": self._log_id, "time": datetime.now().strftime("%H:%M:%S"),
                               "message": str(message), "level": level})
            self._logs = self._logs[-500:]

    def _collect_logs(self):
        while not self._closed.is_set():
            try:
                message = str(self.gui_log_queue.get(timeout=.5)).strip()
            except queue.Empty:
                continue
            if not message or set(message) <= {"=", "*", "-", " "}:
                continue
            self._add_log(message, log_level(message))

    def snapshot(self):
        with self._lock:
            tasks = [{"id": t["id"], "title": t.get("l1_title") or t.get("display", ""),
                      "unit": t.get("unit_label") or "当前单元", "unitName": t.get("unit_name", ""),
                      "section": t.get("section") or t.get("l2_title") or "课程任务",
                      "required": bool(t.get("is_compulsory")),
                      "scored": t.get("is_scored"), "score": t.get("score"),
                      "score_abnormal": bool(t.get("score_abnormal")),
                      "progress": t.get("progress"), "status": t.get("status", "unknown"),
                      "statusText": t.get("status_text", ""),
                      "uploadNotes": list(t.get("upload_notes") or []),
                      "leaves": (t.get("_leaf_summary") or {}).get("leaves") or [],
                      "leafSummary": {k: v for k, v in (t.get("_leaf_summary") or {}).items()
                                      if k != "leaves"},
                      "selected": t["id"] in self._selected} for t in self._tasks]
            config = getattr(self.bot, "config", SimpleNamespace(username="", model=""))
            username = str(getattr(config, "username", ""))
            account = f"{username[:3]}••••{username[-4:]}" if len(username) > 7 else "已连接账号" if username else "未连接账号"
            return copy.deepcopy({
                "version": str(self._globals.get("APP_VERSION", "") or ""),
                "updateAvailable": bool(self._update.get("available")),
                "latestVersion": self._update.get("latestVersion", ""),
                "updateUrl": self._update.get("updateUrl", ""),
                "ready": self._ready, "busy": self._operation is not None, "operation": self._operation,
                "status": self._status, "error": self._error,
                "excludeUngraded": self._exclude_ungraded, "debug": bool(self._globals.get("DEBUG_MODE")),
                "tasks": tasks, "logs": self._logs, "account": account,
                "model": getattr(config, "model", "") or "未配置",
                "apiConfigured": self._has_ai_config(),
                "apiTesting": self._api_testing,
                "apiStatus": self._api_status, "apiOk": self._api_ok, "apiFail": self._api_fail,
                "progress": {"completed": self._completed, "total": self._total},
                "study": self._study_snapshot(),
            })

    def _study_snapshot(self):
        plan = self._study_plan
        if not isinstance(plan, dict):
            return {"available": False, "running": False, "paused": False,
                    "submitting": False, "autoSubmit": False, "muteMedia": True,
                    "canResume": False, "pendingSubmit": False, "current": 0,
                    "segments": 0, "elapsedMs": 0, "totalMs": 0, "remainingMs": 0,
                    "elapsedText": "0:00", "totalText": "0:00", "remainingText": "0:00",
                    "taskTitle": "", "warning": ""}
        segments = plan.get("segments") or []
        index = max(0, min(int(plan.get("current_index", 0) or 0), len(segments)))
        segment = segments[index] if index < len(segments) else {}
        elapsed = sum(int(item.get("elapsed_ms", 0) or 0) for item in segments)
        total = int(plan.get("total_ms", 0) or 0)
        task_by_key = {self._study_task_key(task): task for task in self._tasks}
        task = task_by_key.get(segment.get("task_key") or "")
        remaining = max(0, int(segment.get("target_ms", 0) or 0)
                        - int(segment.get("elapsed_ms", 0) or 0))
        pending_keys = [item.get("task_key") for item in segments[index:]]
        if plan.get("kind") == "current":
            can_resume = bool(self._ready)
        else:
            course_matches = (not plan.get("course_key") or any(
                self._study_course_key(candidate) == plan.get("course_key")
                for candidate in self._tasks))
            can_resume = bool(self._ready and course_matches and pending_keys
                              and all(key in task_by_key for key in pending_keys))
        pending_submit = bool(segment.get("submit_state") == "pending")
        return {
            "available": bool(segments) and index < len(segments),
            "running": self._operation in ("study", "study_resume"),
            "paused": bool(self._study_paused),
            "submitting": bool(self._study_submitting),
            "autoSubmit": bool(plan.get("auto_submit")),
            "muteMedia": bool(plan.get("mute_media", True)),
            "canResume": can_resume and not self._operation,
            "pendingSubmit": pending_submit,
            "current": index,
            "segments": len(segments),
            "elapsedMs": elapsed,
            "totalMs": total,
            "remainingMs": remaining,
            "elapsedText": self._study_format_time(elapsed),
            "totalText": self._study_format_time(total),
            "remainingText": self._study_format_time(remaining),
            "taskTitle": str((task or {}).get("l1_title") or segment.get("title")
                             or plan.get("current_title") or ""),
            "warning": str(plan.get("warning") or ""),
        }

    def set_selection(self, ids, selected):
        with self._lock:
            if self._operation:
                return {"ok": False, "error": "请先停止当前操作，再调整任务。"}
            valid = {t["id"] for t in self._tasks
                     if not selected or selectable_task(t, self._exclude_ungraded)}
            if not isinstance(ids, list) or not all(isinstance(item, str) for item in ids):
                return {"ok": False, "error": "任务选择无效。"}
            chosen = set(ids) & valid
            self._selected.update(chosen) if selected else self._selected.difference_update(chosen)
            return {"ok": True}

    def select_tasks(self, mode, ids):
        if mode not in ("all", "required", "pending", "none") or not isinstance(ids, list):
            return {"ok": False, "error": "选择方式无效。"}
        with self._lock:
            if self._operation:
                return {"ok": False, "error": "当前操作进行中。"}
            scope = {item for item in ids if isinstance(item, str)}
            self._selected.difference_update(scope)
            if mode != "none":
                self._selected.update(t["id"] for t in self._tasks if t["id"] in scope
                                      and selectable_task(t, self._exclude_ungraded)
                                      and (mode == "all" or t.get("is_compulsory"))
                                      and (mode != "pending" or t.get("status") != "done"))
            return {"ok": True}

    def set_exclude_ungraded(self, enabled):
        with self._lock:
            if self._operation:
                return {"ok": False, "error": "当前操作进行中。"}
            self._exclude_ungraded = bool(enabled)
            if enabled:
                self._selected.difference_update(t["id"] for t in self._tasks if t.get("is_scored") is False)
        return {"ok": True}

    def start_action(self, action):
        if action not in ("scan", "scan_unit", "run", "quick", "study", "study_resume"):
            return {"ok": False, "error": "无法识别此操作。"}
        with self._lock:
            if self._closed.is_set() or not self._ready or self._operation:
                return {"ok": False, "error": "请等待登录或当前操作完成。"}
            if action == "run" and not self._selected:
                return {"ok": False, "error": "请先选择至少一项任务。"}
            if action.startswith("study") and (not self._study_plan or not self._study_plan.get("segments")):
                return {"ok": False, "error": "请先设置学习时长并选择任务。"}
            if action == "study_resume" and int(self._study_plan.get("current_index", 0) or 0) >= len(
                    self._study_plan.get("segments", [])):
                return {"ok": False, "error": "学习时长计划已经完成，请清除后创建新计划。"}
            self._operation = "study" if action.startswith("study") else action
            self._error = ""
            self._completed = 0
            self._total = len(self._selected) if action == "run" else (
                len(self._study_plan.get("segments", [])) if action.startswith("study") else 0)
            self._stop_requested.clear()
            if action.startswith("study"):
                self._study_skip_requested.clear()
                self._study_paused = False
                self._study_submitting = False
            if self.solver:
                self.solver.clear_stop()
            self._status = "正在扫描" if action.startswith("scan") else (
                "正在学习" if action.startswith("study") else "正在处理")
            self._worker = threading.Thread(target=self._run_operation, args=(action,),
                                            daemon=True, name="course-operation")
            self._worker.start()
        return {"ok": True}

    def _run_operation(self, action):
        try:
            if action.startswith("scan"):
                tasks = self.scan_tasks(current_unit_only=action == "scan_unit")
                stopped = self._stop_requested.is_set() or (self.solver is not None and self.solver._should_stop())
                if not tasks and not stopped:
                    raise RuntimeError("没有找到课程任务。请先在浏览器中打开课程目录，再重新扫描。")
                if tasks:
                    with self._lock:
                        for index, task in enumerate(tasks):
                            task["id"] = f"task-{index}"
                        self._tasks = tasks
                        self._selected = {t["id"] for t in tasks if t.get("is_compulsory")
                                          and t.get("status") != "done" and selectable_task(t, self._exclude_ungraded)}
                    self._add_log(f"扫描完成，共发现 {len(tasks)} 项任务。", "success")
                else:
                    self._add_log("扫描已停止。", "warning")
            elif action.startswith("study"):
                self._run_study_plan()
            else:
                if action == "run":
                    with self._lock:
                        selected = [t for t in self._tasks if t["id"] in self._selected]
                    self.solver.process_selected_tabs(
                        selected, on_task_done=self._task_done, on_task_skipped=self._task_skipped,
                        on_task_unconfirmed=self._task_unconfirmed)
                else:
                    self.solver.processed_hashes.clear()
                    if not self.solver.solve_current_page() and not self.solver._should_stop():
                        raise RuntimeError("当前页面未处理完成，请查看运行日志。")
            with self._lock:
                stopped = self._stop_requested.is_set() or (self.solver is not None and self.solver._should_stop())
                self._status = "已停止" if stopped else "就绪"
                if action.startswith("study"):
                    self._study_paused = bool(stopped and self._study_plan)
                    if not stopped and self._study_plan and int(
                            self._study_plan.get("current_index", 0) or 0) >= len(
                                self._study_plan.get("segments", [])):
                        self._study_plan = None
                    self._study_submitting = False
                    self._persist_study_plan()
        except Exception as exc:
            if self._closed.is_set():
                return
            self._add_log(str(exc), "error")
            with self._lock:
                self._status = "需要检查"
                self._error = self._redact(exc)[:250]
                if action.startswith("study") and self._study_plan:
                    self._study_paused = True
                    self._study_submitting = False
                    self._persist_study_plan()
            if self.logger:
                self.logger.error("Workbench operation failed", exc_info=True)
        finally:
            with self._lock:
                self._operation = None

    def create_study_plan(self, minutes, auto_submit=False, mute_media=True):
        try:
            minutes = int(minutes)
        except (TypeError, ValueError):
            return {"ok": False, "error": "请输入有效的学习时长。"}
        if not 1 <= minutes <= 24 * 60:
            return {"ok": False, "error": "学习时长需在 1–1440 分钟之间。"}
        with self._lock:
            if self._closed.is_set() or not self._ready or self._operation:
                return {"ok": False, "error": "请等待登录或当前操作完成。"}
            if self._study_plan and int(self._study_plan.get("current_index", 0) or 0) < len(
                    self._study_plan.get("segments", [])):
                return {"ok": False, "error": "已有学习时长进度，请先继续上次或清除进度。"}
            chosen = [task for task in self._tasks if task["id"] in self._selected]
            if not chosen:
                return {"ok": False, "error": "请先选择至少一项任务。"}
            required = [task for task in chosen
                        if task.get("is_compulsory", task.get("required", True)) is not False]
            skipped_elective_count = len(chosen) - len(required)
            all_elective = not required
            if required:
                chosen = required
            course_keys = {self._study_course_key(task) for task in chosen}
            course_keys.discard("")
            if len(course_keys) > 1:
                return {"ok": False, "error": "所选任务来自不同课程，请只选择同一课程的任务。"}
            total_ms = minutes * 60_000
            minimum = 45_000
            maximum = 12 * 60_000
            unique = []
            for task in chosen:
                key = self._study_task_key(task)
                if key not in unique:
                    unique.append(key)
            if len(unique) > 1 and total_ms >= minimum and total_ms // len(unique) < minimum:
                count = max(1, min(len(unique), total_ms // minimum))
                chosen_keys = [unique[min(len(unique) - 1, (i * len(unique)) // count)]
                               for i in range(count)]
            elif len(unique) > 1 and total_ms < minimum:
                chosen_keys = [unique[0]]
            else:
                chosen_keys = list(unique)
            rounds = 1
            if chosen_keys and total_ms / len(chosen_keys) > maximum:
                rounds = min((total_ms + len(chosen_keys) * maximum - 1)
                             // (len(chosen_keys) * maximum), max(1, 200 // len(chosen_keys)))
            order = chosen_keys * max(1, rounds)
            if len(order) > 200:
                order = order[:200]
            weights = [max(0.2, 1 + random.uniform(-0.18, 0.18)) for _ in order]
            weight_sum = sum(weights) or 1
            targets = [max(1, round(total_ms * weight / weight_sum)) for weight in weights]
            targets[-1] = max(1, targets[-1] + total_ms - sum(targets))
            drift = total_ms - sum(targets)
            if drift and len(targets) > 1:
                targets[0] = max(1, targets[0] + drift)
            self._study_plan = {
                "version": 1, "minutes": minutes, "total_ms": total_ms,
                "auto_submit": bool(auto_submit), "mute_media": bool(mute_media),
                "skipped_elective_count": skipped_elective_count,
                "all_elective": all_elective,
                "warning": ("所选任务均为非必修，平台可能不计入学习时长。"
                            if all_elective else
                            (f"学习时长模式已跳过 {skipped_elective_count} 项非必修任务。"
                             if skipped_elective_count else "")),
                "course_key": next(iter(course_keys), ""),
                "current_index": 0,
                "segments": [{"task_key": key, "title": next(
                    (task.get("l1_title") or task.get("display", "") for task in chosen
                     if self._study_task_key(task) == key), ""),
                    "target_ms": int(target), "elapsed_ms": 0}
                    for key, target in zip(order, targets)],
            }
            self._study_paused = True
            self._persist_study_plan()
        return self.start_action("study")

    def create_current_study_plan(self, minutes, auto_submit=False, mute_media=True):
        try:
            minutes = int(minutes)
        except (TypeError, ValueError):
            return {"ok": False, "error": "请输入有效的学习时长。"}
        if not 1 <= minutes <= 24 * 60:
            return {"ok": False, "error": "学习时长需在 1–1440 分钟之间。"}
        with self._lock:
            if self._closed.is_set() or not self._ready or self._operation:
                return {"ok": False, "error": "请等待登录或当前操作完成。"}
            if self._study_plan and int(self._study_plan.get("current_index", 0) or 0) < len(
                    self._study_plan.get("segments", [])):
                return {"ok": False, "error": "已有学习时长进度，请先继续上次或清除进度。"}
            page = self._current_study_page_info()
            if not page:
                return {"ok": False, "error": "请先在浏览器中打开一个已加载的课程题目页。"}
            total_ms = minutes * 60_000
            title = page["title"] or "当前页面"
            self._study_plan = {
                "version": 1, "kind": "current", "minutes": minutes,
                "total_ms": total_ms, "auto_submit": bool(auto_submit),
                "mute_media": bool(mute_media), "current_url": page["url"],
                "current_title": title, "current_index": 0,
                "segments": [{"task_key": "__current_page__", "title": title,
                              "target_ms": total_ms, "elapsed_ms": 0}],
            }
            self._study_paused = True
            self._persist_study_plan()
        return self.start_action("study")

    def resume_study(self):
        with self._lock:
            if not self._study_plan or not self._study_plan.get("segments"):
                return {"ok": False, "error": "没有可以继续的学习时长进度。"}
            if self._study_plan.get("kind") == "current":
                page = self._current_study_page_info()
                if not page or page.get("url") != self._study_plan.get("current_url"):
                    return {"ok": False, "error": "请切回开始计时的题目页，再继续学习时长。"}
        return self.start_action("study_resume")

    def pause_study(self, paused):
        with self._lock:
            if self._operation != "study" or not self._study_plan:
                return {"ok": False, "error": "当前没有正在运行的学习时长。"}
            if paused and self._study_submitting:
                return {"ok": False, "error": "正在作答提交，暂时不能暂停计时。"}
            self._study_paused = bool(paused)
            self._persist_study_plan()
        self._add_log("学习时长已暂停。" if paused else "学习时长已继续。",
                      "warning" if paused else "info")
        return {"ok": True}

    def skip_study_segment(self):
        with self._lock:
            if self._operation != "study" or not self._study_plan:
                return {"ok": False, "error": "当前没有正在运行的学习时长。"}
            if self._study_submitting:
                return {"ok": False, "error": "正在作答提交，暂时不能跳过。"}
            self._study_skip_requested.set()
        return {"ok": True}

    def clear_study_plan(self):
        with self._lock:
            if self._operation in ("study", "study_resume"):
                return {"ok": False, "error": "请先停止当前学习时长，再清除进度。"}
            if not self._study_plan:
                return {"ok": True}
            self._study_plan = None
            self._study_paused = False
            self._study_submitting = False
            self._persist_study_plan()
        self._add_log("已清除学习时长进度。", "info")
        return {"ok": True}

    def _wait_study_page_ready(self, timeout=45.0):
        driver = self.driver or getattr(self.solver, "driver", None)
        if driver is None:
            raise RuntimeError("学习时长需要课程浏览器已连接。")
        deadline = time.monotonic() + max(1.0, float(timeout))
        probe = """
            const visible = el => !!el && !!el.getClientRects().length &&
                getComputedStyle(el).visibility !== 'hidden';
            if (!document.body || document.readyState === 'loading') return false;
            if (document.querySelector('[class*="unitTabScrollContainer"]')) return false;
            const selectors = [
                '.layoutBody-container', '.question-common-abs-question-container',
                '.question-abs-question', '.question-common-course-page',
                '.oral-study-sentence', '.p-oral-personal-state',
                '[class*="question-container"]', '[class*="playerContent"]',
                'video', 'audio'
            ];
            return selectors.some(selector => [...document.querySelectorAll(selector)].some(visible)) ||
                (document.body.innerText || '').trim().length > 80;
        """
        while time.monotonic() < deadline:
            if self._stop_requested.is_set():
                return False
            if self._study_skip_requested.is_set():
                return False
            try:
                if driver.execute_script(probe):
                    return True
            except Exception:
                pass
            if self._stop_requested.wait(0.25):
                return False
        raise RuntimeError("题目页面未就绪，学习时长已暂停并保留进度。")

    def _set_study_media_muted(self, muted):
        driver = self.driver or getattr(self.solver, "driver", None)
        if driver is None:
            return False
        script = r"""
            const enable = !!arguments[0];
            const visited = new Set();
            const applyDocument = doc => {
                if (!doc || visited.has(doc)) return;
                visited.add(doc);
                const win = doc.defaultView;
                if (!win) return;
                let state = win.__unipusStudyMediaMute;
                if (enable) {
                    if (!state) {
                        const touched = new Set();
                        const silence = node => {
                            if (!node || !node.matches || !node.matches('audio,video')) return;
                            if (!touched.has(node)) {
                                touched.add(node);
                                node.__unipusStudyAudioState = {muted: node.muted, volume: node.volume};
                            }
                            node.muted = true;
                        };
                        const observer = new MutationObserver(records => {
                            for (const record of records) for (const node of record.addedNodes) {
                                if (node.nodeType !== 1) continue;
                                silence(node);
                                node.querySelectorAll?.('audio,video').forEach(silence);
                            }
                        });
                        observer.observe(doc.documentElement || doc, {childList: true, subtree: true});
                        state = {observer, touched};
                        win.__unipusStudyMediaMute = state;
                    }
                    doc.querySelectorAll('audio,video').forEach(node => {
                        if (!state.touched.has(node)) {
                            state.touched.add(node);
                            node.__unipusStudyAudioState = {muted: node.muted, volume: node.volume};
                        }
                        node.muted = true;
                    });
                } else if (state) {
                    state.observer.disconnect();
                    for (const node of state.touched) {
                        try {
                            const previous = node.__unipusStudyAudioState;
                            if (previous) {
                                node.muted = previous.muted;
                                node.volume = previous.volume;
                                delete node.__unipusStudyAudioState;
                            }
                        } catch (_) {}
                    }
                    delete win.__unipusStudyMediaMute;
                }
                for (const frame of doc.querySelectorAll('iframe')) {
                    try { if (frame.contentDocument) applyDocument(frame.contentDocument); } catch (_) {}
                }
            };
            applyDocument(document);
            return true;
        """
        try:
            return bool(driver.execute_script(script, bool(muted)))
        except Exception:
            return False

    def _study_resume_media(self, mute_media=True):
        driver = self.driver or getattr(self.solver, "driver", None)
        if driver is None:
            return
        try:
            driver.execute_script(r"""
                const mute = !!arguments[0], visited = new Set();
                const resumeFirst = doc => {
                    if (!doc || visited.has(doc)) return;
                    visited.add(doc);
                    for (const media of doc.querySelectorAll('video, audio')) {
                        const isAudio = media.tagName === 'AUDIO';
                        const playableAudio = isAudio && Boolean(
                            media.currentSrc || media.src || media.querySelector('source[src]'));
                        if (!playableAudio && !media.getClientRects().length) continue;
                        if (mute) media.muted = true;
                        if (media.paused) {
                            try { const result = media.play(); if (result?.catch) result.catch(() => {}); }
                            catch (_) {}
                        }
                        break;
                    }
                    for (const frame of doc.querySelectorAll('iframe')) {
                        try { if (frame.contentDocument) resumeFirst(frame.contentDocument); } catch (_) {}
                    }
                };
                resumeFirst(document);
            """, bool(mute_media))
        except Exception:
            pass

    def _study_keep_alive(self):
        driver = self.driver or getattr(self.solver, "driver", None)
        if driver is None:
            return
        try:
            driver.execute_script("""
                const x = Math.max(1, Math.min(innerWidth - 2, innerWidth / 2));
                const y = Math.max(1, Math.min(innerHeight - 2, innerHeight / 2));
                const target = document.elementFromPoint(x, y) || document;
                target.dispatchEvent(new MouseEvent('mousemove', {
                    bubbles: true, clientX: x, clientY: y, view: window
                }));
                const before = window.scrollY;
                if (document.documentElement.scrollHeight > innerHeight + 2) {
                    window.scrollBy(0, 1);
                    window.scrollTo(0, before);
                }
            """)
        except Exception:
            pass

    def _redistribute_study_time(self, segment_index, segment):
        plan = self._study_plan
        if not plan:
            return 0
        segments = plan.get("segments") or []
        elapsed = max(0, min(int(segment.get("target_ms", 0) or 0),
                             int(segment.get("elapsed_ms", 0) or 0)))
        unspent = max(0, int(segment.get("target_ms", 0) or 0) - elapsed)
        segment["skipped"] = True
        segment["target_ms"] = elapsed
        remaining = segments[segment_index + 1:]
        if remaining and unspent:
            weights = [max(1, int(item.get("target_ms", 0) or 0)
                           - int(item.get("elapsed_ms", 0) or 0)) for item in remaining]
            weight_sum = sum(weights) or len(remaining)
            assigned = 0
            for item, weight in zip(remaining[:-1], weights[:-1]):
                addition = round(unspent * weight / weight_sum)
                item["target_ms"] = int(item.get("target_ms", 0) or 0) + addition
                assigned += addition
            last = remaining[-1]
            last["target_ms"] = int(last.get("target_ms", 0) or 0) + unspent - assigned
        elif unspent:
            plan["total_ms"] = max(1, int(plan.get("total_ms", 0) or 0) - unspent)
        plan["current_index"] = min(segment_index + 1, len(segments))
        self._completed = plan["current_index"]
        self._study_submitting = False
        self._persist_study_plan()
        return unspent

    def _run_study_plan(self):
        with self._lock:
            plan = self._study_plan
            if not plan:
                raise RuntimeError("学习时长进度已丢失。")
            segments = plan["segments"]
            index = max(0, int(plan.get("current_index", 0) or 0))
            if index >= len(segments):
                return
            current_page_plan = plan.get("kind") == "current"
            if current_page_plan:
                current_url = str(plan.get("current_url") or "")
                page = self._current_study_page_info()
                if not page or page.get("url") != current_url:
                    self._study_paused = True
                    self._persist_study_plan()
                    raise RuntimeError("当前页面与学习时长进度不一致，请切回原题页后继续。")
                self._total = 1
                self._completed = index
                self._persist_study_plan()
            else:
                available = list(self._tasks)
                by_key = {self._study_task_key(task): task for task in available}
                expected_course = str(plan.get("course_key") or "")
                available_courses = {self._study_course_key(task) for task in available}
                available_courses.discard("")
                if expected_course and expected_course not in available_courses:
                    self._study_paused = True
                    self._persist_study_plan()
                    raise RuntimeError("当前扫描的课程与学习时长进度不一致，请切回原课程并重新扫描。")
                missing = [item.get("title") or item.get("task_key", "")
                           for item in segments[index:] if item.get("task_key") not in by_key]
                if missing:
                    self._study_paused = True
                    self._persist_study_plan()
                    raise RuntimeError("学习时长进度中的课程任务未找到，请重新扫描课程目录后继续。")
                self._total = len(segments)
                self._completed = index
                self._persist_study_plan()
        if current_page_plan:
            self._run_current_study_segment(plan, segments[index], index)
            return
        if not self.solver:
            raise RuntimeError("学习时长需要课程浏览器已连接。")

        keep_alive_at = time.monotonic() + random.uniform(45.0, 90.0)
        for segment_index in range(index, len(segments)):
            if self._stop_requested.is_set():
                break
            with self._lock:
                plan = self._study_plan
                if not plan or segment_index >= len(plan["segments"]):
                    return
                segment = plan["segments"][segment_index]
                task = by_key.get(segment.get("task_key"))
                if task is None:
                    self._study_paused = True
                    raise RuntimeError("学习时长进度中的课程任务未找到，请重新扫描课程目录后继续。")
                auto_submit = bool(plan.get("auto_submit"))

            opened = False
            timer_completed = False
            skipped_by_user = False
            task_submitted = False
            task_skipped = False
            task_unconfirmed = False

            def segment_opened(_task, _position, _total):
                nonlocal opened, timer_completed, skipped_by_user, keep_alive_at
                if not self._wait_study_page_ready():
                    if self._stop_requested.is_set():
                        return False
                    if self._study_skip_requested.is_set():
                        self._study_skip_requested.clear()
                        skipped_by_user = True
                        with self._lock:
                            self._redistribute_study_time(segment_index, segment)
                        self._add_log("已跳过当前学习时长分段，剩余时长已重新分配。", "warning")
                        return False
                    raise RuntimeError("题目页面未就绪，学习时长已暂停并保留进度。")
                opened = True
                if plan.get("mute_media", True):
                    self._set_study_media_muted(True)
                self._study_resume_media(plan.get("mute_media", True))
                with self._lock:
                    if self._study_plan is None:
                        return False
                    self._study_plan["current_index"] = segment_index
                    target_ms = max(1, int(segment.get("target_ms", 0) or 0))
                    elapsed_ms = min(target_ms, max(0, int(segment.get("elapsed_ms", 0) or 0)))
                    pending_submit = auto_submit and segment.get("submit_state") == "pending"
                    self._status = "学习中" + (" · 正在提交" if pending_submit else "")
                    self._study_submitting = pending_submit
                    self._persist_study_plan()
                if pending_submit:
                    timer_completed = True
                    self._add_log("恢复挂满后的待提交任务，跳过重复计时。", "info")
                    return True
                last = time.monotonic()
                last_persist = last
                while not self._stop_requested.is_set():
                    if self._study_skip_requested.is_set():
                        self._study_skip_requested.clear()
                        skipped_by_user = True
                        with self._lock:
                            remaining_ms = self._redistribute_study_time(segment_index, segment)
                        self._add_log(
                            "已跳过当前学习时长分段，剩余 "
                            + self._study_format_time(remaining_ms) + " 已重新分配。", "warning")
                        return False
                    with self._lock:
                        paused = self._study_paused
                    if paused:
                        last = time.monotonic()
                        if self._stop_requested.wait(0.25):
                            break
                        continue
                    if elapsed_ms >= target_ms:
                        break
                    now = time.monotonic()
                    delta_ms = max(0, int((now - last) * 1000))
                    if delta_ms > 30_000:
                        self._add_log("检测到页面或系统暂停，已跳过挂起时段。", "warning")
                        delta_ms = 0
                    elapsed_ms = min(target_ms, elapsed_ms + delta_ms)
                    last = now
                    if now >= keep_alive_at:
                        self._study_keep_alive()
                        keep_alive_at = now + random.uniform(45.0, 90.0)
                    with self._lock:
                        segment["elapsed_ms"] = elapsed_ms
                        self._study_plan["current_index"] = segment_index
                        self._status = ("学习中 " + self._study_format_time(elapsed_ms) + " / "
                                        + self._study_format_time(target_ms))
                        if now - last_persist >= 5 or elapsed_ms >= target_ms:
                            self._persist_study_plan()
                            last_persist = now
                    if self._stop_requested.wait(0.25):
                        break
                if self._stop_requested.is_set():
                    with self._lock:
                        self._study_paused = True
                        segment["elapsed_ms"] = elapsed_ms
                        self._persist_study_plan()
                    return False
                with self._lock:
                    segment["elapsed_ms"] = target_ms
                    if auto_submit:
                        segment["submit_state"] = "pending"
                    else:
                        self._study_plan["current_index"] = segment_index + 1
                        self._completed = segment_index + 1
                    self._study_submitting = auto_submit
                    self._status = "学习时长完成" + (" · 正在作答提交" if auto_submit else "")
                    self._persist_study_plan()
                timer_completed = True
                self._add_log("已达到本段学习时长" + ("，开始作答并提交。" if auto_submit else "。"))
                return auto_submit

            def on_task_done(completed_task):
                nonlocal task_submitted
                task_submitted = True
                self._task_done(completed_task)

            def on_task_skipped(skipped_task):
                nonlocal task_skipped
                task_skipped = True
                self._task_skipped(skipped_task)

            def on_task_unconfirmed(unconfirmed_task):
                nonlocal task_unconfirmed
                task_unconfirmed = True
                self._task_unconfirmed(unconfirmed_task)

            try:
                self.solver.process_selected_tabs(
                    [task], on_task_done=on_task_done, on_task_skipped=on_task_skipped,
                    on_task_unconfirmed=on_task_unconfirmed, on_task_open=segment_opened,
                    study_submit=auto_submit)
            finally:
                if plan.get("mute_media", True):
                    self._set_study_media_muted(False)
            if self._stop_requested.is_set():
                with self._lock:
                    self._study_paused = bool(self._study_plan)
                    self._study_submitting = False
                    self._persist_study_plan()
                return
            if skipped_by_user:
                continue
            if not opened or not timer_completed:
                raise RuntimeError("题目未能进入学习时长阶段，已暂停并保留进度。")
            if not auto_submit:
                continue
            if task_skipped:
                with self._lock:
                    segment["submit_state"] = "skipped"
                    self._study_plan["current_index"] = segment_index + 1
                    self._completed = segment_index + 1
                    self._study_submitting = False
                    self._persist_study_plan()
                continue
            if task_unconfirmed:
                with self._lock:
                    segment["submit_state"] = "pending"
                    self._study_paused = True
                    self._study_submitting = False
                    self._persist_study_plan()
                raise RuntimeError("平台尚未确认本题提交完成，学习时长已暂停，可继续上次进度。")
            if not task_submitted:
                rate_code = getattr(self.solver, "_last_tab_outcome", "") == "rate_limited"
                with self._lock:
                    segment["submit_state"] = "pending"
                    self._study_paused = True
                    self._study_submitting = False
                    self._persist_study_plan()
                if rate_code:
                    raise RuntimeError("平台限制提交频率，学习时长已暂停并保留当前任务，请稍后继续。")
                raise RuntimeError("本题作答或提交未确认，学习时长已暂停并保留当前任务。")
            with self._lock:
                segment["submit_state"] = "done"
                self._study_plan["current_index"] = segment_index + 1
                self._completed = segment_index + 1
                self._study_submitting = False
                self._persist_study_plan()

    def _run_current_study_segment(self, plan, segment, segment_index):
        if not self.solver:
            raise RuntimeError("学习时长需要课程浏览器已连接。")
        if not self._wait_study_page_ready():
            if self._stop_requested.is_set():
                return
            raise RuntimeError("当前题目页尚未就绪，学习时长已暂停并保留进度。")
        page = self._current_study_page_info()
        if not page or page.get("url") != plan.get("current_url"):
            raise RuntimeError("当前页面与学习时长进度不一致，请切回原题页后继续。")
        if plan.get("mute_media", True):
            self._set_study_media_muted(True)
        self._study_resume_media(plan.get("mute_media", True))
        target_ms = max(1, int(segment.get("target_ms", 0) or 0))
        elapsed_ms = min(target_ms, max(0, int(segment.get("elapsed_ms", 0) or 0)))
        auto_submit = bool(plan.get("auto_submit"))
        pending_submit = auto_submit and segment.get("submit_state") == "pending"
        with self._lock:
            self._study_submitting = pending_submit
            self._study_plan["current_index"] = segment_index
            self._persist_study_plan()
        try:
            if not pending_submit:
                last = time.monotonic()
                last_persist = last
                keep_alive_at = last + random.uniform(45.0, 90.0)
                while elapsed_ms < target_ms and not self._stop_requested.is_set():
                    if self._study_skip_requested.is_set():
                        self._study_skip_requested.clear()
                        with self._lock:
                            self._redistribute_study_time(segment_index, segment)
                        self._add_log("已跳过当前页面，剩余学习时长已调整。", "warning")
                        return
                    if self._current_study_url() != plan.get("current_url"):
                        raise RuntimeError("当前题目页已变化，学习时长已暂停并保留进度。")
                    with self._lock:
                        paused = self._study_paused
                    now = time.monotonic()
                    if paused:
                        last = now
                    else:
                        delta_ms = max(0, int((now - last) * 1000))
                        if delta_ms > 30_000:
                            self._add_log("检测到页面或系统暂停，已跳过挂起时段。", "warning")
                            delta_ms = 0
                        elapsed_ms = min(target_ms, elapsed_ms + delta_ms)
                        if now >= keep_alive_at:
                            self._study_keep_alive()
                            keep_alive_at = now + random.uniform(45.0, 90.0)
                        with self._lock:
                            segment["elapsed_ms"] = elapsed_ms
                            self._status = "学习中 " + self._study_format_time(elapsed_ms)
                            if now - last_persist >= 5 or elapsed_ms >= target_ms:
                                self._persist_study_plan()
                                last_persist = now
                        last = now
                    if self._stop_requested.wait(0.25):
                        break
                if self._stop_requested.is_set():
                    with self._lock:
                        self._study_paused = True
                        segment["elapsed_ms"] = elapsed_ms
                        self._persist_study_plan()
                    return
                with self._lock:
                    segment["elapsed_ms"] = target_ms
                    if auto_submit:
                        segment["submit_state"] = "pending"
                    else:
                        self._study_plan["current_index"] = segment_index + 1
                        self._completed = segment_index + 1
                    self._study_submitting = auto_submit
                    self._persist_study_plan()
            if not auto_submit:
                return
            if self._stop_requested.is_set():
                with self._lock:
                    self._study_paused = True
                    self._persist_study_plan()
                return
            self._add_log("当前页面学习时长已满，开始作答并提交。", "info")
            self.solver.processed_hashes.clear()
            solved = self.solver.solve_current_page()
            if not solved:
                with self._lock:
                    self._study_paused = True
                    self._study_submitting = False
                    segment["submit_state"] = "pending"
                    self._persist_study_plan()
                if self._stop_requested.is_set():
                    return
                raise RuntimeError("当前页面作答或提交未确认，学习时长已暂停并保留进度。")
            with self._lock:
                segment["submit_state"] = "done"
                self._study_plan["current_index"] = segment_index + 1
                self._completed = segment_index + 1
                self._study_submitting = False
                self._persist_study_plan()
        finally:
            if plan.get("mute_media", True):
                self._set_study_media_muted(False)

    def _task_done(self, task):
        with self._lock:
            task["status"] = "done"
            self._selected.discard(task["id"])
            self._completed += 1
        score = task.get("session_score")
        suffix = f"，得分 {score:g}" if isinstance(score, (int, float)) else "，本次未读到成绩"
        self._add_log(f"已完成：{task.get('l1_title', '')}{suffix}", "success")

    def _task_skipped(self, task):
        with self._lock:
            self._selected.discard(task["id"])
            self._completed += 1
        if task.get("skip_reason") == "record":
            self._add_log(f"已跳过（跟读/录音任务，保留未完成）：{task.get('l1_title', '')}", "warning")
        elif task.get("skip_reason") == "upload":
            self._add_log(f"待你手动上传（助手无法完成，已取消勾选）：{task.get('l1_title', '')}", "warning")
        elif task.get("skip_reason") == "no_ai":
            self._add_log(f"已跳过（未配置 AI 接口，保留未完成）：{task.get('l1_title', '')}", "warning")
        else:
            self._add_log(f"已跳过（无需作答）：{task.get('l1_title', '')}", "info")

    def _task_unconfirmed(self, task):
        with self._lock:
            task["status"] = "unknown"
            task["status_text"] = "待确认"
            if task.get("id"):
                self._selected.add(task["id"])
        reason = task.get("unverified_reason")
        if reason == "stopped":
            detail = "已停止，未核对平台状态，已重新勾选"
        elif reason == "error":
            detail = "平台状态核对异常，已重新勾选"
        else:
            detail = "平台未确认完成，已重新勾选"
        self._add_log(
            f"未确认完成（{detail}）：{task.get('l1_title', '')}", "warning")

    def stop(self):
        self._stop_requested.set()
        if self.solver:
            self.solver.request_stop()
        with self._lock:
            if self._operation:
                self._status = "正在停止"
        return {"ok": True}

    def restart_browser(self):
        with self._lock:
            if self._closed.is_set() or self._operation:
                return {"ok": False, "error": "请等待当前操作完成。"}
            self._ready = False
            self._error = ""
            self._status = "正在重启浏览器"
            self._operation = "restart"
            self._worker = threading.Thread(target=self._restart_browser, daemon=True,
                                            name="browser-restart")
            self._worker.start()
        self._add_log("正在重启课程浏览器…")
        return {"ok": True}

    def _restart_browser(self):
        succeeded = False
        try:
            if not self.bot or not hasattr(self.bot, "restart_browser"):
                raise RuntimeError("当前环境不支持重启浏览器。")
            driver = self.bot.restart_browser()
            config = getattr(self.bot, "config", None) or getattr(self.solver, "config", None)
            solver = type(self.solver)(driver, config) if self.solver else None
            with self._lock:
                self.driver = driver
                self.solver = solver
                self._tasks = []
                self._selected = set()
            self._add_log("课程浏览器已重新启动，正在重新登录…")
            if solver is not None and not self.bot._login():
                raise RuntimeError("浏览器已重启，但重新登录没有完成。")
            if self.logger:
                self.logger.info("Browser restarted")
            with self._lock:
                self._status = "就绪"
                self._error = ""
            succeeded = True
            self._add_log("课程浏览器重启完成。", "success")
        except Exception as exc:
            if self._closed.is_set():
                return
            self._add_log(str(exc), "error")
            with self._lock:
                self._status = "需要检查"
                self._error = self._redact(exc)[:250]
            if self.logger:
                self.logger.error("Restart browser failed", exc_info=True)
        finally:
            with self._lock:
                self._operation = None
                self._ready = succeeded and not self._closed.is_set()

    def close(self):
        with self._lock:
            if self._closed.is_set():
                return
            self._closed.set()
        if self.bot and hasattr(self.bot, "request_shutdown"):
            self.bot.request_shutdown()
        self.stop()
        if self._log_worker is not threading.current_thread():
            self._log_worker.join(timeout=.6)
        if self._worker and self._worker is not threading.current_thread():
            self._worker.join(timeout=.8)
        if self.driver:
            driver, self.driver = self.driver, None
            def quit_driver():
                try:
                    from .browser import quit_driver as close_browser_driver
                    close_browser_driver(driver)
                except Exception:
                    pass
            worker = threading.Thread(target=quit_driver, daemon=True, name="browser-cleanup")
            worker.start()
            worker.join(timeout=6)
            if worker.is_alive():
                service = getattr(driver, "service", None)
                process = getattr(service, "process", None)
                if process and process.poll() is None:
                    try:
                        if sys.platform == "win32":
                            subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"],
                                           capture_output=True, timeout=3,
                                           creationflags=subprocess.CREATE_NO_WINDOW)
                        else:
                            process.terminate()
                    except (OSError, subprocess.TimeoutExpired):
                        pass
