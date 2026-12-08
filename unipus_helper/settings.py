# -*- coding: utf-8 -*-
"""Configuration storage shared by the desktop workbench and bot."""
from __future__ import annotations

import json
import os
from pathlib import Path
import tempfile

from .accuracy_control import parse_target_accuracy
from .paths import PROJECT_ROOT
from .record_skip import normalize_skip_record_mode

CONFIG_PATH = PROJECT_ROOT / "config.json"

DEFAULT_CONFIG = {
    "username": "",
    "password": "",
    "url": "https://uai.unipus.cn/sso/index.html?service=https%3A%2F%2Fucloud.unipus.cn%2Fhome",
    "token_full": "",
    "api_key": "",
    "base_url": "",
    "model": "",
    "max_tokens": 32768,
    "temperature": 0.3,
    "record_score_threshold": 70,
    "score_threshold": 80,
    "target_accuracy": "100",
    "skip_record_mode": "off",
    "debug_mode": False,
    # 录音题（Exercise 2 这类主观题）没有原声，需要 TTS 生成语音
    "tts_engine": "auto",   # auto / edge / sapi / off
    "tts_voice": "",
    "tts_proxy": "",
    "screenshot": False,
    "answer_api_enabled": True,
    "theme_mode": "system",
    "animations_enabled": True,
    "update_check": True,
    # 浏览器后端：edge（默认）/ chrome，见 unipus_helper/browser.py
    "browser": "edge",
}

STRING_FIELDS = (
    "username", "password", "url", "token_full", "api_key", "base_url",
    "model", "tts_engine", "tts_voice", "tts_proxy", "browser",
    "target_accuracy", "skip_record_mode",
)


def load_config(path=None):
    """Defaults merged with the on-disk config.json; never raises."""
    config_path = Path(path) if path is not None else CONFIG_PATH
    cfg = dict(DEFAULT_CONFIG)
    try:
        with config_path.open("r", encoding="utf-8") as handle:
            data = json.load(handle)
        if isinstance(data, dict):
            cfg.update(data)
    except (OSError, ValueError, TypeError):
        pass
    cfg.update(appearance_preferences(cfg))
    return cfg


def appearance_preferences(data):
    """Normalize just appearance fields, including configs written by older UI."""
    mode = str(data.get("theme_mode", "system")).strip().lower()
    enabled = data.get("animations_enabled", True)
    if isinstance(enabled, str):
        enabled = enabled.strip().lower() not in ("false", "0", "off", "no")
    return {
        "theme_mode": mode if mode in ("system", "light", "dark") else "system",
        "animations_enabled": True if enabled is None else bool(enabled),
    }


def _as_text(value, default=""):
    return default if value is None else str(value)


def _clean_token(value):
    token = _as_text(value).strip()
    if len(token) >= 2 and (
        (token[0] == "'" and token[-1] == "'")
        or (token[0] == '"' and token[-1] == '"')
    ):
        token = token[1:-1].strip()
    return token


def normalize_config(data):
    """Coerce UI values while preserving config keys from newer versions."""
    if not isinstance(data, dict):
        data = {}
    out = dict(DEFAULT_CONFIG)
    out.update(data)
    for key in STRING_FIELDS:
        out[key] = _as_text(data.get(key, DEFAULT_CONFIG[key]))
    out["token_full"] = _clean_token(data.get("token_full", ""))
    try:
        out["max_tokens"] = int(float(data.get("max_tokens", DEFAULT_CONFIG["max_tokens"])))
    except (TypeError, ValueError):
        out["max_tokens"] = DEFAULT_CONFIG["max_tokens"]
    try:
        out["temperature"] = float(data.get("temperature", DEFAULT_CONFIG["temperature"]))
    except (TypeError, ValueError):
        out["temperature"] = DEFAULT_CONFIG["temperature"]
    for key in ("record_score_threshold", "score_threshold"):
        try:
            value = float(data.get(key, DEFAULT_CONFIG[key]))
        except (TypeError, ValueError):
            value = DEFAULT_CONFIG[key]
        if not 0 <= value <= 100:
            raise ValueError(f"{key} must be between 0 and 100")
        out[key] = value
    _, _, canonical = parse_target_accuracy(data.get("target_accuracy", "100"))
    out["target_accuracy"] = canonical
    out["skip_record_mode"] = normalize_skip_record_mode(data.get("skip_record_mode", "off"))
    for key in ("debug_mode", "screenshot", "answer_api_enabled", "update_check"):
        value = data.get(key, DEFAULT_CONFIG[key])
        out[key] = value is True or value == 1 or (
            isinstance(value, str) and value.strip().casefold() in ("true", "1", "yes", "on")
        )
    out.update(appearance_preferences(data))
    return out


def save_config(data, path=None):
    """Write config.json next to the executable. Raises on IO errors."""
    if not isinstance(data, dict):
        raise ValueError("配置数据格式无效")
    config_path = Path(path) if path is not None else CONFIG_PATH
    merged = load_config(config_path)
    merged.update(data)
    out = normalize_config(merged)
    config_path.parent.mkdir(parents=True, exist_ok=True)
    temporary_path = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="w", encoding="utf-8", dir=config_path.parent,
            prefix=".config-", suffix=".tmp", delete=False,
        ) as handle:
            temporary_path = Path(handle.name)
            json.dump(out, handle, indent=2, ensure_ascii=False)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary_path, config_path)
    finally:
        if temporary_path is not None:
            temporary_path.unlink(missing_ok=True)
    return True


def is_config_ready():
    """True when the U Campus credentials needed to boot the bot are present."""
    config = load_config()
    return bool(_as_text(config.get("username")).strip() and _as_text(config.get("password")).strip())
