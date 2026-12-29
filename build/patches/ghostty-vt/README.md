# libghostty-vt patches

`scripts/build-ghostty-vt.sh` applies every `*.patch` here to the pinned Ghostty source (`LIBGHOSTTY_VT_REV` in
`build/pins.env`), in name order, with `patch -p1 --fuzz=0`; the patches and their sha256s key the prefix and land in
its stamp, so a changed patch prepares a new tree and rebuilds the library. Each is a unified diff against that
pristine tree (`a/` and `b/` labels), its header saying what it changes and where it comes from. A patch that changes a
header is followed by `scripts/gen-ghostty-vt-bindings.sh` (its `--check` holds).

At the pin (Ghostty `vt-1.1.0`, Zig 0.17.0, built `-Doptimize=fast`) seven patches are carried. 0002 to 0004 change
library logic for fixes or parity behavior Rust cannot reach from outside; 0005 only exposes data the library already
holds (the clipboard callback's effective password and protocol origin) as C API. 0006 forwards an explicit SDK
description to Wuffs' C translator. 0007 changes only the zsh shell integration, not the library. 0008 only exposes a
number that the library already holds. Each records its reason, upstream status and remove-when verification, in the
form of herdr's `vendor/libghostty-vt.patches.md`. A gap Rust can fill is filled in Rust, not here.

Patch 0001 (placement-id namespaces and parent links) was retired at v1.4.0: the official render-state image API
supersedes its raw getters, which were never upstreamed. The wrapper and renderer now draw only that API's resolved
placements, including placeholders and relative chains.

Remove a patch only when the pinned source has the behavior and the patch's verification still passes without it. A
pin bump rebases every patch onto the new revision (with no fuzz) and re-runs every verification below.

The verifications use the prepared tree, the pinned zig and the vendored Zig global cache its stamp names (Zig 0.17
takes that cache from the environment only, and without it a build fetches into the user's own):

```sh
tree="$(scripts/build-ghostty-vt.sh)/src"
zig="$(sed -n 's/^zig=//p' "$tree/../share/ngterm/ghostty-vt-STAMP")"
export ZIG_GLOBAL_CACHE_DIR="$(sed -n 's/^zig-global-cache=//p' "$tree/../share/ngterm/ghostty-vt-STAMP")"
```

Ghostty's own tests run there with a scratch cache, so the tree stays as the build script reads it:
`(cd "$tree" && "$zig" build test-lib-vt --cache-dir "$(mktemp -d)" -Dtest-filter='<name>')`. On Linux add the
build's glibc target, `-Dtarget=x86_64-linux-gnu.2.39` (or `aarch64-…`), as the library build does. Zig 0.16's
linker refused the distro's `crt1.o` (its `.sframe` relocations, `R_X86_64_PC64`, gcc 16) on the native target; Zig
0.17's links it (a native `-Dtest-filter='placement_get'` run passed against gcc 16.2's `crt1.o` at this pin), but the glibc
target stays, as the library's floor. The test filters below were run that way on the pin (`cursorAbsolute`: 79 of 79, herdr's two among them).

## 0002 hosted Wuffs builds

status: active (the allocator-stub half only)

patch: `build/patches/ghostty-vt/0002-hosted-wuffs-builds.patch`

origin: herdr's `vendor/patches/libghostty-vt/0004-fix-hosted-wuffs-builds.patch` (`HERDR_REV` 143bf5f,
Apache-2.0), modified: rebased onto the pin, its guard spelled `builtin.target.os.tag` (Zig 0.17, Ghostty #14519),
and its `pkg/wuffs/build.zig` half no longer carried (below)

herdr issue: none; it keeps non-SIMD hosted builds working

upstream discussion: not opened

upstream pr: not opened

base: `LIBGHOSTTY_VT_REV` `58deb5fb92503433c9da25047f9e7932b0ef1a2c` (vt-1.1.0; herdr's: `44f2a44d`), still unpatched

files:

- `pkg/wuffs/src/main.zig`

reason: The no-libc Wuffs module exports hidden weak `calloc`/`free` stubs; on a hosted target built with SIMD off
(libc then unlinked), the stubs in the static archive override the embedding executable's libc allocator, and every
zeroed allocation fails. The stubs are now exported for freestanding targets only. The SIMD builds ngterm makes are
unchanged.

The build `ngterm-ghostty-vt-sys` makes on Linux cannot observe this patch: it has SIMD on, which links libc
(`src/build/GhosttyZig.zig`), so the unpatched source exports no stubs either. Neither the wrapper's tests nor an `nm`
of that archive fail without the patch. Its check builds what it changes: a hosted build of the prepared tree with
SIMD off. Run at this pin, the patched tree's archive defines neither symbol (it only references them); at the
previous pin, with the hunk reverted, it defined both as weak (`W calloc`, `W free`).

The old `pkg/wuffs/build.zig` half, forwarding `b.libc_file` to Wuffs' translator, cannot be carried unchanged:
Zig 0.17 runs `build.zig` in a configurer that never sees `--libc`, and `std.Build` has no `libc_file`. Patch 0006
restores explicit-SDK support with a separate `-Dlibc-file` option passed beside `--libc`.

remove when: the pinned source exports no allocator stubs on hosted targets, and the check below passes without this
patch.

verification:

```sh
# a hosted build with SIMD off defines no calloc or free (only undefined references)
out="$(mktemp -d)" version="$(sed -n 's/^version-string=//p' "$tree/../share/ngterm/ghostty-vt-STAMP")"
(cd "$tree" && "$zig" build -Demit-lib-vt=true -Doptimize=fast -Dsimd=false -Dcpu=baseline \
  -Dtarget=x86_64-linux-gnu.2.39 -Dversion-string="$version" --prefix "$out/prefix" --cache-dir "$out/cache")
nm "$out/prefix/lib/libghostty-vt.a" | grep -E ' [TtWwVv] (calloc|free)$'   # prints nothing
```

The wrapper's `cargo test -p ngterm-ghostty-vt --test patches wuffs` checks only that the Wuffs build the patch
touches still swizzles in ngterm's build; it passes without the patch.

## 0003 keep the cursor hyperlink across page replacement

status: active

patch: `build/patches/ghostty-vt/0003-cursor-hyperlink-page-replace.patch`

origin: herdr's `vendor/patches/libghostty-vt/0008-cursor-hyperlink-page-replace.patch` (`HERDR_REV` 143bf5f,
Apache-2.0), modified: rebased onto the pin (paths and line numbers; the code and its two Screen tests are herdr's)

herdr issue: https://github.com/herdrdev/herdr/issues/5296

upstream discussion: not opened

upstream pr: not opened

base: `LIBGHOSTTY_VT_REV` `58deb5fb92503433c9da25047f9e7932b0ef1a2c` (vt-1.1.0; herdr's: `44f2a44d`), still unpatched
(`cursorChangePin`). v1.4.0's #14857 keeps the cursor's style and link across a `scrollClear` prune, a different path:
it does not reach the page replacement or split inside `cursorChangePin` this patch fixes.

files:

- `src/terminal/Screen.zig`

reason: A crash. Moving the cursor onto another page while an OSC 8 link and a non-default style are open can grow
that page during style migration. The growth replaces the page, re-adds the cursor's heap link and frees it; the move
then clears the pointer without clearing the id the replacement installed, so the link's end dereferences null and the
process dies. In the session server one libghostty-vt crash ends every live session, so the fix is carried with the
server's VT and the app's alike. The same function also crashes when style migration hits the maximum style capacity:
the page split moves the cursor again, and the nested pin change releases link id 0 from a page that no longer holds
it; the patch skips that release.

remove when: the pinned source keeps the cursor hyperlink across a page replacement or page split during a pin
change, and the checks below pass without this patch.

verification:

```sh
cargo test -p ngterm-ghostty-vt --test patches hyperlink   # SIGSEGV without the patch
(cd "$tree" && "$zig" build test-lib-vt --cache-dir "$(mktemp -d)" \
  -Dtest-filter='cursorAbsolute across a full page keeps the hyperlink')
(cd "$tree" && "$zig" build test-lib-vt --cache-dir "$(mktemp -d)" \
  -Dtest-filter='cursorAbsolute keeps the hyperlink when style migration splits the page')
```

## 0004 the HTML formatter writes skipped cells unstyled

status: active (HTML only)

patch: `build/patches/ghostty-vt/0004-formatter-unstyled-blanks.patch`

origin: upstream agterm v0.36.0's `scripts/zmx-patches/ghostty/0001-formatter-unstyled-blanks.patch` (MIT), the patch
upstream applies to the Ghostty its zmx links; rebased onto the pin (line numbers) and narrowed to HTML output (its
VT half is upstream now, below).

agterm issue: none; parity with upstream's re-attach snapshot

upstream discussion: not opened

upstream pr: not opened

base: `LIBGHOSTTY_VT_REV` `58deb5fb92503433c9da25047f9e7932b0ef1a2c` (vt-1.1.0): VT upstreamed in #14725, HTML still
needs it

files:

- `src/terminal/formatter.zig`

reason: The formatter wrote cells a program skipped with a cursor move as spaces under the previous cell's style, so a
gap after a colored run came back painted. Since #14725 the pinned VT formatter steps over such gaps with CUF (they
replay unpainted) and restores background-only cells with ECH, so the session server's snapshot needs nothing here
and a style close before those cells would undo the ECH restore: the patch leaves VT output alone. The HTML formatter
still buffers blanks under the open style (`formatter.zig`, the blank-cell branch), and no option controls it, so in
HTML a cell with no text closes the open style before it is buffered as a blank; cells the program wrote, spaces
included, keep their style, and plain output is unchanged. ngterm's own `copy_to_clipboard` and `write_*_file` in HTML
take it: their gap reads as the screen shows it.

remove when: the pinned HTML formatter writes skipped cells unstyled (or an option asks for it), and the checks below
pass without this patch.

verification:

```sh
cargo test -p ngterm-ghostty-vt --test patches skipped_cells
```

## 0005 clipboard callback metadata

status: active, data-only API extension

patch: `build/patches/ghostty-vt/0005-clipboard-request-metadata.patch`

origin: ngterm; upstream discussion and PR not opened

base: `LIBGHOSTTY_VT_REV` `58deb5fb92503433c9da25047f9e7932b0ef1a2c` (vt-1.1.0)

reason: Native clipboard consent and writes complete outside the terminal lock. Rust copies each committed
request, holds its acknowledgement, and owns the per-terminal grants. The callback must expose the effective
password Ghostty checks, since a large multipart payload cannot be classified reliably by the bounded stream
scanner. It must also identify the protocol independently of whether an acknowledgement was captured. The two fields
are after the last field of the C read and write structs. Ghostty froze these structs with no `size`, so nothing tells
a callback whether they are there: ngterm links the library that it built with this patch, and
`crates/ngterm-ghostty-vt-sys/tests/bindings.rs` asserts the layout. Internal origin fields carry OSC 1337 through the
existing OSC 52 path. Parsing, grants, callback lifetimes, reply statuses and acknowledgement generation are
unchanged.

remove when: the official C callback exposes the effective token and protocol origin, or provides an owned async
request API covering deferred completion and token consumption. Verify the multipart, missing-acknowledgement,
direction-mismatch paste-token and deferred-write tests without this patch before removing it.

verification: `scripts/gen-ghostty-vt-bindings.sh --check`, and the clipboard tests in `ngterm-ghostty-vt`,
`ngterm-term` and `ngterm-session`.

## herdr patches not carried

Reviewed against the pin and against what ngterm uses (herdr's `vendor/libghostty-vt.patches.md` at `HERDR_REV`):

- **0002 expose modifyOtherKeys mode through terminal data**: herdr runs inside another terminal and must ask that
  outer terminal for printable key releases while an inner program has modifyOtherKeys 2 on. ngterm is the outermost
  terminal: its key encoder reads the mode from the terminal itself (`ghostty_key_encoder_set_from_terminal`), so
  nothing needs the scalar.
- **0005 bounded word selection for wrapped link activation**: herdr's Ctrl+click resolves a wrapped token beyond the
  viewport through a new selection API. ngterm finds links in Rust with Ghostty's own matcher over the frame's rows
  (`ngterm-gpui` `terminal/links.rs`), as Ghostty does, and needs no library API for it.
- **0006 clear screen while preserving the cursor line**: a new C function for herdr's own "clear pane" feature.
  ngterm's `clear_screen` follows Ghostty's `Termio.clearScreen` and is written in Rust as VT sequences at a ground
  point (`ngterm-ghostty-vt` `Terminal::clear_screen`).
- **0007 experimental encoded PNG and immutable source retention**: a default-off experiment for forwarding Kitty PNG
  uploads through a multiplexer without decoding. Each terminal of ngterm, also that of the session server, decodes a
  PNG itself (the default decoder of `ngterm-ghostty-vt`, through `sys.h`) and keeps only the pixels, so nothing would
  retain or forward the encoded bytes.

## 0006 explicit libc description for Wuffs translation

status: active

patch: `build/patches/ghostty-vt/0006-explicit-libc-for-wuffs.patch`

origin: original ngterm build adaptation; restores the explicit-SDK behavior formerly carried with 0002

upstream discussion: not opened

upstream pr: not opened

base: `LIBGHOSTTY_VT_REV` `58deb5fb92503433c9da25047f9e7932b0ef1a2c` (vt-1.1.0)

files:

- `src/build/Config.zig`
- `src/build/GhosttyZig.zig`
- `src/build/SharedDeps.zig`
- `pkg/wuffs/build.zig`

reason: A Windows MSVC build with an explicit SDK can compile C with `--libc`, but Wuffs' external C translator
still cannot locate the SDK headers. Zig 0.17's configurer cannot read `--libc`. The patch accepts `-Dlibc-file`
and forwards it through both Wuffs dependency sites to the translator's direct libc-file input. Cargo passes
the same nonempty `ZIG_LIBC` path to both options; the Zig patch itself does not read the environment. Without
the option the existing translation behavior, including Darwin SDK detection, stays unchanged.

remove when: the pinned build forwards an explicit libc description to Wuffs' translator itself, and a native
build with an unregistered SDK succeeds without this patch (adjust the Cargo arguments to that build's interface).

verification: prepare the tree with `scripts/build-ghostty-vt.sh`, then run
`cargo test -p ngterm-ghostty-vt-sys --test zig_build --test link` with a portable MSVC/Windows SDK on `PATH`
and in `INCLUDE`/`LIB`, and `ZIG_LIBC` naming its libc description in a path containing spaces. This builds and
links the real archive; without the forwarding Wuffs translation fails on missing standard C headers. The argument
test covers unset, empty and spaced paths; the offline configuration test also exercises all mapped targets
available on the host without the new option. No C headers or generated bindings change.

## 0007 hangup report of zsh

status: active

patch: `build/patches/ghostty-vt/0007-zsh-hangup-report.patch`

origin: original ngterm change to Ghostty's zsh integration, which stays under its own license (GPLv3, from Kitty)

upstream discussion: not opened

upstream pr: not opened

base: `LIBGHOSTTY_VT_REV` `58deb5fb92503433c9da25047f9e7932b0ef1a2c` (vt-1.1.0; the script is the same as in v1.4.0)

files:

- `src/shell-integration/zsh/ghostty-integration`

reason: zsh handles SIGHUP and exits with the status 1, where bash and fish end by the signal. The exit then looks like
an `exit 1` of the user, and ngterm closed the row that a shutdown ended. Only the shell can tell the two apart. The
patch adds a `zshexit` hook that reports `OSC 133;D;65665` when zsh exits inside its handler of SIGHUP. The system blocks
a signal while its handler runs, and a child inherits the block. Thus the hook starts a `/bin/sh` that sends SIGHUP to
itself and then writes the report: only an `sh` with the block comes to the report. An error gives no report. An exit
by the user does not block SIGHUP, except in a trap for SIGHUP. Nothing of the user or of zsh has a part in the test or
in the report. zsh can delay a signal that the system does not block, and a second SIGHUP stops the rest of a hook,
thus the `sh` does both. `exec` replaces the subshell with the `sh`, so no trap for DEBUG or ZERR runs after it.
`emulate` turns off the aliases, because zsh reads the text of a command substitution when the hook runs. It also turns
off POSIX_TRAPS, with which the `sh` ignores SIGHUP if zsh does. The `sh` ignores SIGTTOU, because after a foreground
job it is in the background, and `stty tostop` refuses its write there. A restricted zsh (`setopt restricted`) gives no
report, because it cannot start `/bin/sh`. The hook turns off `notify`: zsh before 5.9.2 (macOS has 5.9) frees the file
list of each job when it starts to exit, but keeps the pointer. With `notify`, a job that ends while the hook waits is
deleted, its list is freed a second time, and zsh crashes. A pipeline has such a list, also in the background after an
`exit`. The same can occur before the hook starts, and no hook can prevent that. The hook starts with the integration, not at the first prompt, because the
replay script of a live pane shows no prompt.

The code is 65536 + 128 + SIGHUP. The exit code of a program is 255 or less, so no command makes this report, and a
prompt after it does not cancel it (`CommandLine::finish`). That is necessary: a zsh that exits can draw its prompt
again until its end. It does so when a background job ends (option `notify`), at SIGWINCH, and when a trap for SIGCHLD
asks for it. A hook of the user with `emulate -LR` sets `notify` again, so the hook cannot prevent this with an option.

remove when: zsh ends by the signal, or Ghostty's integration reports the hangup itself.

verification: `cargo test -p ngterm-term --test hangup`, and the hangup cases of
`conformance/tests/behaviors/test_agent_restore.py` with zsh as the shell of the panes.

## 0008 number of Kitty placements

status: active, data-only API extension

patch: `build/patches/ghostty-vt/0008-kitty-placement-count.patch`

origin: ngterm; upstream discussion and PR not opened

base: `LIBGHOSTTY_VT_REV` `58deb5fb92503433c9da25047f9e7932b0ef1a2c` (vt-1.1.0)

files:

- `src/terminal/c/terminal.zig`
- `include/ghostty/vt/terminal.h`

reason: The library visits every placement of a screen when a program adds one, and it sets no limit on their number. A
phone's pane bounds them (`ImageMemory::Bounded` in `ngterm-term`). The C API lends the image storage of the active
screen only, so a program could fill the other screen and come back before anyone counts. The new terminal key
`GHOSTTY_TERMINAL_DATA_KITTY_PLACEMENTS` gives the number on all screens. Its value is the first one that is free at the
pin: if a later Ghostty uses that value, give the key a new one.

remove when: the C API gives the number of placements of each screen, or the library bounds it.

verification: `scripts/gen-ghostty-vt-bindings.sh --check`, `cargo test -p ngterm-ghostty-vt --test patches placements`
and `cargo test -p ngterm-term --lib a_flood_of_placements`.
