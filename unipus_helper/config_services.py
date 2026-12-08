"""Qt-free configuration and OpenAI-compatible API diagnostics."""

from __future__ import annotations

import json
import socket
import time
import urllib.error
import urllib.request

from .settings import load_config as _load_config, save_config as _save_config
from .workbench_controller import (
    api_error_body, api_error_summary, is_model_missing_error,
    is_region_blocked_error, rejects_max_tokens_field,
)

API_PROBE_TIMEOUT = 10


def config_bool(value, default=False):
    if value is None:
        return default
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)):
        return bool(value)
    text = str(value).strip().lower()
    if text in ("", "none", "null"):
        return default
    return text not in ("0", "false", "no", "off", "disabled", "disable")


def load_config(path):
    return _load_config(path)


def save_config(path, data):
    return _save_config(data, path)


def _api_url(base, suffix):
    base = str(base or "").strip().rstrip("/")
    return base + suffix if base else ""


def _api_headers(api_key):
    headers = {"Accept": "application/json"}
    key = str(api_key or "").strip()
    if key:
        headers["Authorization"] = "Bearer " + key
    return headers


def _error_body(exc, limit=1024):
    return api_error_body(exc, limit)


def parse_model_ids(payload):
    """Accept both OpenAI's data array and direct model arrays."""
    if isinstance(payload, dict) and isinstance(payload.get("data"), list):
        items = payload["data"]
    elif isinstance(payload, list):
        items = payload
    else:
        raise ValueError("unsupported models payload")
    ids, seen = [], set()
    for item in items:
        value = item.get("id") if isinstance(item, dict) else item
        if not isinstance(value, str):
            continue
        value = value.strip()
        if value and value not in seen:
            seen.add(value)
            ids.append(value)
    return ids


def _get_models(base, api_key):
    request = urllib.request.Request(
        _api_url(base, "/models"), method="GET", headers=_api_headers(api_key),
    )
    with urllib.request.urlopen(request, timeout=API_PROBE_TIMEOUT) as response:
        raw = response.read(2 * 1024 * 1024)
    return json.loads(raw.decode("utf-8", "replace"))


def _chat_probe(base, api_key, model):
    """Retry with the newer token field when the model rejects max_tokens."""
    headers = _api_headers(api_key)
    headers["Content-Type"] = "application/json"
    started = time.monotonic()
    for field, tokens in (("max_tokens", 1), ("max_completion_tokens", 16)):
        payload = json.dumps({
            "model": model,
            "messages": [{"role": "user", "content": "ping"}],
            field: tokens,
        }).encode("utf-8")
        request = urllib.request.Request(
            _api_url(base, "/chat/completions"), data=payload,
            method="POST", headers=headers,
        )
        try:
            with urllib.request.urlopen(request, timeout=API_PROBE_TIMEOUT) as response:
                response.read(256)
            return time.monotonic() - started
        except urllib.error.HTTPError as exc:
            if (field == "max_tokens" and int(getattr(exc, "code", 0) or 0) == 400
                    and rejects_max_tokens_field(_error_body(exc))):
                continue
            raise


def _network_reason(exc):
    reason = getattr(exc, "reason", exc)
    text = str(reason or "").casefold()
    if isinstance(reason, (TimeoutError, socket.timeout)) or "timed out" in text or "timeout" in text:
        return "网络不通（连接超时）"
    if isinstance(reason, socket.gaierror) or "getaddrinfo" in text or "name or service" in text:
        return "网络不通（无法解析域名）"
    return "网络不通"


def _http_error_status(exc):
    code = int(getattr(exc, "code", 0) or 0)
    body = _error_body(exc)
    if is_region_blocked_error(code, body):
        return "当前网络/代理地区不受支持（HTTP 403）"
    if code in (401, 403):
        return "鉴权失败（API Key 无效或未授权 · HTTP %d）" % code
    if (code in (400, 404, 422) and not rejects_max_tokens_field(body)
            and is_model_missing_error(body)):
        return "模型名不存在（HTTP %d）" % code
    if code == 404:
        return "接口地址错误（HTTP 404）"
    summary = api_error_summary(body) if code not in (401, 403, 404) else ""
    if summary:
        return "接口异常（HTTP %d）：%s" % (code, summary)
    return "接口异常（HTTP %d）" % code


def _probe_api_worker(base, api_key, model, results):
    """Probe /models first, then a short chat request when needed."""
    base, model = str(base or "").strip(), str(model or "").strip()
    if not base:
        results.put({"kind": "probe", "status": "请先填写 API 地址", "ok": False})
        return
    started = time.monotonic()
    model_count = None
    try:
        models = parse_model_ids(_get_models(base, api_key))
        model_count = len(models)
        if not model or model in models:
            elapsed = time.monotonic() - started
            results.put({"kind": "probe", "ok": True,
                         "status": "连接正常 · %.1f s · %d 个模型" % (elapsed, model_count)})
            return
    except urllib.error.HTTPError as exc:
        if int(getattr(exc, "code", 0) or 0) not in (404, 405):
            results.put({"kind": "probe", "status": _http_error_status(exc), "ok": False})
            return
    except ValueError:
        pass
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        results.put({"kind": "probe", "status": _network_reason(exc), "ok": False})
        return
    if not model:
        results.put({"kind": "probe", "ok": False,
                     "status": "接口不支持 /models 检测，请填写模型名后重试"})
        return
    try:
        elapsed = _chat_probe(base, api_key, model)
    except urllib.error.HTTPError as exc:
        results.put({"kind": "probe", "status": _http_error_status(exc), "ok": False})
        return
    except ValueError:
        results.put({"kind": "probe", "ok": False,
                     "status": "API 地址无效，请填写以 http:// 或 https:// 开头的完整地址"})
        return
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        results.put({"kind": "probe", "status": _network_reason(exc), "ok": False})
        return
    status = "连接正常 · %.1f s" % elapsed
    if model_count is not None:
        status += " · %d 个模型" % model_count
    results.put({"kind": "probe", "status": status, "ok": True})


def _fetch_models_worker(base, api_key, results):
    base = str(base or "").strip()
    if not base:
        results.put({"kind": "models", "ids": [], "status": "请先填写 API 地址", "ok": False})
        return
    try:
        ids = parse_model_ids(_get_models(base, api_key))
    except urllib.error.HTTPError as exc:
        code = int(getattr(exc, "code", 0) or 0)
        if code in (401, 403):
            status = "拉取失败：API Key 无效或未授权（HTTP %d），可手动填写模型名" % code
        elif code == 404:
            status = "拉取失败：接口不支持 /models（HTTP 404），可手动填写模型名"
        else:
            status = "拉取失败：接口异常（HTTP %d），可手动填写模型名" % code
        results.put({"kind": "models", "ids": [], "status": status, "ok": False})
    except ValueError:
        results.put({"kind": "models", "ids": [],
                     "status": "拉取失败：返回格式无法识别，可手动填写模型名", "ok": False})
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        results.put({"kind": "models", "ids": [],
                     "status": "拉取失败：%s，可手动填写模型名" % _network_reason(exc), "ok": False})
    else:
        if not ids:
            results.put({"kind": "models", "ids": [],
                         "status": "拉取成功但模型列表为空，可手动填写模型名", "ok": True})
        else:
            results.put({"kind": "models", "ids": ids,
                         "status": "已获取 %d 个模型，选择后自动填入模型名称" % len(ids), "ok": True})
