"""Compatibility exports for Rust-owned task grading and progress rules.

The browser-injected READ_GRADING_JS is also sourced from the Rust crate. It is
loaded lazily so importing this compatibility module does not start the sidecar.
"""
from __future__ import annotations

from typing import Any

from .rust_backend import (
    RustIndex,
    aggregate_leaf_children as _aggregate_leaf_children,
    assign_task_records,
    assign_task_scoring,
    attach_task_leaves,
    build_grading_index,
    build_leaf_index,
    build_record_index,
    build_unit_names,
    find_unlinked_study_records,
    format_unlinked_study_record_warnings,
    grading_text,
    is_leaf_node as _is_leaf_node,
    leaf_detail_rows,
    leaf_excluded_text,
    leaf_exclusion_reason,
    leaf_is_automatable,
    leaf_pending_text,
    leaf_type_text,
    read_grading_js,
    row_status_text,
    score_text,
    selectable_task,
    summarize_automatable_completion,
    summarize_leaf_completion,
    task_key,
)

TAB_TYPE_TEXT = {
    "text": "文本",
    "task": "任务",
    "video": "视频",
    "discussion": "讨论",
    "ut": "单元测试",
}
NON_AUTOMATABLE_TAB_TYPES = frozenset({"discussion"})


def task_scoring(index: dict, unit_id: Any, section: Any, name: Any):
    """Compatibility lookup over the Rust-built grading index."""
    return index.get(task_key(unit_id, section, name))


def __getattr__(name: str):
    if name == "READ_GRADING_JS":
        return read_grading_js()
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
