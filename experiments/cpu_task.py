#!/usr/bin/env python3
"""Burn CPU for a requested duration, used by the mixed-workload graph."""

from __future__ import annotations

import sys
import time


def main(argv: list[str]) -> int:
    duration = float(argv[1]) if len(argv) > 1 else 0.20
    deadline = time.perf_counter() + duration
    value = 0
    while time.perf_counter() < deadline:
        value = (value * 1103515245 + 12345) & 0x7FFFFFFF
    print(value)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
