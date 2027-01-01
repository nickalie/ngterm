# shellcheck shell=bash
# The instrumenting environment of a coverage build, for scripts/unit-coverage.sh and scripts/test-mobile-e2e.sh.
# Sourced, not run.

# The exports of `cargo llvm-cov show-env`, on stdout for eval. LABEL starts each error line. Returns 2, with the reason
# on stderr, if cargo-llvm-cov or the toolchain's llvm-tools component is missing, or if show-env fails. Put the output
# in a variable first: `set -e` does not see a failure inside `eval "$(...)"`.
llvm_cov_env() { # LABEL
  local label="$1" commands libdir tools
  # --color never: with CARGO_TERM_COLOR=always, as CI sets it, color codes touch the name and the match fails
  commands="$(cargo --color never --list)" || return 2
  if [[ ! "$commands" =~ (^|[[:space:]])llvm-cov([[:space:]]|$) ]]; then
    echo "$label: cargo-llvm-cov is missing (cargo install cargo-llvm-cov)" >&2
    return 2
  fi
  libdir="$(rustc --print target-libdir)" || return 2
  tools="${libdir%[/\\]*}/bin"
  if [[ ! -x "${LLVM_COV:-$tools/llvm-cov}" || ! -x "${LLVM_PROFDATA:-$tools/llvm-profdata}" ]]; then
    echo "$label: the toolchain's llvm-tools component is missing (rustup component add llvm-tools)" >&2
    return 2
  fi
  if ! cargo llvm-cov show-env --sh; then
    echo "$label: cargo llvm-cov show-env failed" >&2
    return 2
  fi
}
