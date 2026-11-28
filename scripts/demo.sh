#!/usr/bin/env bash
# Nizam live demonstration: normal, concurrent, failure, timeout, interruption,
# and performance scenarios.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PYTHON_BIN="${NIZAM_PYTHON:-python3}"
if [[ -x "$ROOT/.venv/bin/python" ]]; then
    PYTHON_BIN="$ROOT/.venv/bin/python"
fi

cd "$ROOT"

step() {
    printf '\n==> %s\n' "$1"
}

expect_exit() {
    local expected="$1"
    shift
    local rc=0
    "$@" || rc=$?
    if [[ "$rc" -ne "$expected" ]]; then
        printf 'demo: command failed with exit %s, expected %s\n' "$rc" "$expected" >&2
        return 1
    fi
}

step "normal run"
expect_exit 0 python -m nizam run templates/02_dependency_chain.json >/dev/null

step "concurrent run with worker limit"
expect_exit 0 python -m nizam run templates/04_concurrency.json >/dev/null

step "controlled failure"
expect_exit 1 python -m nizam run templates/failures/cancel_dependents.json >/dev/null

step "timeout"
expect_exit 1 python -m nizam run templates/failures/timeout.json --timeout 0.2 >/dev/null

step "interruption"
python -m nizam run templates/failures/interrupt.json >/dev/null 2>&1 &
pid=$!
sleep 1.2
kill -INT "$pid"
rc=0
wait "$pid" || rc=$?
if [[ "$rc" -ne 130 ]]; then
    printf 'demo: interruption exit status was %s, expected 130\n' "$rc" >&2
    exit 1
fi

step "performance run"
expect_exit 0 python -m nizam run experiments/graphs/independent_16.json --workers 8 >/dev/null

printf '\n==> demo complete\n'
