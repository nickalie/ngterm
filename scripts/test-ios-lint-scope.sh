#!/usr/bin/env bash
# Tests what scripts/build-ios.sh lint --analyze-since gives SwiftLint's analyzer: the changed sources and the rules
# that check one file at a time, or every source when the SwiftLint config or version changed or the diff fails. The
# analyzer's command line is that of build-ios.sh's lint_analyze, with the build and the tools stubbed.
set -euo pipefail

source_root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work:?}"' EXIT

{
  sed -n '/^file_analyzer_rules() {/,/^action_lint() {/p' "$source_root/scripts/build-ios.sh" | sed '$d'
  sed -n '/^lint_analyze() {/,/^}/p' "$source_root/scripts/build-ios.sh"
} >"$work/functions.sh"
# shellcheck source=/dev/null
source "$work/functions.sh"

failures=0
expect() {
  local name="$1" want="$2" got="$3"
  [[ "$got" == "$want" ]] && return 0
  printf 'FAIL %s\n  want: %q\n  got:  %q\n' "$name" "$want" "$got" >&2
  failures=$((failures + 1))
}

NATIVE_ROOT="$work/repo"
IOS_DIR="$NATIVE_ROOT/mobile/ios"
mkdir -p "$IOS_DIR/NgTerm" "$NATIVE_ROOT/build"
cp "$source_root/mobile/ios/.swiftlint.yml" "$IOS_DIR/"
echo 'SWIFTLINT_VERSION="1"' >"$NATIVE_ROOT/build/pins.env"
for name in A B "C D"; do echo "struct $name {}" >"$IOS_DIR/NgTerm/$name.swift"; done
sources=("$IOS_DIR/NgTerm/A.swift" "$IOS_DIR/NgTerm/B.swift" "$IOS_DIR/NgTerm/C D.swift")
git() { command git -C "$NATIVE_ROOT" -c user.name=t -c user.email=t@t -c commit.gpgsign=false "$@"; }
git init -q
git add -A
git commit -qm base
base="$(git rev-parse HEAD)"

expect "the analyzer rules but unused_declaration" "$(printf '%s\n' unused_import capture_variable typesafe_array_init)" \
  "$(file_analyzer_rules)"

echo "// x" >>"$IOS_DIR/NgTerm/B.swift"
echo "// x" >>"$IOS_DIR/NgTerm/C D.swift"
echo "fn main() {}" >"$NATIVE_ROOT/main.rs"
git add -A
git commit -qm change
expect "the changed sources" "$(printf '%s\n' "${sources[1]}" "${sources[2]}")" \
  "$(changed_lint_sources "$base" "${sources[@]}")"

git rm -q "$IOS_DIR/NgTerm/A.swift"
git commit -qm remove
expect "a removed source is not read" "$(printf '%s\n' "${sources[1]}" "${sources[2]}")" \
  "$(changed_lint_sources "$base" "${sources[@]:1}")"

head="$(git rev-parse HEAD)"
expect "no source changed" "" "$(changed_lint_sources "$head" "${sources[@]:1}")"

for config in mobile/ios/.swiftlint.yml build/pins.env; do
  echo "# x" >>"$NATIVE_ROOT/$config"
  git commit -qam "$config"
  status=0
  changed_lint_sources "$head" "${sources[@]:1}" >/dev/null || status=$?
  expect "a change of $config reads every source" 1 "$status"
  head="$(git rev-parse HEAD)"
done

status=0
changed_lint_sources 0123456789abcdef0123456789abcdef01234567 "${sources[@]:1}" >/dev/null 2>&1 || status=$?
expect "a commit Git does not have reads every source" 1 "$status"

BUILD_DIR="$work/build"
# shellcheck disable=SC2034 # lint_analyze reads them
log="$BUILD_DIR/lint-analyze.log" compiled=("${sources[@]:1}")
project_xcodebuild() { :; }
xcrun() { echo /toolchain/swift-plugin-server; }
# shellcheck disable=SC2329 # lint_analyze calls it
swiftlint() { printf '%s\n' "$@" >"$work/argv"; }
analyzed_by() {
  analyzer_args "$@"
  lint_analyze 2>/dev/null
  tail -n +6 "$work/argv"
}
expect "the analyzer's command" "$(printf '%s\n' analyze --strict --quiet --compiler-log-path)" \
  "$(analyzed_by && head -n 4 "$work/argv")"
expect "every source with every rule" "" "$(analyzed_by)"
expect "the changed sources with the rules that check one file, one argument each" \
  "$(printf '%s\n' --only-rule unused_import --only-rule capture_variable --only-rule typesafe_array_init \
    --force-exclude "${sources[1]}" "${sources[2]}")" \
  "$(analyzed_by "${sources[1]}" "${sources[2]}")"
swiftlint() { return 2; }
status=0
lint_analyze 2>/dev/null || status=$?
expect "a failed analyzer fails the lint" "1 SwiftLint analyzer" "$status ${LINT_ANALYZE_FAILED[*]}"

((failures == 0)) || exit 1
echo "test-ios-lint-scope: passed"
