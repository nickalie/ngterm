#!/usr/bin/env bash
# The Windows counterpart of run-linux.sh, run from Git Bash: build the app, the CLI, the live sessions' server and
# the headless server (release), stage them with scripts/stage.sh (bin\ngterm.exe, bin\ngtermctl.exe,
# bin\ngterm-session.exe and bin\ngterm-headless.exe, whose --install-agent-hooks the agent hooks' tests run, beside
# share\ghostty and share\terminfo), run the protocol, cli, behaviors and ui layers against the stage, then hold the
# Windows ratchet: every id in conformance/rust-passing-windows.txt must still pass. Every instance comes from the
# harness (a fresh root under this run's own agt-run-* parent in %RUNNER_TEMP%, else %TEMP%, holding its home,
# application data, state dir and control socket, whose named pipe its path names; NGTERM_* and AGTERM_* stripped;
# its process tree reaped by pid at the stop). Its window opens on this desktop: run it on a CI runner or a throwaway
# VM only, never beside a live ngterm.
#
#   conformance/tools/run-windows.sh [--stage DIR] [--out DIR] [--tests DIR] [--coverage] [--build-only]
#                                         [--shard I/N]
#                                         [--ratchet FILE] [--ratchet-only [--also SELECTOR]... [--also-k EXPR]...]
#                                         [-- PYTEST_ARGS...]
#
# The options are run-linux.sh's, --coverage included (an instrumented build in target\llvm-cov-target staged into
# target\conformance-stage-cov, its profiles in target\llvm-cov-target, read after the suite into the desktop app's
# e2e report on Windows in DIR\coverage), and --build-only and --shard (weighed by
# conformance/shard-weights-windows.txt). Paths and node ids among the PYTEST_ARGS run instead of the layers, as
# there, in the POSIX or the Windows form (conformance\tests\cli\test_x.py::test_y).
# The build needs the libghostty-vt prefix (scripts/build-ghostty-vt.sh) and the terminal fonts
# (scripts/fetch-fonts.sh); its HTML overlays need the WebView2 runtime. The panes run Git for Windows' sh.exe (the
# harness's CONFORMANCE_POSIX_SHELL, else the one beside git). Reports go to conformance/reports/rust-windows by
# default. Exits with check_ratchet.py's status (0 holds, 1 broken, 2 no usable report), 1 when a run left an
# instance root behind, or 2 when --coverage yields no code coverage report (a process of the build that still runs
# after the suite and CONFORMANCE_WRITER_WAIT seconds, default 60, included). No lock: one suite per machine, as a
# runner or a VM runs it.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*) ;;
    *) echo "run-windows.sh runs on Windows (Git Bash); on Linux run run-linux.sh" >&2; exit 2 ;;
esac
stage=""
out=""
tests="$repo/conformance/tests"
ratchet=""
ratchet_only=""
coverage=""
build_only=""
shard=""
also=()
also_k=()
extra=()

while (($#)); do
    case "$1" in
        --stage) stage="$(cygpath -u "$2")"; shift 2 ;;
        --out) out="$(cygpath -u "$2")"; shift 2 ;;
        --tests) tests="$(cygpath -u "$2")"; shift 2 ;;
        --ratchet) ratchet="$(cygpath -u "$2")"; shift 2 ;;
        --ratchet-only) ratchet_only=1; shift ;;
        --also) also+=("$2"); shift 2 ;;
        --also-k) also_k+=("$2"); shift 2 ;;
        --) shift; extra=("$@"); break ;;
        --coverage) coverage=1; shift ;;
        --build-only) build_only=1; shift ;;
        --shard) shard="$2"; shift 2 ;;
        -h|--help) sed -n '2,/^[^#]/{/^#/s/^# \{0,1\}//p}' "${BASH_SOURCE[0]}"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done
# One spelling of the suite, as the narrowed paths have it.
tests="$(realpath -m -- "$tests")"
if [[ -z "$ratchet_only" ]] && ((${#also[@]} + ${#also_k[@]})); then
    echo "--also and --also-k need --ratchet-only" >&2
    exit 2
fi

if [[ -n "$build_only" && -n "$stage" ]]; then
    echo "--build-only builds the stage: it takes no --stage" >&2
    exit 2
fi

app=ngterm.exe
out="${out:-$repo/conformance/reports/rust-windows}"
ratchet="${ratchet:-$repo/conformance/rust-passing-windows.txt}"
[[ -f "$ratchet" ]] || { echo "no ratchet list at $ratchet" >&2; exit 2; }
python="${PYTHON:-$repo/.venv/Scripts/python.exe}"
[[ -x "$python" ]] || python="$(command -v python)"
win() { cygpath -w "$1"; }
# This checkout's harness, ahead of whichever checkout the venv's editable install points at; UTF-8 for the CLI's
# output the cli layer reads as text.
export PYTHONPATH="$(win "$repo/conformance")${PYTHONPATH:+;$PYTHONPATH}"
export PYTHONUTF8=1

layers=()
for layer in protocol cli behaviors ui; do
    if [[ -d "$tests/$layer" ]]; then layers+=("$tests/$layer"); fi
done
((${#layers[@]})) || { echo "no protocol, cli, behaviors or ui layer under $tests" >&2; exit 2; }

selection=()
if [[ -n "$ratchet_only" ]]; then
    selection=(--ratchet-only "$(win "$ratchet")")
    for selector in "${also[@]}"; do
        selection+=(--also "$selector")
        path="${selector#./}"
        path="${path#conformance/}"
        path="$(dirname "$tests")/${path%%::*}"
        path="${path%/}"
        inside=""
        for layer in "${layers[@]}"; do
            if [[ "$path" == "$layer" || "$path" == "$layer"/* ]]; then inside=1; fi
        done
        [[ -e "$path" ]] || { echo "--also $selector: no $path" >&2; exit 2; }
        if [[ -z "$inside" ]]; then layers+=("$path"); fi
    done
    for expression in "${also_k[@]}"; do selection+=(--also-k "$expression"); done
fi

posix_path() { cygpath -u "$1"; }
# shellcheck source=narrow.sh
source "$here/narrow.sh"
if ((${#narrowed[@]})); then layers=("${narrowed[@]}"); fi

[[ -z "$stage" || -d "$stage" ]] || { echo "no staged tree at $stage" >&2; exit 2; }
# absolute: the build runs from the repo and the harness's children from their instance homes
target="$(cygpath -ua "${CARGO_TARGET_DIR:-$repo/target}")"
# --coverage: the instrumented build's own target dir, where its profiles go and the report reads them.
cov_target="$target/llvm-cov-target"
if [[ -n "$coverage" && -n "$stage" ]] && ! "$python" -m agterm_conformance.llvm_profiles "$(win "$stage/bin")"; then
    exit 2
fi
# Line tables and their PDBs beside the staged programs: the thread stacks of an app that outlives its quit
# (winproc.thread_stacks) then name ngterm's functions and lines, in a shard's job too.
export CARGO_PROFILE_RELEASE_DEBUG=line-tables-only
stage_pdbs() { cp "$1"/release/*.pdb "$stage/bin/"; }
if [[ -z "$stage" && -n "$coverage" ]]; then
    stage="$target/conformance-stage-cov"
    # as below, instrumented: show-env's rustc wrapper adds -C instrument-coverage and cfg(coverage) in a target dir
    # of its own, cleaned of the last run's workspace build and profiles first
    (
        cd "$repo" || exit
        export CARGO_TARGET_DIR="$(win "$cov_target")"
        eval "$(cargo llvm-cov show-env --sh)" || exit
        cargo llvm-cov clean --workspace || exit
        cargo build --release -p ngterm-gpui -p ngterm-ctl -p ngterm-session -p ngterm-headless --features ngterm-gpui/e2e-feed || exit
        rm -rf "$stage"
        "$repo/scripts/stage.sh" "$stage"
        stage_pdbs "$cov_target"
    )
    "$python" -m agterm_conformance.llvm_profiles "$(win "$stage/bin")" || exit 2
elif [[ -z "$stage" ]]; then
    stage="$target/conformance-stage"
    # the app with its HTML overlays (WebView2), the CLI, the live sessions' server and the headless server
    (cd "$repo" && cargo build --release -p ngterm-gpui -p ngterm-ctl -p ngterm-session -p ngterm-headless --features ngterm-gpui/e2e-feed)
    rm -rf "$stage"
    "$repo/scripts/stage.sh" "$stage"
    stage_pdbs "$target"
fi
if [[ -n "$build_only" ]]; then
    echo "stage: $(win "$stage")"
    exit 0
fi
bin_args=()
if [[ -x "$stage/bin/$app" ]]; then
    bin_args=(--bin "$(win "$stage/bin/$app")")
fi
shard_args=()
if [[ -n "$shard" ]]; then
    shard_args=(--shard "$shard")
    weights="$repo/conformance/shard-weights-windows.txt"
    # one word: pytest takes a bare path among its arguments for a place to look for its rootdir
    if [[ -f "$weights" ]]; then shard_args+=("--shard-weights=$(win "$weights")"); fi
fi

# A shell inside a live ngterm or agterm session exports its socket and session; the plugin scrubs these too.
while IFS= read -r name; do unset "$name"; done < <(compgen -e | grep -E '^(NGTERM_|AGTERM_)' || true)

mkdir -p "$out"
rm -rf "$out/traces"
rm -f "$out/report.md" "$out/junit.xml" "$out/pytest.log" "$out/nodeids.jsonl" "$out/lost-profiles.txt"
# --coverage: this run's profiles only, pooled per binary; the harness reads the directory from the environment.
if [[ -n "$coverage" ]]; then
    mkdir -p "$cov_target"
    rm -f "$cov_target"/*.profraw "$cov_target/lost-profiles.txt"
    export CONFORMANCE_COVERAGE_DIR="$(win "$cov_target")"
fi
# A per-run parent, so a concurrent run's roots are neither blamed on this one nor listed for removal. On a hosted
# runner it is on the work disk: an fsync on its system disk (%TEMP%) can stall for seconds and hold a quit's save.
parent="$(mktemp -d "$(cygpath -u "${RUNNER_TEMP:-${TEMP:-/tmp}}")/agt-run-XXXXXX")"
trap 'rmdir "$parent" 2>/dev/null || true' EXIT
export CONFORMANCE_TMP="$(win "$parent")"

win_layers=()
for layer in "${layers[@]}"; do
    path="${layer%%::*}"
    win_layers+=("$(win "$path")${layer:${#path}}")
done
set +e
# The WebView2 runtime's cold start, paid once here and not by the suite's first page (tools/warm_webview2.py). Under
# --coverage too, with no profile directory: the warm-up's profile goes with its instance root, not into the report.
if ((${#bin_args[@]})); then
    env -u CONFORMANCE_COVERAGE_DIR "$python" "$(win "$here/warm_webview2.py")" "${bin_args[@]}"
fi
started=$SECONDS
"$python" -m pytest "${win_layers[@]}" --impl rust "${bin_args[@]}" -rfE \
    --junitxml "$(win "$out/junit.xml")" --nodeid-report "$(win "$out/nodeids.jsonl")" "${selection[@]}" \
    "${shard_args[@]}" "${pytest_args[@]}" 2>&1 | tee "$out/pytest.log"
pytest_status=${PIPESTATUS[0]}
elapsed=$((SECONDS - started))
ratchet_log="$("$python" "$(win "$here/check_ratchet.py")" --report "$(win "$out/nodeids.jsonl")" \
    --list "$(win "$ratchet")" 2>&1)"
status=$?
set -e
echo "$ratchet_log"

left="$(find "$parent" -mindepth 1 -maxdepth 1 | sort)"
if [[ -n "$left" && $status -eq 0 ]]; then
    status=1
fi
# --coverage: the pool is read only once no process of the build that runs from the stage or this run's instance
# roots can still write it (llvm_profiles.py), up to CONFORMANCE_WRITER_WAIT seconds (default 60); one still running
# then is named and no report is made.
coverage_error=""
if [[ -n "$coverage" ]]; then
    coverage_error="$("$python" -m agterm_conformance.llvm_profiles --wait-writers \
        "${CONFORMANCE_WRITER_WAIT:-60}" "$(win "$stage")" "$(win "$parent")" 2>&1)" || status=2
fi
profiles=0
lost=0
if [[ -n "$coverage" ]]; then
    profiles="$(find "$cov_target" -maxdepth 1 -name '*.profraw' | wc -l)"
    if [[ -f "$cov_target/lost-profiles.txt" ]]; then
        cp "$cov_target/lost-profiles.txt" "$out/lost-profiles.txt"
        lost="$(wc -l < "$out/lost-profiles.txt")"
    fi
fi

# --coverage: the desktop app's e2e report of this run's profiles against the instrumented build
# (agterm_conformance/code_coverage.py e2e) into DIR/coverage; no profiles or a stage that is not that build exits 2
# with the reason.
if [[ -n "$coverage" ]]; then
    rm -rf "$out/coverage"
    if [[ -n "$coverage_error" ]]; then
        echo "$coverage_error" >&2
    else
        stage_bin="$(win "$(cygpath -ua "$stage/bin")")"
        coverage_out="$(win "$(cygpath -ua "$out/coverage")")"
        # a --stage from another machine comes without the build's target dir (and needs no cargo-llvm-cov here): the
        # staged programs' own maps are read, with the toolchain's llvm-tools. They name the sources by the builder's
        # checkout path: with this checkout elsewhere the report finds no app code and the run exits 2
        release_dir="$cov_target/release"
        foreign_stage=""
        if [[ ! -d "$release_dir" ]]; then
            release_dir="$(cygpath -ua "$stage/bin")"
            foreign_stage=1
        fi
        if ! coverage_error="$(
            cd "$repo" || exit 2
            export CARGO_TARGET_DIR="$(win "$cov_target")"
            if [[ -z "$foreign_stage" ]]; then
                llvm_cov_env="$(cargo llvm-cov show-env --sh 2>/dev/null)" \
                    || { echo "code coverage: cargo llvm-cov show-env failed"; exit 2; }
                eval "$llvm_cov_env"
            fi
            "$python" -m agterm_conformance.code_coverage e2e --app desktop --platform windows \
                --profiles "$(win "$cov_target")" --stage-bin "$stage_bin" --release-dir "$(win "$release_dir")" \
                --repo "$(win "$repo")" --out "$coverage_out" --pool conformance 2>&1 >/dev/null
        )"; then
            status=2
            echo "$coverage_error" >&2
        fi
    fi
fi
# The ui ids a passing test of this run exercised (agterm_conformance/coverage.py), counted against the catalog
# files the run used (nodeids.jsonl names them, --catalog/--ui-ids in the pytest args included).
catalog_line="$("$python" -m agterm_conformance.coverage "$(win "$out/nodeids.jsonl")" 2>&1)" || true

# The plugin's run header holds the mode the ratchet check judged; the arguments only guess it when pytest wrote none.
mode="$("$python" -c 'import json, sys; print(json.loads(open(sys.argv[1]).readline())["mode"])' \
    "$(win "$out/nodeids.jsonl")" 2>/dev/null)" || mode=""
if [[ -z "$mode" ]]; then
    if [[ -n "$ratchet_only" ]]; then mode="ratchet-only"; elif [[ -n "$partial" ]]; then mode=partial; else mode=full; fi
fi
# A VM's copy of the sources may carry no .git: the report then says so rather than the run ending here.
if build_commit="$(git -C "$repo" rev-parse --short HEAD 2>/dev/null)"; then
    if [[ -n "$(git -C "$repo" status --porcelain)" ]]; then build_commit+=" (dirty)"; fi
else
    build_commit="no git checkout"
fi

{
    echo "## rust-windows conformance"
    echo
    echo "- build: $build_commit, \`$(win "$stage")\`"
    if [[ "$mode" == ratchet-only && -z "$ratchet_only" ]]; then
        echo "- mode: ratchet-only, the tests that \`-- ${extra[*]}\` selected"
    elif [[ "$mode" == ratchet-only ]]; then
        echo "- mode: ratchet-only, the ids of \`$(basename "$ratchet")\`$( ((${#also[@]})) && printf ' + --also %s' "${also[@]}")$( \
            ((${#also_k[@]})) && printf ' + --also-k %s' "${also_k[@]}")"
    elif [[ "$mode" == partial ]]; then
        echo "- mode: partial, the tests that \`-- ${extra[*]}\` selected"
    else
        echo "- mode: full"
    fi
    if [[ -n "$shard" ]]; then echo "- shard: $shard (tools/merge_shards.py joins the run's shards)"; fi
    echo "- suite time: ${elapsed}s"
    if ((${#bin_args[@]})); then echo "- ngterm: \`${bin_args[1]}\`"; else echo "- ngterm: not staged"; fi
    echo "- host: $(uname -sr), $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "- layers: ${layers[*]#"$tests/"}"
    if [[ -n "$coverage" ]]; then
        echo "- coverage: $profiles profile files in \`$(win "$cov_target")\`, $lost processes ended without one" \
            "$( ((lost)) && echo '(lost-profiles.txt)')"
    fi
    if ((${#extra[@]})); then echo "- pytest args: ${extra[*]}"; fi
    echo "- pytest status: $pytest_status"
    echo "- exit status: $status"
    echo
    echo '```'
    grep -E '^rust: ' "$out/pytest.log" || echo "no conformance summary"
    if grep -q 'short test summary info' "$out/pytest.log"; then
        sed -n '/short test summary info/,$p' "$out/pytest.log" | sed '1d'
    else
        tail -n 1 "$out/pytest.log"
    fi
    echo '```'
    echo
    echo "### ratchet"
    echo
    echo '```'
    echo "$ratchet_log"
    echo '```'
    if [[ -n "$coverage" ]]; then
        echo
        echo "### code coverage"
        echo
        if [[ -z "$coverage_error" ]]; then
            cat "$out/coverage/summary.md"
            echo
            echo "lcov: \`$(win "$out/coverage/lcov.info")\`, after the markers:" \
                "\`$(win "$out/coverage/lcov-measured.info")\`"
        else
            echo "no report: ${coverage_error#code coverage: }"
        fi
    fi
    echo
    echo "### catalog coverage"
    echo
    echo "$catalog_line"
    if [[ -n "$left" ]]; then
        echo
        echo "Left behind (kept for diagnosis, remove by hand):"
        printf -- '- `%s`\n' $left
    fi
} > "$out/report.md"

echo "report: $out/report.md"
exit "$status"
