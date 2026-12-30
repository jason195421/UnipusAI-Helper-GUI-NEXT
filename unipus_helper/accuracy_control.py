"""Compatibility exports for accuracy rules implemented by the Rust backend.

The Android settings runtime still needs local parsing because it does not ship
with the desktop Rust sidecar. Desktop callers and the controller use Rust.
"""
from __future__ import annotations

import math
import re
import sys
from typing import Any, Sequence

from .rust_backend import (
    AccuracyController,
    effective_score_threshold,
    format_numbered,
    normalize_true_false as _normalize_tf,
    parse_target_accuracy as _rust_parse_target_accuracy,
)

_RANGE_PATTERN = re.compile(
    r"^\s*(\d+(?:\.\d+)?)\s*%?\s*(?:[-~–—]\s*(\d+(?:\.\d+)?)\s*%?)?\s*$"
)


def _fmt_number(value: float) -> str:
    rounded = round(float(value), 2)
    if rounded.is_integer():
        return str(int(rounded))
    return f"{rounded:g}"


def parse_target_accuracy(raw: Any) -> tuple[float, float, str]:
    if sys.platform != "android":
        return _rust_parse_target_accuracy(raw)

    # The Android Python runtime has no desktop sidecar. Keep only its config
    # parser here; desktop config and all answer-control decisions go through Rust.
    if raw is None or (isinstance(raw, str) and not raw.strip()):
        return 100.0, 100.0, "100"
    if isinstance(raw, bool):
        raise ValueError("目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）")
    if isinstance(raw, (int, float)):
        value = float(raw)
        if not math.isfinite(value) or not 0.0 <= value <= 100.0:
            raise ValueError("目标正确率必须是 0–100 之间的数值")
        value = round(value, 2)
        return value, value, _fmt_number(value)

    match = _RANGE_PATTERN.match(str(raw).strip())
    if not match:
        raise ValueError("目标正确率必须是 0–100 的数值或区间（如 85 或 80-90）")
    low = float(match.group(1))
    high = float(match.group(2)) if match.group(2) is not None else low
    if not (math.isfinite(low) and math.isfinite(high)):
        raise ValueError("目标正确率必须是 0–100 之间的数值")
    if not (0.0 <= low <= high <= 100.0):
        raise ValueError("目标正确率区间需满足 0 ≤ 下限 ≤ 上限 ≤ 100")
    low = round(low, 2)
    high = round(high, 2)
    label = _fmt_number(low) if low == high else f"{_fmt_number(low)}-{_fmt_number(high)}"
    return low, high, label


def _format_numbered(values: Sequence[Any]) -> str:
    """Compatibility helper; formatting itself is performed by Rust."""
    return format_numbered(values)
