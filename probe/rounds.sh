#!/usr/bin/env bash
# probe/rounds.sh <stage> <name> <burners> <pytest -k expression>: the probe rounds beside busy processes
set -uo pipefail
stage=$1 name=$2 burners=$3 cases=$4
out="$PWD/conformance/reports/$name"
mkdir -p "$out"
PROBE_OUT="$(cygpath -w "$out/rounds.jsonl")"
CONFORMANCE_KEEP_LOGS="$(cygpath -w "$out/instances")"
export PROBE_OUT CONFORMANCE_KEEP_LOGS
pids=()
for ((n = 0; n < burners; n++)); do python -c "while True: pass" & pids+=($!); done
conformance/tools/run-windows.sh --stage "$stage" --out "$out" -- \
    conformance/tests/ui/test_page_close_keyboard_ui.py -k "probe_rounds and ($cases)" || true
for pid in "${pids[@]}"; do kill "$pid"; done
python probe/summary.py "$out/rounds.jsonl"
