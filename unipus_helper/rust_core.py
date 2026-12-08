# -*- coding: utf-8 -*-
"""ctypes bridge to the Rust core library.

The library is optional: the Python implementations remain the fallback, so
adding this module never changes the desktop application's behaviour. Callers
that want to use the Rust port explicitly can import `call` or the convenience
wrappers below.
"""
from __future__ import annotations

import ctypes
import json
import os
import sys
from pathlib import Path
from typing import Any, Dict, Optional


def _library_candidates() -> list[Path]:
    override = os.environ.get("UNIPUS_RUST_LIB", "").strip()
    if override:
        return [Path(override)]
    root = Path(__file__).resolve().parent.parent
    names = ["unipus_core.dll", "libunipus_core.so", "libunipus_core.dylib"]
    return [
        root / "rust" / "target" / profile / name
        for profile in ("release", "debug")
        for name in names
    ] + [
        root / "rust" / profile / name
        for profile in ("release", "debug")
        for name in names
    ]


_LIB: Optional[ctypes.CDLL] = None
_LOAD_ERROR: Optional[str] = None


def library() -> Optional[ctypes.CDLL]:
    global _LIB, _LOAD_ERROR
    if _LIB is not None or _LOAD_ERROR is not None:
        return _LIB
    for candidate in _library_candidates():
        if not candidate.is_file():
            continue
        try:
            lib = ctypes.CDLL(str(candidate))
        except OSError as exc:  # pragma: no cover - platform specific
            _LOAD_ERROR = str(exc)
            continue
        lib.unipus_core_call.argtypes = [
            ctypes.c_char_p,
            ctypes.c_size_t,
            ctypes.POINTER(ctypes.c_size_t),
        ]
        lib.unipus_core_call.restype = ctypes.c_void_p
        lib.unipus_core_free.argtypes = [ctypes.c_void_p]
        lib.unipus_core_free.restype = None
        _LIB = lib
        return lib
    _LOAD_ERROR = "Rust core library not built; run `cargo build --release --manifest-path rust/Cargo.toml`"
    return None


def available() -> bool:
    return library() is not None


def load_error() -> str:
    library()
    return _LOAD_ERROR or ""


def call(command: str, **args: Any) -> Dict[str, Any]:
    """Call a Rust core command and return the decoded JSON envelope."""
    lib = library()
    if lib is None:
        raise RuntimeError(load_error())
    payload = json.dumps({"command": command, "args": args}, ensure_ascii=False).encode("utf-8")
    length = ctypes.c_size_t(0)
    pointer = lib.unipus_core_call(payload, len(payload), ctypes.byref(length))
    if not pointer:
        raise RuntimeError("Rust core returned an empty response")
    try:
        raw = ctypes.string_at(pointer, length.value)
    finally:
        lib.unipus_core_free(pointer)
    return json.loads(raw.decode("utf-8"))


def value(command: str, **args: Any) -> Any:
    """Call a command and return its value, raising on error."""
    result = call(command, **args)
    if not result.get("ok"):
        raise RuntimeError(str(result.get("error") or "Rust core error"))
    return result.get("value")


def normalize_tf(answer: str) -> str:
    return value("accuracy.normalize_tf", answer=answer)


def parse_target_accuracy(raw: Any) -> tuple[float, float, str]:
    low, high, canonical = value("accuracy.parse_target_accuracy", raw=raw)
    return float(low), float(high), str(canonical)


def build_token(**kwargs: Any) -> str:
    return value("answer_api.build_token", **kwargs)


def parse_player_url(url: str) -> tuple[str, str]:
    instance, node = value("answer_api.parse_player_url", url=url)
    return str(instance), str(node)


def compare_versions(left: Any, right: Any) -> int:
    return int(value("update_check.compare_versions", left=left, right=right))


if __name__ == "__main__":  # pragma: no cover
    command = sys.argv[1] if len(sys.argv) > 1 else "runtime.platform_id"
    print(json.dumps(call(command), ensure_ascii=False, indent=2))
