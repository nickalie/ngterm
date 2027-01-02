#!/usr/bin/env bash
# Vendor gpui-component (the widgets gpui-kit re-exports as `gpui_kit::component`: ngterm's popup menus, buttons and
# inputs) into vendor/gpui-component with build/patches/gpui-component applied, for the workspace's
# [patch.crates-io]. Each file's leading description says why it exists and when it can go:
#   0001 a disabled menu item reports its disabled state to assistive technology (`aria_disabled`), as AppKit does
#        for upstream's disabled NSMenuItem
#   0002 a color swatch that has the keyboard shows it, so a keyboard user sees which color Enter picks
#   0003 an open context menu stays on the screen when its trigger moves, as a sidebar row does
#
# The source is the crates.io archive of GPUI_COMPONENT_VERSION, verified against GPUI_COMPONENT_SHA256 (the
# checksum Cargo.lock recorded for it before the patch), unpacked verbatim apart from its Cargo.lock (which pins
# nothing for a dependency), then patched. Bump both constants together with gpui-kit's `gpui-component` pin,
# run this, and check that the patches still apply.
#
# Usage: scripts/vendor-gpui-component.sh           (re)create vendor/gpui-component
#        scripts/vendor-gpui-component.sh --check   rebuild into a scratch dir and fail if the vendored crate differs
#        scripts/vendor-gpui-component.sh --diff    regenerate the last patch,
#                                                   build/patches/gpui-component/NNNN-*.patch, as the
#                                                   vendored tree against the crate with the earlier patches applied
#                                                   (after editing vendor/; the patch's leading description is kept)
set -euo pipefail
shopt -s nullglob

GPUI_COMPONENT_VERSION="0.11.0"
GPUI_COMPONENT_SHA256="cdfec0424e4d9d78dcec4b4410e310b43ac1c4ef3efb971cfb63f5855754798b"

root="$(cd "$(dirname "$0")/.." && pwd)"
target="$root/vendor/gpui-component"
patches="$root/build/patches/gpui-component"

die() {
  echo "$*" >&2
  exit 1
}

mode=vendor
case "${1:-}" in
  "") ;;
  --check) mode=check ;;
  --diff) mode='diff' ;;
  -h | --help) sed -n '2,20s/^# \{0,1\}//p' "${BASH_SOURCE[0]}"; exit 0 ;;
  *) die "unknown argument: $1 (see --help)" ;;
esac

scratch="$(mktemp -d "${TMPDIR:-/tmp}/ngterm-gpui-component-XXXXXX")"
trap 'rm -rf "$scratch"' EXIT

archive="$scratch/gpui-component-$GPUI_COMPONENT_VERSION.crate"
curl -sSfL -A ngterm-dev --retry 5 --retry-all-errors --connect-timeout 30 --max-time 120 -o "$archive" \
  "https://static.crates.io/crates/gpui-component/gpui-component-$GPUI_COMPONENT_VERSION.crate"
sum="$(sha256sum "$archive" | cut -d' ' -f1)"
[[ "$sum" == "$GPUI_COMPONENT_SHA256" ]] ||
  die "gpui-component $GPUI_COMPONENT_VERSION: sha256 $sum, expected $GPUI_COMPONENT_SHA256"
mkdir "$scratch/unpack"
tar -xzf "$archive" -C "$scratch/unpack"
pristine="$scratch/unpack/gpui-component-$GPUI_COMPONENT_VERSION"
rm -f "$pristine/Cargo.lock"

# The crate with its patches applied, in $scratch/built; with $1, only the patches before that one.
built() {
  local stop="${1:-}" patch
  cp -a "$pristine" "$scratch/built"
  for patch in "$patches"/*.patch; do
    [[ "$patch" == "$stop" ]] && break
    patch -s -p1 -d "$scratch/built" <"$patch" ||
      die "$(basename "$patch") does not apply to gpui-component $GPUI_COMPONENT_VERSION"
  done
}

case "$mode" in
  diff)
    all=("$patches"/*.patch)
    ((${#all[@]})) || die "no patch in $patches"
    patch="${all[-1]}"
    # $(...) drops the description's trailing blank lines; one blank line separates it from the diff
    description="$(sed -n '/^diff -ruN /q;/^--- a\//q;p' "$patch")"
    built "$patch"
    mkdir "$scratch/diff"
    mv "$scratch/built" "$scratch/diff/a"
    cp -a "$target" "$scratch/diff/b"
    {
      printf '%s\n\n' "$description"
      (cd "$scratch/diff" && diff -ruN a b | sed -E 's/^(---|\+\+\+) ([ab]\/[^\t]*)\t.*/\1 \2/') || true
    } >"$patch.new"
    mv "$patch.new" "$patch"
    echo "regenerated $patch"
    ;;
  check)
    built
    diff -r "$scratch/built" "$target" >&2 ||
      die "vendor/gpui-component differs from gpui-component $GPUI_COMPONENT_VERSION + build/patches/gpui-component"
    echo "vendor/gpui-component is gpui-component $GPUI_COMPONENT_VERSION + build/patches/gpui-component"
    ;;
  vendor)
    built
    mkdir -p "$root/vendor"
    rm -rf "$target.new"
    mv "$scratch/built" "$target.new"
    rm -rf "$target"
    mv "$target.new" "$target"
    echo "vendored gpui-component $GPUI_COMPONENT_VERSION into $target"
    ;;
esac
