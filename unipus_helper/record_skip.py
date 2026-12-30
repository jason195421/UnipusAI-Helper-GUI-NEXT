"""Compatibility exports for Rust-owned recording skip rules.

The Android configuration path retains a tiny local mode normalizer because it
runs without the desktop Rust sidecar.
"""
from __future__ import annotations

import sys
from typing import Any

from .rust_backend import (
    is_follow_aloud_question,
    is_record_question,
    should_skip_publish_group_fast,
    should_skip_record_question,
)

SKIP_RECORD_MODES = ("off", "follow_aloud", "all")
SKIP_RECORD_LABELS = {
    "off": "不跳过（正常作答）",
    "follow_aloud": "仅跳过跟读与朗读",
    "all": "跳过全部录音题（含自由口语）",
}


def normalize_skip_record_mode(raw: Any) -> str:
    if sys.platform == "android":
        if raw is None:
            return "off"
        if isinstance(raw, bool):
            return "all" if raw else "off"
        value = str(raw).strip().lower()
        if not value:
            return "off"
        if value in SKIP_RECORD_MODES:
            return value
        raise ValueError("skip_record_mode 必须是 off、follow_aloud 或 all")
    from .rust_backend import normalize_skip_record_mode as normalize_with_rust
    return normalize_with_rust(raw)
