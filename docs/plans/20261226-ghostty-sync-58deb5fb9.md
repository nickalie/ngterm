# Ghostty sync 83fb95624 -> 58deb5fb9 (vt-1.1.0)

## Overview

- Move the Ghostty pin of ngterm (`LIBGHOSTTY_VT_REV`) from `83fb95624b0439ee660c2679b43b38c8b63769cd` (v1.4.0,
  2026-10-27) to `58deb5fb92503433c9da25047f9e7932b0ef1a2c` (tag `vt-1.1.0`, 2026-12-10; 703 commits, 331 of them
  merges or direct commits on the main line). Then bring each Rust, Kotlin and Swift mirror of Ghostty's code to that
  revision, so that the terminal behaves and renders as Ghostty does there.
- Ghostty's CI state for the target is `none`: `resolve-rev.sh` found no check run on the commit. The user named the
  target, so the sync takes it. The checks of Task 1 are thus the only proof that this revision builds on each OS.
- The bump is Task 1, not a commit of its own. It is not mechanical: libghostty-vt 1.0 made its C ABI stable, and 59
  changed declarations are in use in `ngterm-ghostty-vt` (Task 1 has the list).
- The plan ports, in this order:
  1. the bump, the wrapper on the C ABI 1.1, the pin texts, the resources (all five apps, session server)
  2. the mouse encoder without its workaround (all five apps)
  3. Shift for the program's mouse, as the program asks (desktop, Android, iOS)
  4. the pointer shape that follows the modifiers (desktop)
  5. win32-input-mode for a local Windows pane (Windows desktop)
  6. win32-input-mode for the viewers of a Windows origin (desktop, Android, iOS, session server)
  7. the color font for emoji clusters (Linux desktop)
  8. the matcher of URLs and paths (desktop)
  9. the text of the terminal for screen readers (desktop)
  10. click to move the cursor at a prompt (desktop)
  11. the third click or tap that selects the whole line (Android, iOS)
  12. OSC 7 hosts, the order of a clear, a start directory without search permission (all, by the pane core)
  13. `copy-on-select` on macOS (macOS desktop)
  14. config values, the new key and the new action (desktop, headless server)
  15. the record of the new pin in the documents
- Not ported: Ghostty's own app chrome (GTK and macOS tabs, titlebars, update pill), its CLI, tmux control mode, Kitty
  drag and drop (Ghostty's own app ignores it too), its OpenGL and Metal code, font discovery, CI, i18n and packaging.

## Context

- Ghostty: `.upstream/ghostty` at the target. Diff: `git -C .upstream/ghostty diff 83fb95624..58deb5fb9`.
- Pins that move (`bump-pins.py`): the revision and its sha256, and the theme package (819 themes become 1243).
  Zig stays 0.17.0. The fonts stay.
- Patches (`patches-check.sh`): 0002 clean; 0003, 0004, 0005 and 0006 apply with an offset (rebase, no fuzz). No
  conflict, none is upstream.
- Patch 0007 (`0007-zsh-hangup-report.patch`) comes from the branch `team/zsh-hangup` (task 2456), which changes
  Ghostty's zsh integration and will probably land before the bump. It applies on the target with no change
  (`git apply --check`). That branch also edits the patches README, `docs/development.md`,
  `conformance/docs/rust-build.md` and `crates/ngterm-term/tests/hangup.rs`.
- Baseline: none, because the bump does not compile before the wrapper changes. A trial made the pins, the rebased
  patches, the library prefix, the bindings and the config keys with no error on Linux.
- Inherited with the library, no task needed:
  - sequences: DECIC, DECDC, DECBI, DECFI (#14884), the DECDSR answers, XTQMODKEYS, mode 9001 in the mode table
  - screen: soft wraps and prompt marks stay across IL and DL (#15309, #15327), the prompt redraw after a resize
    (#15199), many resize crashes, a skin tone modifier makes its cluster two cells wide (#15337)
  - Kitty graphics: the storage limit applies while the chunks arrive, a replaced image stays until its new data is
    complete (#15184)
  - snapshots and formatter: a pending wrap comes back (#14918, #15328), HTML links only for an allowlist of schemes
    (#15347)
  - the triple click of the desktop selects the whole row (55ddc3b6c, #15113)
- Already mirrored, no task needed:
  - the rest of a scroll below one cell stays: `crates/ngterm-gpui/src/terminal/mouse.rs`, `TerminalPointer.swift`,
    `TerminalInput.kt`
  - a child gets no file descriptor above stderr: `vendor/portable-pty/src/unix.rs` (`close_random_fds_except`)
  - runs stop at the last cell with text (#15288): `crates/ngterm-gpui/src/terminal/row_cache.rs`
  - each raw key has its W3C name: `crates/ngterm-gpui/src/terminal/keycodes.rs`
  - the text for screen readers on the phones: `TerminalView.kt` (`readAloud`) and `TerminalView+Reading.swift`
  - repeated spaces in a `direct:` command (#14950): `/bin/sh` and `command_shell` split them
- Deviations of ngterm that this sync meets:
  - `copy-on-select` on Windows stays `primary` (Ghostty: `none`). On macOS the deviation ends, because Ghostty now has
    the same default (Task 13).
  - `cursor-click-to-move` stays `false` by default (Task 10 makes `true` work).
  - Ghostty no longer installs its themes on Windows (#15149). ngterm keeps them there: its settings list them.
  - Upstream agterm owns tabs and window themes, so `window-close-tab-focus` and `set_window_theme` have no effect
    (Task 14).
  - The user deferred the 49 keys of `docs/backlog/implement-deferred-ghostty-config-keys.md` on 2026-10-17. They stay
    deferred.
- Backlog: Task 1 deletes `the-libghostty-vt-pin-trails-vt-1-0-0`, Task 10 deletes
  `cursor-click-to-move-needs-prompt-click-state`. `a-file-kitty-image-leaves-the-servers-cursor-behind` stays: the C
  API at the target still places no image that it could not load.

## Approach

- The parity contract is in `.claude/skills/libghostty-sync/references/areas.md`. The VT comes with the library. The
  mirrors match Ghostty's outcome (values, bytes, pixels) and name their Ghostty source. An official C API replaces a
  workaround of ngterm. Recorded deviations win over Ghostty.
- The Zig tests beside the changed code are the cases of the unit tests of each port.
- The lead runs each task through its own pipeline: one worker, review, QA, landing. Each task lands alone, and main
  works after each one. Do not use `plan-exec` for this plan.
- "Must have first" names the tasks that must be on main before the task starts. Tasks with no common file can run at
  the same time after Task 1. Tasks 8 and 12 can also land before Task 1. Tasks 3, 4 and 10 all change
  `crates/ngterm-gpui/src/terminal/mouse.rs`: run them in that order.
- **Phones** marks a task that changes `ngterm-mobile`, the Android app or the iOS app. The phone tasks 2170 to 2183 of
  the agterm sync v0.47.2 change the same code: agree on the order with them before the start.
- Size: S is up to about 150 changed lines, M up to about 600, L more than that. Generated files do not count.
- Checks follow AGENTS.md > Choosing checks. Machines: Windows work in the Windows VM, macOS and iOS work on the Mac,
  Android work on the emulator (`.claude/skills/libghostty-sync/references/machines.md`).

## Implementation Steps

### Task 1: Bump the Ghostty pin to vt-1.1.0

**Ghostty:** `include/ghostty/vt/*.h`, `src/terminal/c/*.zig`; #15068 to #15128, #15075, #15089, #15098, #15125
**ngterm side:** `build/pins.env`, `build/patches/ghostty-vt/`, `scripts/gen-ghostty-vt-bindings.sh` (its list of
types), `crates/ngterm-ghostty-vt-sys/{src/bindings.rs,tests/bindings.rs,tests/link.rs}`,
`crates/ngterm-core/src/ghostty_config/keys.rs`, `crates/ngterm-ghostty-vt/src/`,
`crates/ngterm-session/src/attach_tty/filter.rs`, `crates/ngterm-session/src/server/replies.rs`,
`conformance/tests/ui/test_selection.py`, `docs/development.md`, `docs/ghostty-config-parity.md`
**Apps:** all five and the session server
**Platforms:** macOS, Linux, Windows, Android, iOS: each one builds the library
**Must have first:** `team/zsh-hangup`, if it is close to its landing. If it is not on main yet, that branch rebases on
the bump instead: patch 0007 applies on both revisions.
**Size:** L
**Phones:** the Rust API of `ngterm-mobile` does not change. The two apps need a build and their tests.

What breaks with the new bindings. A trial `cargo check` gave 68 errors in the library `ngterm-ghostty-vt`, one more in
its unit tests, and one in the tests of `ngterm-ghostty-vt-sys`. It stopped there, so the integration tests of the
wrapper and the crates above it have no result yet. Each file is in `crates/ngterm-ghostty-vt/src/`:

| file | declarations |
|---|---|
| `format.rs` | gone: `GhosttyFormatterTerminalOptions`, `GhosttyFormatterTerminalExtra`, `GhosttyFormatterScreenExtra`; new signature: `ghostty_formatter_terminal_new` |
| `key.rs` | gone: `ghostty_key_encoder_setopt`, `ghostty_key_encoder_setopt_from_terminal`; the setters of the event return a result; `ghostty_key_event_set_utf8` takes a `GhosttyString`; `ghostty_key_encoder_encode` and `ghostty_focus_encode` write to `uint8_t *` |
| `mouse.rs` | gone: `ghostty_mouse_encoder_setopt`, `ghostty_mouse_encoder_setopt_from_terminal`; the setters, `reset` and `encode` have new signatures |
| `terminal.rs` | gone: `GhosttyTerminalCursorStyle` and its values, `GHOSTTY_SCROLL_VIEWPORT_*` (now `GHOSTTY_TERMINAL_SCROLL_VIEWPORT_*`); `ghostty_terminal_scroll_viewport` returns a result |
| `render.rs` | gone: `GHOSTTY_RENDER_STATE_CURSOR_VISUAL_STYLE_*` (now `GhosttyCursorStyle`); new fields: `GhosttyRenderStateCursor` |
| `render_images.rs` | gone: `GHOSTTY_RENDER_STATE_IMAGE_LAYER_*` (now masks of `GhosttyImageLayer`) |
| `kitty.rs` | gone: `GHOSTTY_KITTY_IMAGE_DATA_*` (now `GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_*`) |
| `search.rs` | gone: `GHOSTTY_SEARCH_OPT_SELECT_NEXT` and `_PREV` (now `ghostty_search_select_next` and `_prev`) |
| `effects.rs` | the callback payloads lost their `size` field: clipboard read and write, notification, progress, program status, semantic prompt |
| `cell.rs` | `GhosttyStyle` has no `size` and no field for each attribute: it has the bits of `GhosttyStyleFlags`; the tag of `GhosttyStyleColor` is `u8` |
| `grid.rs`, `selection.rs` | `GhosttyStyle`, `GhosttyGridRef` and `GhosttySelection` have no `size`; new signatures of `ghostty_grid_ref_graphemes` and `ghostty_grid_ref_hyperlink_uri` |
| `shape.rs` | a test uses a negative enum value, which `c_uint` does not have |
| `paste.rs` | new signature of `ghostty_terminal_paste` |
| `../../ngterm-ghostty-vt-sys/tests/bindings.rs` | gone: `GhosttyKittyPlacementLayer`; new signature: `ghostty_key_event_set_mods` |

Each of the 81 C enums is `c_uint` now (it was `c_int`), and most option enums start with `*_INVALID = 0`.

- [ ] Pins: `python3 -I .claude/skills/libghostty-sync/scripts/bump-pins.py --apply 58deb5fb9` and
  `bash .claude/skills/libghostty-sync/scripts/patches-check.sh --rebase 58deb5fb9`. Then
  `scripts/build-ghostty-vt.sh`, `scripts/gen-ghostty-vt-bindings.sh`, `scripts/gen-ghostty-config-keys.sh`.
- [ ] The text of the pin in `build/pins.env`, `docs/development.md` (Native dependencies) and
  `conformance/docs/rust-build.md` says what it follows now: the newest `vt-*` tag, a release of the library, not the
  latest release of the Ghostty app. Say that the revision is on Ghostty's main between the app releases v1.4.0 and
  1.5.0, and what each resource gets from it:
  - terminfo: the same capabilities as v1.4.0, with the description `Ghostty terminal emulator`
  - themes: the package that `build.zig.zon` names there (1243 files). `Zenbones Light` is gone, 20 themes have new
    colors
  - shell integration: v1.4.0's scripts with the nushell fix for an unset `GHOSTTY_SHELL_FEATURES` (#15495)
  - config keys: also keys that no Ghostty app release has yet (`window-close-tab-focus`, since 1.5.0)
- [ ] The skill `libghostty-sync` with no target asks for the latest app release, which is now behind the pin. Make `vt`
  (the newest `vt-*` tag) its default in `SKILL.md` and `resolve-rev.sh`.
- [ ] The wrapper on the new C API, as the table lists. Keep the Rust API of `ngterm-ghostty-vt`.
- [ ] Scrollback, which the compiler does not show: a null `GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES` now gives the
  default of 10,000 bytes, not "no limit". `Terminal::set_scrollback_limits` sends `usize::MAX` for `None`.
  `scrollback_limits_round_trip` (`tests/effects.rs`) is red without this. Compare each other null value that the
  wrapper sends with the text of `terminal.h`.
- [ ] Patch 0005 appends `pw` and `origin` to the two clipboard payloads. Upstream froze these structs with no `size`,
  so the size check in `clipboard_write` and `clipboard_read` goes. `tests/bindings.rs` asserts the layout.
- [ ] The attach client: the library now answers XTQMODKEYS (`CSI ? Ps m`), so the server answers it. Add this query to
  `classify_csi` in `filter.rs`, else the outer terminal answers a second time. Add the new DECDSR questions and
  XTQMODKEYS to the lists in the docs of `filter.rs` and `server/replies.rs`.
- [ ] The tests that follow Ghostty's new behavior: the triple click selects the whole row. In
  `test_selection.py` the line starts at column 4, so its copy starts with four spaces. Correct the module text there.
  Unit tests of `ngterm-term` and `ngterm-gpui` can change for the same reason.
- [ ] Tests for new behavior that ngterm depends on: one answer to `CSI ? 4 m` and to each new DECDSR question through
  an attach (`crates/ngterm-session/tests/replies.rs`); a snapshot of a full row keeps its pending wrap; HTML text gives
  no link for a `javascript:` target.
- [ ] An update of a live session server from the old pin to the new one: the session keeps its screen, its history and
  its modes. The snapshot of a pane in a ConPTY now has mode 9001: no viewer sends it to its outer terminal.
- [ ] The patches README: the `base:` line of each patch, and each verification block again (0002 to 0007).
- [ ] Delete `docs/backlog/the-libghostty-vt-pin-trails-vt-1-0-0.md` with the `workflow:backlog` skill. Each of its
  statements is correct at the target.
- [ ] Checks: the bindings with `--check`; `cargo test` and clippy of `ngterm-ghostty-vt-sys`, `ngterm-ghostty-vt`,
  `ngterm-core`, `ngterm-term`, `ngterm-session`, `ngterm-gpui`, `ngterm-mobile`, `ngterm-headless`; conformance:
  `tests/ui/test_selection.py`, `tests/protocol/test_config_diagnostics.py`, `tests/protocol/test_font_theme.py`, and
  the live session, search, clipboard and Kitty graphics cases. A build and the unit tests on Windows, macOS, Android
  and iOS, because Ghostty's CI gave no result for this revision.

### Task 2: Remove the workaround of the mouse encoder (#15317)

**Ghostty:** `include/ghostty/vt/mouse/encoder.h`, `src/terminal/c/mouse_encode.zig` and its test of the last cell
**ngterm side:** `crates/ngterm-ghostty-vt/src/mouse.rs` (modify)
**Apps:** all five (they send the mouse through the pane core)
**Platforms:** same on all three
**Must have first:** Task 1
**Size:** S

- [ ] `ghostty_mouse_encoder_set_from_terminal` keeps the last cell now. Sync the encoder before each event, and delete
  the cache (`MOUSE_MODES`, `modes`, `geometry`) that prevented the sync.
- [ ] Tests: two motions in one cell give one report with a sync between them; a change of the tracking mode or of the
  grid size has an effect on the next event.
- [ ] Checks: unit tests of `ngterm-ghostty-vt` and `ngterm-term`, the mouse cases of the conformance suite.

### Task 3: Give Shift to the program that asks for it (XTSHIFTESCAPE)

**Ghostty:** `src/Surface.zig` (`mouseShiftCapture`), `include/ghostty/vt/terminal.h`
(`GHOSTTY_TERMINAL_DATA_MOUSE_SHIFT_CAPTURE`)
**ngterm side:** `crates/ngterm-ghostty-vt/src/terminal.rs`, `crates/ngterm-term/src/pane.rs`,
`crates/ngterm-gpui/src/terminal/mouse.rs`, `crates/ngterm-mobile/src/api/pane.rs`, Android `TerminalMouse.kt`, iOS
`TerminalPointerGestures.swift` (modify)
**Apps:** desktop, Android, iOS
**Platforms:** same on all three
**Must have first:** Task 1
**Size:** M
**Phones:** yes, overlap with 2170 to 2183

- [ ] The rule of Ghostty: `mouse-shift-capture = never` keeps Shift for the user, `always` gives it to the program.
  With `false` and `true`, the program's last `CSI > Ps s` decides. With no request, the config value decides.
  `shift_capture()` in `mouse.rs` reads only the config now.
- [ ] The phones have no config key: they take the rule of `false`. Today they always keep Shift for the user.
- [ ] Tests: the four values with no request, with `CSI > 0 s` and with `CSI > 1 s`; a Shift click under tracking on
  each phone, with and without the request.
- [ ] Checks: unit tests of the crates; the Kotlin and Swift tests of the two input files.

### Task 4: The pointer shape follows the modifiers (f4686582e, #15318)

**Ghostty:** `src/surface_mouse.zig` (tests `keyToMouseShape` and `modsToMouseShape`), `src/Surface.zig`
(`mouseModsChanged`)
**ngterm side:** `crates/ngterm-gpui/src/terminal/mouse.rs`, `input_tests.rs` (modify)
**Apps:** desktop. The phone apps show no pointer shape of a terminal.
**Platforms:** block selection is Option on macOS, and Ctrl or Super with Alt on Linux and Windows
**Must have first:** Task 3 (it changes `shift_capture()` in the same file)
**Size:** S

- [ ] With no mouse tracking: the keys of a block selection give a crosshair, Shift gives the text beam.
- [ ] With mouse tracking: Shift with these keys gives a crosshair, Shift gives the text beam, all else gives the shape
  of the program.
- [ ] Over a link the hand stays. A release of the keys, or a mouse event with other modifiers, gives the shape of the
  program again.
- [ ] `rectangle()` starts a block selection on macOS with Option alone, as Ghostty's `isRectangleSelectState`.
- [ ] Tests: each case of the two Zig tests, on each form of the block keys.
- [ ] Checks: unit tests of `ngterm-gpui`, `test_selection.py`.

### Task 5: win32-input-mode for a local Windows pane

**Ghostty:** `src/input/win32.zig`, `src/input/key_encode.zig`, `include/ghostty/vt/key/encoder.h`
(`GHOSTTY_KEY_ENCODER_OPT_WIN32_INPUT`), `key/event.h` (`ghostty_key_event_set_win32`)
**ngterm side:** `crates/ngterm-ghostty-vt/src/key.rs`, `crates/ngterm-term/src/{input,pane}.rs`,
`crates/ngterm-gpui/src/terminal/{input,keyboard}.rs`, `crates/ngterm-pty/src/windows/actor.rs`, `docs/development.md`
(modify)
**Apps:** desktop. The phones and remote panes are Task 6.
**Platforms:** Windows only; no change on macOS and Linux
**Must have first:** Task 1
**Size:** L

- [ ] While the console host has mode 9001 set, each press, repeat and release goes as
  `CSI Vk ; Sc ; Uc ; Kd ; Cs ; Rc _`. A program that reads key records then gets the correct key, with its modifiers
  and its release. Today a pane sends legacy bytes (`PaneConfig::legacy_keys`), which lose these.
- [ ] Set the option after each `ghostty_key_encoder_set_from_terminal`, which resets it. The Kitty flags win over the
  option in the library, and ConPTY cannot parse them, so the pane still clears them.
- [ ] The virtual key, the scan code, the extended bit and the character come from the native key event of GPUI
  (`gpui_windows::NativeInput`), so a layout that is not US gives its own key.
- [ ] `free_held_keys` and the key-up after a resize (`actor.rs`) stay for bytes that are no key event: pastes, IME text
  and input of `session.type`. Delete what no path needs then.
- [ ] A console host that does not set mode 9001 keeps the legacy bytes.
- [ ] Tests: the Zig cases of `win32.zig` that go through the wrapper; in the VM a program that reads key records gets
  Esc, Shift+Tab, Ctrl+C, Alt+letter, a dead key and AltGr, with their releases; Git Bash after a resize.
- [ ] Checks: unit tests on Linux; build, clippy, tests of `ngterm-pty` and `ngterm-term` in the Windows VM.

### Task 6: win32-input-mode for the viewers of a Windows origin

**Ghostty:** the same files as Task 5
**ngterm side:** `crates/ngterm-core/src/remote/origin.rs` (`needs_legacy_keys`),
`crates/ngterm-session/src/attach_tty/filter.rs`, the attach protocol of `ngterm-session`,
`crates/ngterm-gpui/src/{deck,overlay}.rs`, `crates/ngterm-mobile/src/pane.rs`, `docs/development.md` (modify)
**Apps:** desktop, Android, iOS as viewers; the session server and its attach client
**Platforms:** a viewer on each OS; the origin is Windows
**Must have first:** Task 5
**Size:** L
**Phones:** yes, overlap with 2170 to 2183

- [ ] The attach client on the origin says after its Hello that its console reads key records, in the form of
  `Message::ApcInput`. A viewer sends them only then. An older origin gets the legacy bytes, as now.
- [ ] A viewer that has no native key code (macOS, Linux, the phones) sends what the encoder derives from the key and
  its text.
- [ ] `filter.rs` still drops mode 9001 from what goes to the outer terminal of `ngtermctl live attach`.
- [ ] Tests: the capability in both directions between an old and a new side; the bytes of Esc, Shift+Tab and Alt+letter
  from a viewer; the overlay of a job on a Windows origin.
- [ ] Checks: unit tests of `ngterm-core`, `ngterm-session`, `ngterm-mobile`; one attach from Linux to the Windows VM.

### Task 7: The color font for emoji clusters (#15338)

**Ghostty:** `src/font/shaper/run.zig`; tests `shape emoji modifier implies emoji presentation`,
`shape emoji modifier without a color font`
**ngterm side:** `vendor/gpui-pre-wgpu/src/cosmic_text_system.rs` through its patch directory in `build/patches/`,
`crates/ngterm-gpui/src/terminal/{element,row_cache,tests}.rs` (modify)
**Apps:** desktop. The text systems of Android and iOS choose the font for the whole cluster.
**Platforms:** Linux. CoreText and DirectWrite choose for the cluster: add the test there, and change code only if it is
red.
**Must have first:** Task 1 (it makes the cluster two cells wide)
**Size:** M

- [ ] First a red test on Linux: a text font that has the base character comes before the color font in the fallback
  list. No code of ngterm reads U+FE0E, U+FE0F or a skin tone modifier for the font now.
- [ ] A cluster with U+FE0F or with a skin tone modifier (U+1F3FB to U+1F3FF) takes the color font. A cluster with
  U+FE0E takes the text font.
- [ ] With no color font on the system, the text font draws the cluster: no empty cell.
- [ ] Checks: unit tests of `ngterm-gpui` and of the vendored crate, `scripts` that compare `vendor/` with its patches.

### Task 8: The matcher of URLs and paths (#15324, #14905)

**Ghostty:** `src/config/url.zig`, test `url regex`
**ngterm side:** `crates/ngterm-gpui/src/terminal/links.rs` (modify)
**Apps:** desktop. The phones open only OSC 8 links.
**Platforms:** same on all three
**Must have first:** none in code. After Task 1 is better, because the module names the pin.
**Size:** S

- [ ] A path does not take a last `.`, `:`, `;`, `!` or `?`: `/etc/hosts.` gives `/etc/hosts`. The names `..`, `/tmp/..`
  and `~/.` stay whole. `see foo/bar.` gives no link.
- [ ] The IPv6 part has no nested repeat, so a long bracket with no end costs no time.
- [ ] Both forms change: the constants from `url.zig` and ngterm's `bounded()` form.
- [ ] Tests: the new and changed cases of `url regex` in `CASES` and `NO_MATCH`, for both forms.
- [ ] Checks: unit tests of `ngterm-gpui`.

### Task 9: The text of the terminal for screen readers (#13779)

**Ghostty:** `src/a11y/text.zig` (11 tests `a11y text: …`), `src/a11y/offsets.zig` and its tests,
`src/apprt/gtk/class/surface_a11y.zig`
**ngterm side:** `crates/ngterm-term/src/accessible_text.rs` (create), `crates/ngterm-gpui/src/terminal/element.rs`,
`crates/ngterm-gpui/src/terminal.rs` (modify), a case in `conformance/tests/ui/` (create)
**Apps:** desktop. Android and iOS have it already.
**Platforms:** one path through GPUI's AccessKit tree for macOS, Linux (AT-SPI) and Windows (UIA)
**Must have first:** Task 1
**Size:** L

- [ ] The text of the viewport has one line for each row, also for a blank row. Trailing blanks go, spaces that the
  program printed stay. Blanks inside a row are spaces.
- [ ] Each character has its number of columns: two for a wide one, none for a combining mark.
- [ ] The caret is at the character under the cursor. Past the end of the text it is at the end of its row. It follows
  its row when the user scrolls back.
- [ ] The selection of the terminal is the selection of the text.
- [ ] `TerminalElement` gives the text with `a11y_role` and `a11y_synthetic_children`, one text run for each row. Build
  it only when GPUI builds an accessibility tree, so that a busy program costs nothing with no screen reader.
- [ ] Tests: the cases of `text.zig` and `offsets.zig` in `ngterm-term`; a conformance case that reads the text of a
  pane through AT-SPI.
- [ ] Checks: unit tests; the new case on Linux; the tree on macOS and on Windows with the inspector of each OS.

### Task 10: Click to move the cursor at a prompt (1cc29db48)

**Ghostty:** `src/Surface.zig` (`maybePromptClick`), `src/terminal/Screen.zig` (`promptClickMove`, `promptClickLine`,
`ignoreCellForPromptClick`; 20 tests `Screen: promptClickMove …`), `src/terminal/Terminal.zig` (`.prompt_start`)
**ngterm side:** `crates/ngterm-ghostty-vt/src/scan.rs`, `crates/ngterm-term/src/pane.rs`,
`crates/ngterm-gpui/src/terminal/mouse.rs` (modify), `crates/ngterm-term/src/prompt_click.rs` (create)
**Apps:** desktop. No config key reaches the phones, and a tap there opens the keyboard.
**Platforms:** same on all three
**Deviation:** the default of `cursor-click-to-move` stays `false`
**Must have first:** Task 4 (same file)
**Size:** L

- [ ] The C API of vt-1.1.0 has no click state of the prompt. The stream scanner, which already watches the clipboard
  reads, keeps the options `click_events=1|2` and `cl=line|m|v|w` of the last OSC 133 prompt start for each screen.
- [ ] The cell under the cursor replaces the pen of the cursor, which the C API does not give.
- [ ] `cl=line`: a click sends arrow keys, counted over the input cells of the prompt and its wrapped rows. A wide
  character counts one time.
- [ ] `click_events`: a click sends one SGR press, absolute or relative to the prompt row.
- [ ] No move for a drag, a selection, a click before the prompt, a cursor that is not at a prompt, or a release whose
  press went to the program (#14710).
- [ ] Tests: the 20 Zig cases; the tests of `input_tests.rs` with `cursor-click-to-move = true` stay green.
- [ ] Delete `docs/backlog/cursor-click-to-move-needs-prompt-click-state.md` with the `workflow:backlog` skill.
- [ ] Checks: unit tests of the three crates, the mouse cases of the conformance suite.

### Task 11: The third tap or click selects the whole line on the phones (55ddc3b6c, #15113)

**Ghostty:** `src/terminal/SelectionGesture.zig`; test `SelectionGesture triple-click keeps indentation`
**ngterm side:** `crates/ngterm-ghostty-vt/src/selection.rs`, `crates/ngterm-term/src/selection.rs`,
`crates/ngterm-term/tests/selection.rs`, `crates/ngterm-mobile/src/api/pane_tests.rs`, the fakes and tests of the two
apps that expect a trimmed line (modify)
**Apps:** Android and iOS. The desktop gets it with Task 1.
**Platforms:** same on both
**Must have first:** Task 1
**Size:** S
**Phones:** yes, overlap with 2170 to 2183

- [ ] `select_line` takes the line from column 0 to the last column, across soft wraps and inside its prompt marks, also
  for a blank row. `ghostty_terminal_select_line` with a null list still trims, and it has no value for "no trim": use
  the gesture API with three presses, as the desktop does.
- [ ] Tests: a line with indentation keeps it in the copied text; a blank row is selected.
- [ ] Checks: unit tests of the three crates, the Kotlin and Swift selection tests.

### Task 12: OSC 7 hosts, the order of a clear, the start directory

**Ghostty:** `src/termio/stream_handler.zig` (tests `osc7Host accepts hostnames that are not RFC 1123`,
`osc7Host requires a host`), `src/termio/Termio.zig` (`clearScreen`), `src/apprt/embedded.zig`; #14971, b3210e27a,
#15518
**ngterm side:** `crates/ngterm-term/src/{pwd,actions,launch}.rs`, `crates/ngterm-core/src/restore/spawn_plan.rs`
(modify)
**Apps:** all five and the session server, by the pane core and the server
**Platforms:** the directory check is for macOS and Linux
**Must have first:** none in code. After Task 1 is better, because the modules name the pin.
**Size:** M

- [ ] OSC 7: the host is the decoded text of the URI. Only a missing host or one of more than 255 bytes is refused, so a
  computer whose name has an underscore reports its directory. The comparison with the local name stays.
- [ ] Clear at a prompt: `CSI 2 J`, then `CSI 3 J`. ED 2 at a prompt moves the screen into the history, so the history
  goes last. No row of the old screen stays in it.
- [ ] A start directory that the user cannot search falls back to `working-directory`, else the program does not start.
  A directory that the user can only search is correct, as now.
- [ ] Tests: the Zig cases in `pwd.rs`; no history after `session.clear` at a prompt; a directory with mode 0600 (skip
  the test for root).
- [ ] Checks: unit tests of `ngterm-term` and `ngterm-core`, the clear and directory cases of the conformance suite.

### Task 13: `copy-on-select` on macOS follows Ghostty (#15147)

**Ghostty:** `src/config/Config.zig`; tests `copy-on-select default uses the selection clipboard on Linux and macOS`,
`compatibility: copy-on-select true and false`
**ngterm side:** `crates/ngterm-core/src/ghostty_config/{mod,model,tests,counts_tests}.rs`, `docs/development.md` (The
selection clipboard), `conformance/docs/rust-build.md`, `README.md` (modify)
**Apps:** desktop
**Platforms:** macOS changes. Windows keeps its own default (`primary`), Linux stays.
**Must have first:** Task 1
**Size:** S

- [ ] `CopyOnSelect::default()` is `primary` on Linux and macOS, `none` elsewhere. The line that ngterm adds
  (`SELECTION_DEFAULT`) stays for Windows only.
- [ ] `copy-on-select = true` is `primary` on Linux, FreeBSD and macOS, `clipboard` elsewhere. For a macOS user with an
  explicit `true`, a selection no longer replaces the system clipboard.
- [ ] The documents: the difference from upstream agterm for `true` is now on Windows only.
- [ ] Tests: the two Zig cases for each OS.
- [ ] Checks: unit tests of `ngterm-core` on Linux; on macOS and Windows in CI.

### Task 14: Config values, the new key and the new action

**Ghostty:** `src/cli/CommaSplitter.zig` (#14876), `src/config/command.zig` (#14921), `src/config/Config.zig` (#14370),
`src/input/Binding.zig` (#14208), and their tests
**ngterm side:** `crates/ngterm-core/src/ghostty_config/{validate,counts_tests,binds_tests}.rs`,
`crates/ngterm-core/src/ghostty_config/binds/action.rs`, `scripts/gen-ghostty-config-keys.sh` with `keys.rs`,
`docs/ghostty-config-parity.md` (modify)
**Apps:** desktop and the headless server. The phones read no Ghostty config.
**Platforms:** same on all three
**Deviation:** agterm owns tabs and window themes
**Must have first:** Task 1
**Size:** M

- [ ] `\u{…}` in a list value: a letter digit counts 10 to 15. `skip_unicode_digits` copies the old fault of Ghostty,
  so it accepts values over U+10FFFF now. Correct its comment.
- [ ] `command` and `initial-command` with `direct:` or `shell:` and nothing after it give a "value required"
  diagnostic. The two keys have no check of their value now (`Kind::Opaque`).
- [ ] The action `set_window_theme` with `config`, `system`, `light` or `dark` is known and has no effect, as the other
  actions of Ghostty's app. Another value gives a diagnostic. Today each use gives one.
- [ ] `window-close-tab-focus` gets its row in `docs/ghostty-config-parity.md` (category 3), with the new counts.
  `toggle_background_opacity` is no longer for macOS only.
- [ ] Tests: the Zig cases; the count of diagnostics for each new value.
- [ ] Checks: unit tests of `ngterm-core`, `tests/protocol/test_config_diagnostics.py`.

### Task 15: Record the new pin in the docs

**ngterm side:** `docs/development.md`, `conformance/docs/rust-build.md`, `build/patches/ghostty-vt/README.md`,
`docs/backlog/` (modify)
**Apps:** none
**Must have first:** all tasks above
**Size:** S

- [ ] The three documents say what the pin brought and what ngterm does now: key records on Windows, the text for
  screen readers, prompt clicks, the Shift rule. Remove the texts about the legacy keys that are no longer correct.
- [ ] `a-file-kitty-image-leaves-the-servers-cursor-behind.md` gets a line for the new check: the C API of vt-1.1.0
  still places no image that it could not load.
- [ ] Each file of the review checklist had its review in a task above. The ones that name a revision name the new one.
