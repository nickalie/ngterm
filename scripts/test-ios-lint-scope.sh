#!/usr/bin/env bash
# Tests what scripts/build-ios.sh lint --analyze-since gives SwiftLint's analyzer: the changed sources and the rules
# that check one file at a time, or every source when the SwiftLint config or version changed or the diff fails. It runs
# build-ios.sh's action_lint with the build and the tools stubbed, and checks the analyzer's command line. It also tests
# scripts/ios-lint-since.sh, the commit ios.yml's lint starts from, over a stubbed gh.
set -euo pipefail

source_root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work:?}"' EXIT

for function in file_analyzer_rules changed_lint_sources analyzer_args action_lint lint_analyze; do
  sed -n "/^$function() {/,/^}/p" "$source_root/scripts/build-ios.sh"
done >"$work/functions.sh"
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
for name in A B "C D" E; do echo "struct $name {}" >"$IOS_DIR/NgTerm/$name.swift"; done
sources=("$IOS_DIR/NgTerm/A.swift" "$IOS_DIR/NgTerm/B.swift" "$IOS_DIR/NgTerm/C D.swift" "$IOS_DIR/NgTerm/E.swift")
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
log="$BUILD_DIR/lint-analyze.log" compiled=("${sources[@]:1:2}")
project_xcodebuild() { printf '%s\n' "${compiled[@]}" >"$work/compiled"; }
xcrun() { [[ "$1" != --find ]] || echo /toolchain/swift-plugin-server; }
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

echo 'let package = 1' >"$IOS_DIR/Package.swift"
echo "// y" >>"$IOS_DIR/NgTerm/C D.swift"
echo "// y" >>"$IOS_DIR/NgTerm/E.swift"
git add -A
git commit -qm "C D, E and the manifest"
# action_lint's own `sources` hides the test's
listed=("${sources[@]:1}" "$IOS_DIR/Package.swift")
# shellcheck disable=SC2329 # action_lint calls them
lint_sources() { printf '%s\n' "${listed[@]}"; }
# shellcheck disable=SC2329
check_suppression_reasons() { :; }
# shellcheck disable=SC2329
swiftlint() { [[ "$1" != analyze ]] || printf '<%s>\n' "$@" >"$work/argv"; }
linted_since() {
  rm -f "$work/argv"
  # shellcheck disable=SC2034 # action_lint reads it
  ANALYZE_SINCE="$1"
  action_lint 2>/dev/null || echo "action_lint failed"
  [[ -f "$work/argv" ]] && tail -n +6 "$work/argv" || echo "no analysis"
}
expect "lint: every source with every rule" "" "$(linted_since "")"
expect "lint: the changed source with the rules that check one file" \
  "$(printf '<%s>\n' --only-rule unused_import --only-rule capture_variable --only-rule typesafe_array_init \
    --force-exclude "${sources[2]}" "${sources[3]}")" \
  "$(linted_since "$head")"
expect "lint: no source changed, no analysis" "no analysis" "$(linted_since "$(git rev-parse HEAD)")"
expect "lint: a config change since the commit reads every source" "" "$(linted_since "$base")"
expect "lint: a commit Git does not have reads every source" "" \
  "$(linted_since 0123456789abcdef0123456789abcdef01234567)"
expect "lint: the analyzer's build compiles every source but the manifest" "$(printf '%s\n' "${sources[@]:1}")" \
  "$(cat "$work/compiled")"

swiftlint() { return 2; }
status=0
lint_analyze 2>/dev/null || status=$?
expect "a failed analyzer fails the lint" "1 SwiftLint analyzer" "$status ${LINT_ANALYZE_FAILED[*]}"

checkout="$work/checkout"
command git clone -q --depth=1 "file://$NATIVE_ROOT" "$checkout"
mkdir -p "$work/bin"
# the stand-in gh prints runs.json for the runs query, and fails when it is not there
cat >"$work/bin/gh" <<EOF
#!/usr/bin/env bash
[[ "\$*" == "api repos/o/r/actions/workflows/ios.yml/runs?branch=b&status=success&per_page=30" ]] || exit 3
cat "$work/runs.json"
EOF
chmod +x "$work/bin/gh"
since() {
  (cd "$checkout" && BRANCH=b BASE="$1" GITHUB_REPOSITORY=o/r PATH="$work/bin:$PATH" \
    "$source_root/scripts/ios-lint-since.sh" 2>/dev/null)
  echo "status=$?"
}
runs() { printf '{"workflow_runs": [%s]}' "$(IFS=,; echo "$*")" >"$work/runs.json"; }
run() { printf '{"event": "%s", "head_sha": "%s"}' "$1" "$2"; }
expect "since: the pull request's base" "$base
status=0" "$(since "$base")"
runs "$(run pull_request "$head")" "$(run push "$base")" "$(run schedule "$head")"
expect "since: the newest green run's head, not a pull request's" "$base
status=0" "$(since "")"
runs "$(run pull_request "$head")"
expect "since: no green run of the branch" "status=0" "$(since "")"
runs "$(run push 0123456789abcdef0123456789abcdef01234567)"
expect "since: a head origin does not have" "status=0" "$(since "")"
runs "$(run push HEAD)"
expect "since: a head that is not a commit hash" "status=0" "$(since "")"
rm "$work/runs.json"
expect "since: the runs query fails" "status=0" "$(since "")"

((failures == 0)) || exit 1
echo "test-ios-lint-scope: passed"
