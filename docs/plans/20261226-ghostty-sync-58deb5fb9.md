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

- Ghostty: the read-only clone `/home/nick/develop/projects/my/ngterm/.upstream/ghostty` at the target. A worktree has
  no `.upstream`. Diff: `git -C <clone> diff 83fb95624..58deb5fb9`. With no clone, run
  `bash .claude/skills/libghostty-sync/scripts/prepare-ghostty.sh`.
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
  - text that an input method commits at the release of a key (#15246): `replace_text_in_range` in
    `crates/ngterm-gpui/src/terminal/keyboard.rs` sends it with no key event
  - a font that has no file does not blank its row (#15216): GPUI loads the fonts
  - the text for screen readers on the phones: `TerminalView.kt` (`readAloud`) and `TerminalView+Reading.swift`
  - repeated spaces in a `direct:` command (#14950): `/bin/sh` and `command_shell` split them
- Files of the review checklist and changed files of Ghostty that have no task of their own:
  - Task 1 covers all files of `crates/ngterm-ghostty-vt` and `crates/ngterm-ghostty-vt-sys`: the wrapper, its tests,
    and `zig_build.rs`, which builds the library. `crates/ngterm-session/src/server/snapshot.rs` changes only by the
    pending wrap of a full row, which a test of Task 1 holds.
  - `ghostty_config/binds.rs`: the only new action is in Task 14. `ghostty_config/launching.rs`: `path.zig` got only a
    limit for the length of a path.
  - `crates/ngterm-gpui/src/terminal/background/tests.rs`: the shaders and the options of the background image are the
    same at the two revisions.
  - Fonts and renderer (`SharedGrid.zig`, `discovery.zig`, `shaper/{coretext,harfbuzz}.zig`, `Metal.zig`,
    `OpenGL.zig`, the shaders with #14967): GPUI has its own shaper, glyph atlas and shaders. Only `run.zig` has a rule
    that ngterm must copy (Task 7).
  - `apprt/{action,surface}.zig` and `input/command.zig`: `set_window_theme` (Task 14), and the mailbox of Ghostty's
    app.
  - `cli/*`, `os/{cf_release_thread,flatpak,i18n,passwd}.zig`, `termio/mailbox.zig`: ngterm does not have this code.
- Deviations of ngterm that this sync meets:
  - `copy-on-select` on Windows stays `primary` (Ghostty: `none`). On macOS the deviation ends, because Ghostty now has
    the same default (Task 13).
  - `cursor-click-to-move` stays `false` by default (Task 10 makes `true` work).
  - Ghostty no longer installs its themes on Windows (#15149). ngterm keeps them there: its settings list them.
  - Upstream agterm owns tabs and window themes, so `window-close-tab-focus` and `set_window_theme` have no effect
    (Task 14).
  - `selection-word-chars` with bytes that are not UTF-8 (#14879): Ghostty gives a diagnostic. ngterm reads the file
    with replacement characters, so it gives none and does not stop. This was so before, and it stays.
  - The recorded deviations in `docs/development.md`, `conformance/docs/rust-build.md` and
    `build/patches/ghostty-vt/README.md` stay. A task can change only the ones that this plan names.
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

This task cannot be divided. The pins, the patches, the bindings, the wrapper, the scrollback value and the attach
filter are correct only together. Make one commit for each: pins with patches and generated files, wrapper, filter,
tests, docs. The default target of the skill is in Task 15, because no code needs it.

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
| `render.rs` | gone: `GHOSTTY_RENDER_STATE_CURSOR_VISUAL_STYLE_*` (now `GhosttyCursorStyle`, same values); `GhosttyRenderStateCursor` keeps its fields, only the type of `visual_style` is new |
| `render_images.rs` | gone: `GHOSTTY_RENDER_STATE_IMAGE_LAYER_*` (now `GHOSTTY_IMAGE_LAYER_*`, same values 0, 1, 2; do not use the `_MASK_` macros here) |
| `kitty.rs` | gone: `GHOSTTY_KITTY_IMAGE_DATA_*` (now `GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_*`); `DATA_PTR` and `DATA_LEN` are one key, `PIXELS` |
| `search.rs` | gone: `GHOSTTY_SEARCH_OPT_SELECT_NEXT` and `_PREV` (now `ghostty_search_select_next` and `_prev`) |
| `effects.rs` | the callback payloads lost their `size` field: clipboard read and write, notification, progress, program status, semantic prompt |
| `cell.rs` | `GhosttyStyle` has no `size` and no field for each attribute: it has the bits of `GhosttyStyleFlags`; the tag of `GhosttyStyleColor` is `u8` |
| `grid.rs`, `selection.rs` | `GhosttyStyle`, `GhosttyGridRef` and `GhosttySelection` have no `size`; new signatures of `ghostty_grid_ref_graphemes` and `ghostty_grid_ref_hyperlink_uri` |
| `shape.rs` | a test uses a negative enum value, which `c_uint` does not have |
| `paste.rs` | new signature of `ghostty_terminal_paste` |
| `../../ngterm-ghostty-vt-sys/tests/bindings.rs` | gone: `GhosttyKittyPlacementLayer`; new signature: `ghostty_key_event_set_mods` |

Each of the 81 C enums is `c_uint` now (it was `c_int`), and most option enums start with `*_INVALID = 0`.

What changes with **no** compile error. A `void *` or a default hides each of these, so each one needs its item below:

| subject | old revision | new revision | what the wrapper does |
|---|---|---|---|
| `GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES`, null | no limit | 10,000 bytes | sends `usize::MAX` for `None` |
| Kitty image `PIXELS` | a pointer and a length, two keys | one `GhosttyString` | reads into a `GhosttyString`; a `*const u8` output is a write past the variable |
| a new formatter | the options struct had each value | trim is on, format is plain, unwrap is off | sets all five options on each formatter and checks each result |
| `ghostty_key_event_set_utf8` | no copy of the text | no copy of the text | keeps the text until after the encode, then clears it |
| device attributes, callback gives `false` | no answer | the default answer of the library | the text of `Effects::device_attributes` says it; each product handler gives `Some` |
| an unknown option or data key, Kitty graphics not built | `INVALID_VALUE` or `NO_VALUE` | `GHOSTTY_UNSUPPORTED` (-8) | a new variant of `Error`; the `NO_VALUE` branches of `kitty.rs` |
| a setter (events, encoders, `scroll_viewport`) | no result | a result | does not drop it |
| a sized struct with bytes after its end that are not zero | accepted | refused | starts from zeroed memory, as now |
| `CSI ? Ps m` (XTQMODKEYS) | no answer | an answer | the filter of the attach client (item below) |

Compared and equal: the values of the mouse and key enums, the cursor styles, the image layers, `GhosttySgrUnderline`
(which `cell.rs` copies as numbers) and the color tags; the null values of the colors, the palette, the terminfo name,
the line limit of the scrollback and the temporary file medium.

- [x] Pins: `python3 -I .claude/skills/libghostty-sync/scripts/bump-pins.py --apply 58deb5fb9` and
  `bash .claude/skills/libghostty-sync/scripts/patches-check.sh --rebase 58deb5fb9`. Then
  `scripts/build-ghostty-vt.sh`, `scripts/gen-ghostty-vt-bindings.sh`, `scripts/gen-ghostty-config-keys.sh`.
- [x] The text of the pin in `build/pins.env`, `docs/development.md` (Native dependencies) and
  `conformance/docs/rust-build.md` says what it follows now: the newest `vt-*` tag, a release of the library, not the
  latest release of the Ghostty app. Say that the revision is on Ghostty's main between the app releases v1.4.0 and
  1.5.0, and what each resource gets from it:
  - terminfo: the same capabilities as v1.4.0, with the description `Ghostty terminal emulator`
  - themes: the package that `build.zig.zon` names there (1243 files). `Zenbones Light` is gone, 20 themes have new
    colors. 78 names are not portable as file names: these files get other names, and an index gives the real ones
    (`name_themes_portably` in `scripts/lib/native.sh`, `crates/ngterm-core/src/theme_files.rs`)
  - shell integration: v1.4.0's scripts with the nushell fix for an unset `GHOSTTY_SHELL_FEATURES` (#15495)
  - config keys: also keys that no Ghostty app release has yet (`window-close-tab-focus`, since 1.5.0)
- [x] The wrapper on the new C API, as the table lists. Keep the Rust API of `ngterm-ghostty-vt`.
- [x] Scrollback, which the compiler does not show: a null `GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES` now gives the
  default of 10,000 bytes, not "no limit". `Terminal::set_scrollback_limits` sends `usize::MAX` for `None`.
  `scrollback_limits_round_trip` (`tests/effects.rs`) is red without this.
- [x] Each other line of the table of silent changes, with a test that is red without the correction: the pixels of an
  image (pointer and length), text with trailing blanks through each formatter of the wrapper, a key event after the
  text of the one before it is gone, the name of the `GHOSTTY_UNSUPPORTED` error.
- [x] `render_images.rs`: a layer that the wrapper does not know is an error, not `AboveText`. That default hides a
  wrong constant.
- [x] Patch 0005 appends `pw` and `origin` to the two clipboard payloads. Upstream froze these structs with no `size`,
  so the size check in `clipboard_write` and `clipboard_read` goes. `tests/bindings.rs` asserts the layout.
- [x] The attach client: the library now answers XTQMODKEYS (`CSI ? Ps m`), so the server answers it. Add this query to
  `classify_csi` in `filter.rs` (`m` with the prefix `?`), else the outer terminal answers a second time. This cannot
  land before the bump: with the old library, nobody answers then. The filter drops each `CSI ? Ps n` already, so the
  new DECDSR questions change only the lists in the docs of `filter.rs` and `server/replies.rs`.
- [x] The tests that follow Ghostty's new behavior: the triple click selects the whole row. In
  `test_selection.py` the line starts at column 4, so its copy starts with four spaces. Correct the module text there.
  Unit tests of `ngterm-term` and `ngterm-gpui` can change for the same reason.
- [x] Tests for new behavior that ngterm depends on: one answer to `CSI ? 4 m` and to each new DECDSR question through
  an attach (`crates/ngterm-session/tests/replies.rs`); a snapshot of a full row keeps its pending wrap; HTML text gives
  no link for a `javascript:` target.
- [x] An update of a live session server from the old pin to the new one: the session keeps its screen, its history and
  its modes. The snapshot of a pane in a ConPTY now has mode 9001: no viewer sends it to its outer terminal.
- [x] The patches README: the `base:` line of each patch, and each verification block again (0002 to 0007).
- [x] Delete `docs/backlog/the-libghostty-vt-pin-trails-vt-1-0-0.md` with the `workflow:backlog` skill. Each of its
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

- [x] `ghostty_mouse_encoder_set_from_terminal` keeps the last cell now. Sync the encoder before each event, and delete
  the cache (`MOUSE_MODES`, `modes`, `geometry`) that prevented the sync. Keep
  `GHOSTTY_MOUSE_ENCODER_OPT_TRACK_LAST_CELL` on, and keep `reset()`.
- [x] Tests: two motions in one cell give one report with a sync between them; a change of the tracking mode or of the
  grid size has an effect on the next event.
- [x] Checks: unit tests of `ngterm-ghostty-vt` and `ngterm-term`, `test_mouse_reports.py`, `test_pointer.py`,
  `test_link_mouse_capture.py`.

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

- [x] The rule of Ghostty: `mouse-shift-capture = never` keeps Shift for the user, `always` gives it to the program.
  With `false` and `true`, the program's last `CSI > Ps s` decides. With no request, the config value decides.
  `shift_capture()` in `mouse.rs` reads only the config now.
- [x] `GHOSTTY_TERMINAL_DATA_MOUSE_SHIFT_CAPTURE` gives `NO_VALUE` if the program did not ask: the wrapper gives an
  `Option<bool>`.
- [x] `shift_capture()` also decides about a link under mouse tracking (`mouseModsWithCapture`): the links follow the
  same rule. `test_link_mouse_capture.py` stays green.
- [x] The phones have no config key: they take the rule of `false`. Today they always keep Shift for the user.
- [x] Tests: the four values with no request, with `CSI > 0 s` and with `CSI > 1 s`; a Shift click under tracking on
  each phone, with and without the request.
- [x] Checks: unit tests of the crates; the Kotlin and Swift tests of the two input files; `test_mouse_reports.py`,
  `test_link_mouse_capture.py`.

### Task 4: The pointer shape follows the modifiers (f4686582e, #15318)

**Ghostty:** `src/surface_mouse.zig` (tests `keyToMouseShape` and `modsToMouseShape`), `src/Surface.zig`
(`mouseModsChanged`)
**ngterm side:** `crates/ngterm-gpui/src/terminal/mouse.rs`, `input_tests.rs` (modify)
**Apps:** desktop. The phone apps show no pointer shape of a terminal.
**Platforms:** block selection is Option on macOS, and Ctrl or Super with Alt on Linux and Windows
**Must have first:** Task 3 (it changes `shift_capture()` in the same file)
**Size:** S

- [x] With no mouse tracking: the keys of a block selection give a crosshair, Shift gives the text beam.
- [x] With mouse tracking: Shift with these keys gives a crosshair, Shift gives the text beam, all else gives the shape
  of the program.
- [x] Over a link the hand stays. A release of the keys, or a mouse event with other modifiers, gives the shape of the
  program again.
- [x] `rectangle()` starts a block selection on macOS with Option alone, as Ghostty's `isRectangleSelectState`. Ghostty
  had this rule before the range too: ngterm takes Ctrl or Super with Alt on each OS. The chord that shows a path in
  Finder (Super+Alt) and the link chords keep their meaning.
- [x] The shape uses only the Shift key, not the rule of Task 3: `surface_mouse.zig` does not read the capture state.
  While the pointer is hidden, it stays hidden.
- [x] Tests: each case of the two Zig tests, on each form of the block keys.
- [x] Checks: unit tests of `ngterm-gpui`, `test_selection.py`, `test_pointer.py`.

### Task 5: win32-input-mode for a local Windows pane

**Ghostty:** `src/input/win32.zig`, `src/input/key_encode.zig`, `include/ghostty/vt/key/encoder.h`
(`GHOSTTY_KEY_ENCODER_OPT_WIN32_INPUT`), `key/event.h` (`ghostty_key_event_set_win32`)
**ngterm side:** `crates/ngterm-ghostty-vt/src/{key,terminal}.rs`, `crates/ngterm-term/src/{input,pane,launch}.rs`,
`crates/ngterm-term/tests/{input,platform}.rs`, `crates/ngterm-gpui/src/terminal/{input,keyboard}.rs`,
`crates/ngterm-pty/src/windows/actor.rs`, `docs/development.md` (modify)
**Apps:** desktop. The phones and remote panes are Task 6.
**Platforms:** Windows only; no change on macOS and Linux
**Must have first:** Task 1
**Size:** L

- [x] While the console host has mode 9001 set, each press, repeat and release goes as
  `CSI Vk ; Sc ; Uc ; Kd ; Cs ; Rc _`. A program that reads key records then gets the correct key, with its modifiers
  and its release. Today a pane sends legacy bytes (`PaneConfig::legacy_keys`), which lose these.
- [x] This is a choice of ngterm, as Windows Terminal does it. Ghostty's own app does not set the option, and its header
  says that mode 9001 alone does not show if the program reads VT input. ngterm cannot read the console flags of the
  program. Write the choice in `docs/development.md`.
- [x] Measure first, in the Windows VM: a program that reads VT input (vim in WSL and in MSYS) gets the same bytes from
  records as it gets today from legacy bytes, for Esc, Alt+letter, the arrows, F keys, Ctrl+letter and Shift+Tab. If a
  key is different, keep its legacy bytes and write that down.
- [x] Set the option after each `ghostty_key_encoder_set_from_terminal`, which resets it. The Kitty flags win over the
  option in the library, and ConPTY cannot parse them, so the pane still clears them.
- [x] The virtual key, the scan code, the extended bit and the character come from the native key event of GPUI
  (`gpui_windows::NativeInput`), so a layout that is not US gives its own key. `current_source` in
  `terminal/input.rs` drops the first two now: carry them through `NativeKey`, `KeyInput` and `vt::KeyEvent`.
  - GPUI gives the scan code as `0xE000 | code`. The library refuses a scan code above 0xFF: give the low byte, and set
    `extended`.
  - The left and right side of Ctrl and Alt are not in the event now. AltGr needs them.
  - A key with the virtual key 0xE5 (`VK_PROCESSKEY`) belongs to the input method: send no record for it.
- [x] A modifier key alone (Ctrl, Shift, Alt) comes from GPUI as `ModifiersChanged`, not as a key event. Send a record
  for it if the event names the key. Else write in `docs/development.md` that these records are absent.
- [x] The recorded behavior of the console host stays (4ed233cf6, issue #39). After it reads **one** record, the console
  host holds a bare Esc, Alt+[, Alt+], Alt+Shift+O, P, X, ^, _ and Alt+Backspace at the end of a write. Until now only
  the key-up of a resize was such a record. Now the first key press is one:
  - `write_loop` in `actor.rs` starts `free_held_keys` at the first record in the input too, not only after the first
    key-up of a resize (`sent_key_up`). Else the Esc of `session.type`, of a `text:` or `esc:` binding, or at the end of
    a paste is lost.
  - Do not delete `free_held_keys`, `held_key`, `KEY_UP` or the key-up at a resize. Input that is no key event needs
    them.
  - Alt+Esc: the console host drops the record of this key. Send two Esc, as `free_held_keys` does now.
- [x] A release sends bytes now, so `after_typing` in `ngterm-term` runs for it: it clears the selection and scrolls to
  the bottom. Follow Ghostty. The press or the release of a modifier key does not do this. The release of a key whose
  press was a binding sends nothing, so it does not do this either.
- [x] `session.type`, a paste and IME text stay plain text. `encode_typed` in `ngterm-session` (`server/api.rs`) stays
  legacy.
- [x] A console host that does not set mode 9001 keeps the legacy bytes.
- [x] Tests: the Zig cases of `win32.zig` that go through the wrapper; in the VM a program that reads key records gets
  Esc, Shift+Tab, Ctrl+C, Alt+letter, a dead key and AltGr, with their releases; Git Bash after a resize.
  - For the console host: one record and then a bare Esc, Alt+[ and Alt+Backspace as plain bytes, with no resize before
    them; Alt+Esc as a key. The first group is red without the change in `write_loop`.
  - For the selection: a copy binding keeps the selection after the release of its keys.
  - `keys_reach_a_program_behind_the_pseudoconsole_that_pushed_the_kitty_flags` (`tests/platform.rs`) stays green.
- [x] Checks: unit tests on Linux; build, clippy, tests of `ngterm-pty` and `ngterm-term` in the Windows VM.

### Task 6: win32-input-mode for the viewers of a Windows origin

**Ghostty:** the same files as Task 5
**ngterm side** (modify):

- the capability: `crates/ngterm-core/src/attach_bridge.rs` (`Message`), `crates/ngterm-term/src/bridge.rs`,
  `crates/ngterm-session/src/attach_tty/owner/bridge.rs`
- the input of the client: `crates/ngterm-session/src/attach_tty/{windows,input,filter}.rs`
- each user of `legacy_keys`: `crates/ngterm-core/src/remote/{origin,origin_scratch,viewer}.rs`,
  `crates/ngterm-core/src/model/{session,overlay,pane_overlay}.rs`, `crates/ngterm-core/src/commands/live.rs`,
  `crates/ngterm-core/src/restore/spawn_plan.rs`, `crates/ngterm-headless/src/panes.rs`,
  `crates/ngterm-gpui/src/{deck,overlay}.rs`, `crates/ngterm-mobile/src/pane.rs`
- `docs/development.md`

**Apps:** desktop, Android, iOS as viewers; the session server and its attach client
**Platforms:** a viewer on each OS; the origin is Windows
**Must have first:** Task 5
**Size:** L
**Phones:** yes, overlap with 2170 to 2183

- [ ] Measure first, in the Windows VM, because the way to the program has two console hosts. The one of sshd reads the
  records and gives the attach client console events. That client asks for VT input
  (`ENABLE_VIRTUAL_TERMINAL_INPUT`, `windows.rs`), keeps only the characters of presses (`key_input`), and sends plain
  bytes to the server. Thus a record of a viewer does not reach the program today. Find which one works: the client sets
  mode 9001 on its own console, or it makes the records from the console events. If none works, stop, keep the legacy
  bytes, and report to the lead. Land no part of this task then.
- [ ] The input of the client keeps its meaning with records: the detach key, the envelopes in an APC, a paste, the
  answers of the outer terminal (`attach_tty/input.rs`). A release does not start a detach.
- [ ] Only a client on a console that carries the records says so after its Hello, in the form of
  `Message::ApcInput`. A viewer sends records only then. An older origin gets the legacy bytes, as now, and so does the
  plain `ngtermctl live attach` in another terminal.
- [ ] The rules of Task 5 are valid for the two console hosts: bytes that the first record makes the console host hold
  (a bare Esc of an older viewer or of a second viewer), and Alt+Esc as two Esc.
- [ ] A viewer that has no native key code (macOS, Linux, the phones) sends what the encoder derives from the key and
  its text. On macOS and iOS the library knows Option as AltGr if `macos-option-as-alt` is off: test Option+letter
  there.
- [ ] `filter.rs` still drops mode 9001 from what goes to the outer terminal of `ngtermctl live attach`. The reason in
  its docs (the client reads VT, and the detach key) stays correct for that terminal.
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

- [x] **First a red test on Linux, before any change of code.** Nobody saw this defect on a screen: the source shows it.
  `pick_covering_slot` in `cosmic_text_system.rs` looks only at the first character of a cluster, and takes the primary
  font if that font has it. The test has a text font with the base character before the color font, and uses the
  characters of Ghostty's test: U+1F590 and U+270C with U+1F3FB, and U+2764 with U+FE0F. Test two cases: a list of
  fallback fonts (`font-family` more than one time), and no list, where cosmic-text chooses.
- [x] If the test is green in the two cases, change no code. Land the test and tell the lead. If one case is red,
  correct only that case.
- [x] The character directly after the base decides, as in `run.zig`: U+FE0F or a skin tone modifier (U+1F3FB to
  U+1F3FF) asks for the color font, U+FE0E asks for the text font.
- [x] The modifier is only a preference. With no color font that has the cluster, search again with no preference: the
  text font draws the cluster, and the cell is not empty.
- [x] Only a cluster changes its font. The order of the fallback fonts for all other text stays.
- [x] Checks: unit tests of `ngterm-gpui` and of the vendored crate, `scripts/vendor-gpui.sh --check`. The own tests of
  the vendored crate do not build here: its archive has no `naga` dependency and no fonts of Zed. The tests of this
  task are thus in `ngterm-gpui`.

### Task 8: The matcher of URLs and paths (#15324, #14905)

**Ghostty:** `src/config/url.zig`, test `url regex`
**ngterm side:** `crates/ngterm-gpui/src/terminal/links.rs` (modify)
**Apps:** desktop. The phones open only OSC 8 links.
**Platforms:** same on all three
**Must have first:** none in code. After Task 1 is better, because the module names the pin.
**Size:** S

- [x] A path does not take a last `.`, `:`, `;`, `!` or `?`: `/etc/hosts.` gives `/etc/hosts`. The names `..`, `/tmp/..`
  and `~/.` stay whole. `see foo/bar.` gives no link.
- [x] A path with spaces also stops at `;`, `!` and `?`: `./foo bar! wow` gives `./foo bar`.
- [x] The IPv6 part has no nested repeat, so a long bracket with no end costs no time. `bounded()` has this form
  already.
- [x] Both forms change: the constants from `url.zig` and ngterm's `bounded()` form.
- [x] Tests: the new and changed cases of `url regex` in `CASES` and `NO_MATCH`, for both forms.
- [x] Checks: unit tests of `ngterm-gpui`.

### Task 9: The text of the terminal for screen readers (#13779)

**Ghostty:** `src/a11y/text.zig` (11 tests `a11y text: …`), `src/a11y/offsets.zig` and its tests,
`src/apprt/gtk/class/surface_a11y.zig`
**ngterm side:** `crates/ngterm-term/src/accessible_text.rs` (create), `crates/ngterm-gpui/src/terminal/element.rs`,
`crates/ngterm-gpui/src/terminal.rs` (modify), a case in `conformance/tests/ui/` (create)
**Apps:** desktop. Android and iOS have it already.
**Platforms:** one path through GPUI's AccessKit tree for macOS, Linux (AT-SPI) and Windows (UIA)
**Must have first:** Task 1
**Size:** L

- [x] The text of the viewport has one line for each row, also for a blank row. Trailing blanks go, spaces that the
  program printed stay. Blanks inside a row are spaces.
- [x] Each character has its number of columns: two for a wide one, none for a combining mark.
- [x] The caret is at the character under the cursor. Past the end of the text it is at the end of its row. It follows
  its row when the user scrolls back.
- [x] The selection of the terminal is the selection of the text.
- [x] `TerminalElement` gives the text with `a11y_role` and `a11y_synthetic_children`, one text run for each row. Build
  it only when GPUI builds an accessibility tree (`Window::is_a11y_active`), so that a busy program costs nothing with
  no screen reader.
  Done on the `terminal` node of `TerminalView`, not on `TerminalElement`: that node holds the keyboard focus and is the
  text area for dictation. AccessKit reports the caret of the focused node only.
- [x] GPUI asks only an element that has an `id()`. `TerminalElement::id` gives `None` now: give it an id that is stable
  for each pane.
  Not necessary: the `terminal` node has an id already, and the id of its view makes it different for each pane.
- [x] Tests in `ngterm-term`: the 11 cases of `text.zig` and the `grid:` cases of `offsets.zig`. The other cases of that
  file (`diff:`, `extents:`, `contents:`) are for the GTK interface. AccessKit does that work here, so do not port them.
- [x] A conformance case that reads the text of a pane through AT-SPI.
- [x] Checks: unit tests; the new case on Linux.
- [ ] Checks: the tree on macOS and on Windows with the inspector of each OS.

### Task 10: Click to move the cursor at a prompt (1cc29db48)

**Ghostty:** `src/Surface.zig` (`maybePromptClick`), `src/terminal/Screen.zig` (`promptClickMove`, `promptClickLine`,
`ignoreCellForPromptClick`; 20 tests `Screen: promptClickMove …`), `src/terminal/Terminal.zig` (`semanticPrompt`,
`.fresh_line_new_prompt`)
**ngterm side:** `crates/ngterm-ghostty-vt/src/scan.rs`, `crates/ngterm-term/src/pane.rs`,
`crates/ngterm-gpui/src/terminal/mouse.rs`, `docs/development.md` (modify), `crates/ngterm-term/src/prompt_click.rs`
(create)
**Apps:** desktop. No config key reaches the phones, and a tap there opens the keyboard.
**Platforms:** same on all three
**Deviation:** the default of `cursor-click-to-move` stays `false`
**Must have first:** Task 4 (same file)
**Size:** L

- [ ] The C API of vt-1.1.0 has no click state of the prompt. The stream scanner, which already watches the clipboard
  reads, keeps it for each screen. The state comes from the options `click_events=1|2` and `cl=line|m|v|w` of
  `OSC 133 ; A` and `OSC 133 ; N` (`.fresh_line_new_prompt`, `.new_command`). `OSC 133 ; P` does not change it.
  - `click_events` wins over `cl`. A value that is not known, and `click_events=0`, count as absent. A prompt with none
    of the two options keeps the state of the one before it. A full reset (RIS) clears the state.
- [ ] The pen of the cursor: the C API does not give it, and the cell under the cursor does **not** replace it. At the
  end of the typed text that cell is empty and is no input cell, so the usual click would do nothing. Ghostty accepts
  the pen or the cell. Keep the pen in the scanner too: `B` and `I` start input, `A`, `N` and `P` start the prompt, `C`
  and `D` start output. After `I`, the next line feed ends the input.
- [ ] After an attach to a live session, the scanner has no state before the next prompt, so a click does nothing until
  then. The snapshot of the library has the state, but no C API gives it. Write this in `docs/development.md`.
- [ ] `cl=line`: a click sends arrow keys, counted over the input cells of the prompt and its wrapped rows. A wide
  character counts one time. In application cursor mode (DECCKM) the keys are `ESC O C` and `ESC O D`. A click after the
  end of the text goes to the end of the text.
- [ ] `click_events`: a click sends one SGR press, absolute or relative to the prompt row.
- [ ] No move for a drag, a selection, a click before the prompt, a cursor that is not at a prompt, or a release whose
  press went to the program (#14710). A click on a link opens the link and does not move the cursor.
- [ ] Tests: the 20 Zig cases; the cases `OSC133A` of `Terminal.zig`; a click to the left with the cursor at the end of
  the typed text; the tests of `input_tests.rs` with `cursor-click-to-move = true` stay green.
- [ ] Delete `docs/backlog/cursor-click-to-move-needs-prompt-click-state.md` with the `workflow:backlog` skill.
- [ ] Checks: unit tests of the three crates, `test_mouse_reports.py`, `test_pointer.py`, `test_link_mouse_capture.py`.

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

- [x] `select_line` takes the line from column 0 to the last column, across soft wraps and inside its prompt marks, also
  for a blank row. `ghostty_terminal_select_line` with a null list still trims. An empty list is not "no trim": the
  library then skips the cells with no text, so it loses an indentation from a tab, and a blank row gives no selection.
  Use the gesture API with three presses, as the desktop does. Use a gesture of its own, so that the click count of a
  mouse gesture stays.
- [x] What a phone user gets: the copied line has its indentation, and a third tap on a blank row selects that row.
  Before, it selected nothing. `select_line` gives `true` there now: correct the docs of the function in the three
  crates.
- [x] Tests: a line with indentation keeps it in the copied text; a blank row is selected.
- [x] Checks: unit tests of the three crates, the Kotlin and Swift selection tests.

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

- [x] OSC 7: the host is the decoded text of the URI. Only a missing host or one of more than 254 decoded bytes is
  refused (`HostName.max_len` of Zig 0.17.0), so a computer whose name has an underscore, a space or an apostrophe
  reports its directory. The comparison with the local name stays.
  Correction at the port: `std.Uri.parse` of Zig 0.17.0 also refuses more than 254 bytes as written, so ngterm keeps
  that count before the decode.
- [x] A host that is a MAC address (`12:34:56:78:90:ab`) is a correct host now, except on macOS, and `host_of` keeps it
  whole (`src/os/uri.zig`, `mac_address`). On macOS Ghostty does not read it so, and the last part must be a port. The
  tests in `pwd.rs` that refuse such a host, and the one that counts 254 bytes before the decode, change with this.
- [x] Clear at a prompt: `CSI 2 J`, then `CSI 3 J`. ED 2 at a prompt moves the screen into the history, so the history
  goes last. No row of the old screen stays in it.
- [x] A start directory that the user cannot search falls back to `working-directory`. Now `is_dir()` accepts it, the
  `chdir` of the child fails, and the program does not start. A directory that the user can only search is correct, as
  now. On macOS and Linux use `faccessat` with `X_OK` and `AT_EACCESS`; Windows keeps `is_dir()`.
- [x] One function in `ngterm-core` makes this check. `launch.rs` and `take_capture` in `spawn_plan.rs` use it, so that
  a captured command does not start in another directory. Examine the other `is_dir()` checks of a start directory
  (`commands/{session,keymap,restart_live,companion_duplicate}.rs`), and change those that lead to a `chdir`.
- [x] Tests: the Zig cases in `pwd.rs`; no history after a clear at a prompt; a directory with mode 0600 (skip the test
  for root).
- [x] Checks: unit tests of `ngterm-term` and `ngterm-core`, `test_terminal_bindings.py`, `test_new_session_folder.py`.

### Task 13: `copy-on-select` on macOS follows Ghostty (#15147)

**Ghostty:** `src/config/Config.zig`; tests `copy-on-select default uses the selection clipboard on Linux and macOS`,
`compatibility: copy-on-select true and false`
**ngterm side:** `crates/ngterm-core/src/ghostty_config/{mod,model,tests,counts_tests}.rs`, `docs/development.md` (The
selection clipboard), `conformance/docs/rust-build.md`, `README.md` (modify)
**Apps:** desktop
**Platforms:** macOS changes. Windows keeps its own default (`primary`), Linux stays.
**Must have first:** Task 1
**Size:** S

- [x] `CopyOnSelect::default()` is `primary` on Linux and macOS, `none` elsewhere. The line that ngterm adds
  (`SELECTION_DEFAULT`) stays for Windows only.
- [x] `copy-on-select = true` is `primary` on Linux, FreeBSD and macOS, `clipboard` elsewhere. For a macOS user with an
  explicit `true`, a selection no longer replaces the system clipboard. A macOS user with no line in the config sees no
  change: ngterm sets `primary` there already. Put the change for `true` in the release text.
- [x] The documents: the difference from upstream agterm for `true` is now on Windows only.
- [x] Tests: the two Zig cases for each OS.
- [x] Checks: unit tests of `ngterm-core` on Linux; on macOS and Windows in CI.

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

- [x] `\u{…}` in a list value: a letter digit counts 10 to 15. `skip_unicode_digits` copies the old fault of Ghostty,
  so it accepts values over U+10FFFF now. Correct its comment.
- [x] No change for #14879 (cut UTF-8 in `selection-word-chars`) and #14908 (output of a long `env` value): see Context,
  and ngterm prints no config.
- [x] `command` and `initial-command` with `direct:` or `shell:` and nothing after it give a "value required"
  diagnostic. The two keys have no check of their value now (`Kind::Opaque`).
- [x] The action `set_window_theme` with `config`, `system`, `light` or `dark` is known and has no effect, as the other
  actions of Ghostty's app. Another value gives a diagnostic. Today each use gives one.
- [x] `window-close-tab-focus` gets its row in `docs/ghostty-config-parity.md` (category 3), with the new counts.
  `toggle_background_opacity` is no longer for macOS only.
- [x] Tests: the Zig cases; the count of diagnostics for each new value.
- [x] Checks: unit tests of `ngterm-core`, `tests/protocol/test_config_diagnostics.py`.

### Task 15: Record the new pin in the docs

**ngterm side:** `docs/development.md`, `conformance/docs/rust-build.md`, `build/patches/ghostty-vt/README.md`,
`docs/backlog/`, `.claude/skills/libghostty-sync/{SKILL.md,scripts/resolve-rev.sh}` (modify)
**Apps:** none
**Must have first:** all tasks above
**Size:** S

- [ ] The three documents say what the pin brought and what ngterm does now: key records on Windows, the text for
  screen readers, prompt clicks, the Shift rule. Remove the texts about the legacy keys that are no longer correct.
- [ ] `a-file-kitty-image-leaves-the-servers-cursor-behind.md` gets a line for the new check: the C API of vt-1.1.0
  still places no image that it could not load.
- [ ] The skill `libghostty-sync` with no target asks for the latest app release, which is now behind the pin. Make `vt`
  (the newest `vt-*` tag) its default in `SKILL.md` and `resolve-rev.sh`. This item needs only Task 1.
- [ ] Each file of the review checklist had its review in a task above. The ones that name a revision name the new one.
