"""Verify the Rust matcher through the same bridge used by the desktop app."""
from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from unipus_helper.text_matching import best_sentence_positions, keyword_positions


def main() -> int:
    cases = [
        (["alpha beta starts here", "gamma delta follows"],
         ["alpha beta choice", "gamma delta choice"], [0, 1]),
        (["the answer is in this short sentence"], ["the and in"], None),
        (["alpha beta", "gamma delta", "alpha gamma"], ["alpha gamma option"], [2]),
        (["alpha beta", "gamma delta"], ["missing words"], None),
        (["alpha beta"], [], None),
    ]
    for sentences, options, expected in cases:
        selected = best_sentence_positions(sentences, options)
        if selected != expected:
            raise AssertionError(f"expected={expected}, Rust matcher returned={selected}")

    positions = keyword_positions("alpha beta starts here. gamma delta follows.",
                                  ["alpha beta choice", "gamma delta choice"])
    if positions != [0, 1]:
        raise AssertionError(f"Rust keyword matcher returned {positions}")

    print(f"Rust matcher passed {len(cases) + 1} cases")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
