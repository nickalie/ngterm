#!/usr/bin/env bash
# Vendor the GPUI crates ngterm patches (docs/plans/20261014-gpui-frontend.md, Technical Details > GPUI patches) into
# vendor/<crate> with build/patches/<crate> applied, for the workspace's [patch.crates-io]:
#   gpui-pre       the `ExternalSurface` payload of `PaintSurface` on Linux and `Window::paint_external_surface`, the
#                  dmabuf import capabilities of the GPU GPUI renders with (0001); `TextSystem::font_metrics`, a face's
#                  metrics as its font declares them (0002); `Window::paint_alpha_mask`, a coverage mask the caller
#                  rasterized, tinted like a glyph (0003); `TextSystem::font_strikeout`, a face's OS/2 strikeout
#                  metrics (0004); `aria_disabled` and `aria_has_popup`, an element's disabled state and popup for
#                  assistive technology (E2E coverage Task 6, 0005); no accessibility node under an invisible
#                  element, and a test window's accessibility a test can turn on (E2E coverage Task 7, 0006);
#                  platform IME coordinate push recording in tests (0007); an accessibility action a test sends to
#                  its window, as AT-SPI or UIA does (0008); a file drag from the system as mouse input, so that a
#                  drop after a key press reaches its target (0009); the families of a `FontFallbacks` that the user
#                  configured, so that the text system knows them from the ones of the app (0010); a press of assistive
#                  technology that runs the click listeners of its own control, and nothing under a layer that takes
#                  the pointer, which `on_a11y_press_behind` tells of the press (0011); the fallback fonts that come
#                  before the primary one, and whether a font has a character itself, for a first family without letters
#                  (0012); each cut and each wrap of a line between two grapheme clusters (0013); the painted shadows of a
#                  frame, for tests (0014); the changes drawn before text that no key event brings, so that the text goes
#                  to the element that has the focus now, and a test window that holds its frames (0015); the end of a
#                  composition before the app moves the focus, its text kept (0016); the frames of throttled synced
#                  animations at the ticks of their shared clock (0017)
#   gpui-pre-wgpu  the renderer's side of external surfaces (dmabufs imported through wgpu-hal Vulkan, acquired from
#                  the foreign queue family and copied on the GPU into a texture of its own; CPU pixels uploaded by
#                  damaged rectangles) and the Vulkan device opened with VK_EXT_image_drm_format_modifier and
#                  VK_EXT_queue_family_foreign, which wgpu does not enable itself (0001); the cosmic-text system's
#                  strikeout metrics read from the face's OS/2 table (0002); the color font for a cluster with an emoji
#                  selector or a skin tone and for an emoji by default, a text font for one with the text selector
#                  (0003); the installed fallback fonts without letters in the order of the config (0004); a variable
#                  font shaped, measured and drawn at the weight that the text asks for (0005)
#   gpui-pre-linux the native key behind each key event GPUI dispatches on Wayland and X11 (its XKB keycode, layout
#                  character and modifiers), which GPUI's `Keystroke` drops, for the terminal's physical-key bindings
#                  and the Kitty keyboard protocol, and a text/html clipboard offer beside or instead of the text
#                  (Task 14 of the plan, 0001); the Wayland displays' logical geometry from xdg-output, right at a
#                  fractional scale (Task 24, 0002); an X11 window's minimized and maximized state read back, and KWin's
#                  blur behind a blurred X11 window (Task 33, 0003); a new keymap reported as a keyboard layout
#                  change on X11 and Wayland even when the effective layout keeps its name, so a changed layout list
#                  reaches `on_keyboard_layout_change` (Task 29 of the upstream v0.38.1 sync, 0004); window bounds
#                  published to AccessKit on initialization and geometry changes (E2E coverage Task 4, 0005); the
#                  native key of a key with no symbols read on the effective layout, never `XKB_LAYOUT_INVALID`,
#                  which libxkbcommon before 1.8 indexes out of bounds with (0006); outward IME rectangle rounding and
#                  refresh sink tests, launcher/portal token sink tests (Ghostty v1.4.0 parity, 0007); per-MIME clipboard and primary selection reads, writes and
#                  type listings for the Kitty clipboard protocol on Wayland and X11 (0008); a modifier change
#                  on X11 noted while no window has the keyboard, so its release reaches the window focused since (0009); XKB's
#                  detectable autorepeat on X11, so a loaded server's autorepeats stay repeats (0010); each key release on X11,
#                  also one right before another (0011); the focus kept on X11 while another client grabs the keyboard
#                  (0012); the text read with the image beside it on X11 (0013); a file drag on X11 with its position in
#                  logical pixels, its list of files past 4096 bytes, taken one time in each drag and waited for at the
#                  drop, and no move at its exit (0014); a key held on X11 while the focus moves to another window of the
#                  app, whose next press there is an autorepeat (0015); each name in the TARGETS of an X11 copy gives
#                  data, MULTIPLE for the clipboard managers, and the HTML clipboard offer of 0001 removed: HTML goes
#                  with the per-MIME writes of 0008 (0016); the changes drawn before the text of an input method (0017)
#   gpui-pre-windows the native key behind each key event GPUI dispatches on Windows (its scan code, the layout's
#                  unshifted character, the modifiers with Shift and those the layout used up, the text before Ctrl
#                  transformations), which GPUI's `Keystroke` drops, for the terminal's physical-key bindings and the
#                  Kitty keyboard protocol (Task 4 of docs/plans/20261029-windows-support.md, 0001); `zoom`
#                  restoring a maximized window, as GPUI's other platforms toggle it (Task 8, 0002);
#                  `start_window_move` and `show_window_menu` for the app's own title bar over the hidden system one
#                  (0003); the clipboard opened again for a short time while another program holds it (0004); the side
#                  of each held modifier and the character of a console key record on the native key (0005); the
#                  accent of a pending dead key dropped when the app takes the next key (0006); a new cursor style shown
#                  under a resting pointer (0007); the changes drawn before the text of a `WM_CHAR` or an input
#                  method (0008)
#   gpui-pre-macos the platform lock released for a menu item whose tag names no action, which deadlocked the main
#                  thread on ngterm's own AppKit menu bar (0001); a pop-up window without a title bar opened as a
#                  borderless panel with a shadow, the quick terminal's (0002), at the floating level (0003);
#                  a modifier pressed again after the window lost the keyboard (0004); the press that
#                  activates the window told from each later one (0005); the changes drawn before the text of an input
#                  context (0006)
#
# Each source is the crates.io archive of GPUI_VERSION, verified against SHA256 below: the release's crates.io
# checksum (the `cksum` of its version's line in the crates.io index, https://index.crates.io/gp/ui/<crate>, also what
# a Cargo.lock without the [patch.crates-io] entries records). It is unpacked verbatim apart from its Cargo.lock (which
# pins nothing for a dependency) and, for gpui-pre, its examples/ directory (5 MB of demo programs and images no build
# of ours compiles; Cargo reads a dependency's [[example]] entries without looking for their files), then patched.
# Bump GPUI_VERSION and the sums together with gpui-kit's `gpui-pre` pin, run this, and check that the patches still
# apply.
#
# Usage: scripts/vendor-gpui.sh           (re)create vendor/gpui-pre, vendor/gpui-pre-wgpu, vendor/gpui-pre-linux,
#                                         vendor/gpui-pre-windows and vendor/gpui-pre-macos
#        scripts/vendor-gpui.sh --check   rebuild into a scratch dir and fail if a vendored crate differs
#        scripts/vendor-gpui.sh --diff    regenerate the last patch of each crate, build/patches/<crate>/NNNN-*.patch,
#                                         as the vendored tree against the crate with the earlier patches applied
#                                         (after editing vendor/; the patch's leading description is kept). A new
#                                         patch starts as a file holding only its description, numbered after the
#                                         others; edits that belong to an earlier patch go there by hand.
set -euo pipefail
shopt -s nullglob

GPUI_VERSION="0.3.14"
declare -A SHA256=(
  [gpui-pre]="ab22c23c1304a0b3f34f64568f59a4ce2abbfab3727273a90c66b37924d31089"
  [gpui-pre-wgpu]="2bbfee2ae183cf4bf5b1ee3a73f2b8fd726f0b78861b0c950308f6e9d0a33f2c"
  [gpui-pre-linux]="9515d52d8378c5dda95b3b2536d3d05ea2431bc25d1d8bb4cdeb32f21090f4a1"
  [gpui-pre-windows]="8badbaa4129a88e4d2fdaa1615fc61b2a59d4ebb2ac36e5de51f75598f0dd992"
  [gpui-pre-macos]="23eeb64494000782e17b0ae0ec2c402ba7d76e5918a6af4759e60094fc8d6dcf"
)
CRATES=(gpui-pre gpui-pre-wgpu gpui-pre-linux gpui-pre-windows gpui-pre-macos)

root="$(cd "$(dirname "$0")/.." && pwd)"

die() {
  echo "$*" >&2
  exit 1
}

mode=vendor
case "${1:-}" in
  "") ;;
  --check) mode=check ;;
  --diff) mode='diff' ;;
  -h | --help) sed -n '2,/^[^#]/s/^# \{0,1\}//p' "${BASH_SOURCE[0]}"; exit 0 ;;
  *) die "unknown argument: $1 (see --help)" ;;
esac

scratch="$(mktemp -d "${TMPDIR:-/tmp}/ngterm-gpui-XXXXXX")"
trap 'rm -rf "$scratch"' EXIT

# The verified, pruned crates.io source of $1, unpatched, in $scratch/pristine/$1.
pristine() {
  local crate="$1" archive sum
  archive="$scratch/$crate-$GPUI_VERSION.crate"
  curl -sSfL -A ngterm-dev --retry 5 --retry-all-errors --connect-timeout 30 --max-time 120 -o "$archive" \
    "https://static.crates.io/crates/$crate/$crate-$GPUI_VERSION.crate"
  sum="$(sha256sum "$archive" | cut -d' ' -f1)"
  [[ "$sum" == "${SHA256[$crate]}" ]] || die "$crate $GPUI_VERSION: sha256 $sum, expected ${SHA256[$crate]}"
  mkdir -p "$scratch/unpack" "$scratch/pristine"
  tar -xzf "$archive" -C "$scratch/unpack"
  mv "$scratch/unpack/$crate-$GPUI_VERSION" "$scratch/pristine/$crate"
  rm -f "$scratch/pristine/$crate/Cargo.lock"
  if [[ "$crate" == gpui-pre ]]; then
    rm -rf "$scratch/pristine/$crate/examples"
  fi
}

# The crate $1 with its patches applied, in $scratch/built/$1; with $2, only the patches before that one.
built() {
  local crate="$1" stop="${2:-}" patch
  mkdir -p "$scratch/built"
  cp -a "$scratch/pristine/$crate" "$scratch/built/$crate"
  for patch in "$root/build/patches/$crate"/*.patch; do
    [[ "$patch" == "$stop" ]] && break
    # -E: the patches have no dates, so patch would leave a deleted file empty
    patch -s -E -p1 -d "$scratch/built/$crate" <"$patch" || die "$(basename "$patch") does not apply to $crate $GPUI_VERSION"
  done
}

for crate in "${CRATES[@]}"; do
  pristine "$crate"
  target="$root/vendor/$crate"
  case "$mode" in
    diff)
      patches=("$root/build/patches/$crate"/*.patch)
      patch="${patches[-1]}"
      # $(...) drops the description's trailing blank lines; one blank line separates it from the diff
      description="$(sed -n '/^diff -ruN /q;/^--- a\//q;p' "$patch")"
      work="$scratch/diff/$crate"
      mkdir -p "$work"
      built "$crate" "$patch"
      mv "$scratch/built/$crate" "$work/a"
      cp -a "$target" "$work/b"
      {
        printf '%s\n\n' "$description"
        (cd "$work" && diff -ruN a b | sed -E 's/^(---|\+\+\+) ([ab]\/[^\t]*)\t.*/\1 \2/') || true
      } >"$patch.new"
      mv "$patch.new" "$patch"
      echo "regenerated $patch"
      ;;
    check)
      built "$crate"
      diff -r "$scratch/built/$crate" "$target" >&2 || die "vendor/$crate differs from $crate $GPUI_VERSION + build/patches/$crate"
      echo "vendor/$crate is $crate $GPUI_VERSION + build/patches/$crate"
      ;;
    vendor)
      built "$crate"
      mkdir -p "$root/vendor"
      rm -rf "$target.new"
      mv "$scratch/built/$crate" "$target.new"
      rm -rf "$target"
      mv "$target.new" "$target"
      echo "vendored $crate $GPUI_VERSION into $target"
      ;;
  esac
done
