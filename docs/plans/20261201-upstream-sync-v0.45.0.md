# Upstream sync v0.42.3 -> v0.45.0

## Overview

- Bring ngterm from upstream `umputun/agterm` v0.42.3 to v0.45.0 (149 commits; releases v0.43.0 of 2026-11-17,
  v0.44.0 of 2026-11-21, v0.44.1 of 2026-11-22, v0.45.0 of 2026-11-27). The mechanical part is the commit before this
  plan on the branch (`chore(upstream): parity target to agterm v0.45.0`): the parity target mentions in the review
  profile, `conformance/README.md` and `docs/development.md`. It lands alone. Left out of it, and moved into Task 1
  because they cannot land without code: the regenerated catalog and ui ids, the macOS reference level, the
  committed-catalog snapshots and the 4 pending ui ids. Also left out: the Rust claim (Task 54), the agent-status
  package and the bundled skill (their patches conflict: Tasks 35 and 51), the renderer resources (`text.js` and
  `text.css` changed: Tasks 38 to 41).
- Every task lands alone with main working. A part a user cannot use yet stays behind an inactive path: a command
  registered with the not-supported refusal, a presentation kind no hello lists, a model with no caller, a menu item
  not added yet.
- This plan ports, in order: 1 wire and CLI shapes with the catalog; 2 to 34 one task per command group or feature
  (remote sessions 2 to 21, leads and the session server 22 to 33, status 34); 35 to 37 the agent-status package and
  its installers; 38 to 44 pages and links; 45 to 48 update, quit, settings and overlays; 49 desktop UI-only and
  platform fixes; 50 the agterm peer; 51 the bundled skill; 52 and 53 the mobile apps; 54 the claim. Every task
  reaches the desktop on macOS, Linux and Windows unless it says otherwise; Android and iOS are named per task.
- Not ported (one line each in Context > Not ported): upstream backlog, CLAUDE.md and rules notes, docs-only commits,
  cookbook recipes, release metadata, upstream CI and test helpers, site screenshots, the bundled zmx v1.0.1 with its
  legacy IPC and socket-path patches, agterm-server's musl stack, upstream's download scripts, the AppKit saved-state
  workaround, the NSOutlineView disclosure leak.

## Context

- Upstream: `.upstream/agterm` at v0.45.0 (`da326f5a`); diff `git -C .upstream/agterm diff v0.42.3 v0.45.0`. A task
  lists the new Swift test cases of a file with `git -C .upstream/agterm diff v0.42.3 v0.45.0 -- <test file>` and reads
  its commits with `git -C .upstream/agterm show <sha>`. The main checkout's `.upstream/agterm` is still at v0.42.3:
  the first task to start runs `git -C .upstream/agterm fetch --tags origin && git -C .upstream/agterm checkout
  v0.45.0` there (read-only otherwise). Upstream's design notes, read for intent only:
  `docs/plans/completed/` at v0.45.0 (remote session parity, lead-routed presentation, remote window on a Mac origin,
  new remote session, top-level sessions, follow origin companions, remote paste transfer, user renderers, JSON Lines
  page, Sparkle updates, hold pane command until attach, remote session ended notice). The contract in one place:
  `.claude/rules/control-api.md`, `site/commands.html`, `site/docs.html`, `.claude/rules/sidebar.md`, `windows.md`,
  `settings.md`, `keymap.md`, `menu-actions.md`.
- Changes by release (PR or commit; task in brackets):
  - v0.43.0: in-place updates (#1029) [45]; a Mac window as a remote window (#1018) [13, 14]; New Remote Session
    (#1034) [15]; remote session parity (#999) [3 to 8]; the server's host-agent reads (#999) [3]; asks, picks, pages
    and sounds routed to the leading viewer and the presenter handover (#1008, #1012, #1023, #1027) [9 to 11]; move a
    companion under another session (#1014) [16]; the pane mailbox on the server (#996, #1001) [2]; diff page file
    jumps (#997) [38]; JSON Lines pages (#1028) [39]; link hover (#1001) [42]; plain-text session links (`5eee361e`)
    [23]; the folded-parent marker color (#1031) [49]; the Live scratch in its own session (#999) [6]; a split session
    active while either pane works (#1016) [34]; the ended notice panel (#1030) [12]; a viewer leaving froze a hidden
    origin (#1010) [49]; Claude's background shell (`2b66c171`) [35]; the server's closed pane's foreground job
    (#1025) [30]; local IP ranges for plain http (`1c7e7f3d`) [42]; the text page search caret (#1028) [39]; the
    sidebar info line (#1021) and fold triangle (#1024) [49].
  - v0.44.0: top-level sessions (#1069) [17, 18]; session <-> companion (#1073) [19]; open rules (#1051) [43, 44];
    paste and drop files and images (#1035) [22]; `agterm://` links from other apps (#1041) [23]; follow origin
    companions (#1044) [20]; attach into a named workspace (#1049) [21]; zmx v1.0.1 (#1077) [not ported]; lead taken
    back after a dropped link (#1072) [24]; the annotate recipe (#1036) [not ported]; a followed log page with a
    search (#1075) [40]; `/dev/fd` refused (#1078) [40]; a window after an unclean exit (#1053) [not ported]; last
    output of an exiting session (`603e53f0`) [28]; quit capture behind a slow live session (#1043) [30]; a restart past
    10 s (#1057) [29]; the server's page crash (#1060) [not ported]; argument forwarding (#1061) [15]; "Reconnecting…"
    and the lead during a reconnect (#1066, #1071) [26]; a bare attached reopen (#1070) [7]; large images and reload
    errors (#1074) [40]; config editors behind a hidden overlay (`142bb118`) [48].
  - v0.44.1: Move to and Move Under (#1081) [16]; launch milestones (#1080) [49]; a Live pane holds its program
    until its terminal attaches (#1083) [27]; the `--wait` hold across a background or reload (#1083) [27]; leads
    taken back after a relaunch (#1082) [25].
  - v0.45.0: Copilot CLI hooks (#1120, #1121) [37]; agy hooks (#1102) [36]; Esc closes viewer pages (#1110) [41]; the
    quit confirmation can be turned off (#1112, #1115) [46]; `AGTERM_CLAUDE_IGNORE_SHELLS` (#1098) [35];
    `session paste --stdin` (#1091) [32]; the copilot resume recipe (#1123) [not ported]; a click on the covers
    (#1095, #1100) [26]; more source file extensions (#1090) [40]; 5 s hook timeouts (#1125) [35]; App Nap (#1108)
    [49]; a pane close that freezes the app (#1125) [49]; the disclosure leak (#1097) [not ported]; a shared pane
    across windows (#1122) [33]; theme preview saves (#1113) [47]; a worker Codex (#1117) [35]; GNUstep `plutil`
    (#1121) [35]; pane leaders without a listing (#1101) [30]; hidden splits after a relaunch (#1091, #1092) [31].
- Baseline: the bump commit changes only Markdown (the review profile, `conformance/README.md`,
  `docs/development.md`), so no build, ratchet id or crate can move. Checked: `conformance/selftests` with the
  regenerated catalog applied (1813 passed, 102 skipped, 1 expected failure: the coverage gate, 31 uncovered keys
  and 1 exemption naming a removed ui id); `test_e2e_exclusions.py`, `test_gen_catalog.py` and `test_impls.py` on the
  bump alone (383 passed). Expected reds once Task 1 regenerates the catalog, all fixed in Task 1:
  `ngterm-proto/tests/catalog.rs` (`command_wire_names_equal_catalog_commands`,
  `every_catalog_command_parses_to_its_own_name`, `event_kinds_equal_catalog_events`), ngterm-ctl's
  `the_command_tree_is_the_catalogs_cli`, the coverage gate, and `ngterm-gpui`'s ui-id test until the 4 new ids are
  pending. `sync-resources.sh`: `resources/agent-status` conflicts at `0001-linux-glue.patch`
  (`agterm-claude-status.sh:89`), Task 35; `resources/skills/ngterm` at `0001-live-group.patch` (`SKILL.md:163`),
  Task 51; `ghostty-defaults.conf` and `LICENSE` unchanged. `scripts/sync-markdown-resources.py --check`: `text.css`
  and `text.js` differ, Tasks 38 to 41.
- Already in the Rust build (each task still confirms its own claims with a search before it starts):
  - attached rows come back after a relaunch (ngterm extension, `crates/ngterm-core/src/remote/relaunch.rs`): #999's
    `WorkspaceSnapshot.attached` restore is ngterm's form already; Task 7 adds only upstream's Recent Closed entries.
  - a Codex another agent started stays silent (ngterm extension, `resources/agent-status/ngterm-codex-status.sh`):
    #1117 is ngterm's form already; Task 35 takes upstream's shared `agent-owner.sh` only where it keeps it.
  - a viewer makes and ends another machine's sessions (ngterm extension, `remote/origin_sessions.rs`): #1034 and
    #999's terminate are built onto it (Tasks 5 and 15).
  - `ngterm-headless` runs the whole core minus `PHYSICAL_WINDOW_COMMANDS`
    (`crates/ngterm-core/src/commands/headless.rs`), so most of what upstream newly serves on agterm-server (`msg.*`,
    `events.read`, `session wait`, `session info`, `session.flag|tint`, `workspace.flag|tint`, `session.duplicate`,
    `session.restart`, `recent.*`, `session.undo`) is served by construction; Tasks 2, 3 and 7 add tests that show it,
    and serve `surface.cursor`, which upstream moved off its window-only list.
  - pane leaders: `ngterm-session` owns every pane's child, so upstream's `zmx list` timeouts (#1043, #1101) have no
    cause here; Task 30 proves it with tests.
- Upstream's pins: `ZMX_REV` moved to zmx v1.0.1 (`a35f00a2`), `GHOSTTY_REV` unchanged. zmx patches: 0001, 0003 to
  0006 rebased; 0007 drain output on exit (Task 28), 0008 reclaim a dropped lead (Task 24), 0009 legacy IPC and 0010
  caller-owned socket path (no port: zmx-only), 0011 init keeps the frame boundary and 0012 bounded signal cleanup
  (Task 28), 0013 hold until attach and 0005's setsid acknowledgement (Task 27); 0002 and `ghostty/0001` removed
  (ngterm keeps its own `build/patches/ghostty-vt/0004`).
- New presentation kinds: `companions`, `ended`, `lead.report`, `link.snapshot`, `mail`, `offer.id`, `page.expand`,
  `page.files`, `presenter.vacant`, `status.clear`, `status.seen`. Each is listed in the origin's hello only by the
  task that builds both ends.
- ngterm's own features (ngterm's form wins):
  - **agterm-server is `ngterm-headless`.** Upstream strings that name agterm-server name `ngterm-headless`, each with
    a row in rust-build.md's renamed-strings table and an entry in the Swift adapter's vocabulary. "Mac" in upstream's
    remote features means any desktop ngterm (macOS, Linux, Windows): a remote window on a desktop origin (Task 13)
    is a window of any desktop ngterm; `result.macCatalog` keeps upstream's key.
  - **The session server.** zmx patches port into `ngterm-session` as behavior under ngterm's names
    (`NGTERM_LIVE_*`, `ngterm-live-role;`): `ZMX_MANAGED_RECLAIM` is a reclaim token on ngterm-session's attach,
    `ZMX_HOLD_UNTIL_ATTACH` a hold on its create.
  - **Updates.** ngterm has its own updater (`ngterm-update`, the titlebar Install Update, Help > Check for Updates,
    Settings > General > Updates). Task 45 takes only `update.check`, `version`'s `updates` and the title-bar element's
    id and hide toggle onto it; Sparkle, the appcast and "Restart to update?" are not taken.
  - **Uploads.** The phones' `ngtermctl agent upload` (Rust-only) stays; Task 22's `paste receive` is the desktop's
    contract and shares its staging rules where they fit.
  - **Identity.** Session links are `ngterm://session/<id>`; Task 23 registers `ngterm://` (`agterm://` is read only
    in a pane attached from an agterm origin). The `live` names stand for upstream's `zmx`: `zmx.kill.pane` is
    `live.kill.pane`.
  - **Lazy restore.** A pane with no terminal yet answers `session not realized`; Task 31 adds upstream's rules for a
    hidden split onto it.
  - **Pages survive.** A page's move between viewers (Task 11) parks it as ngterm already does when no viewer can
    show it; `page_snapshot` stays the one saved form.
  - **Settings popup**, **the sidebar search** and **Attach Remote's picker order** are untouched.
- Not ported:
  - upstream backlog, CLAUDE.md and rules notes, docs-only commits (`c32ebecc`, `0535d4fd`, `cc3c6d4f`, `19af28e2`,
    `aa72c1ab` and kin: their user text reaches ngterm through the skill, Task 51);
  - cookbook recipes (`bb843406`, `235b5f27`, `ef980fe2`, `cff9bf0d`, `b92d51e0`);
  - release metadata, upstream CI, hosted test helpers and flake records, site screenshots;
  - #1077 zmx v1.0.1 and Zig 0.17, zmx patches 0009 and 0010, `7710aac2`: ngterm runs no zmx;
  - `ae76653d`, `aacb93bd` (#1060): agterm-server's musl thread stack; `ngterm-headless` is a Rust binary on the
    platform's libc;
  - `3ee29c3c`, `987505f5`: upstream's download scripts;
  - `f091d745` (#1053): AppKit saved state blocking SwiftUI's launch window (Task 49 checks ngterm's macOS launch with
    stale state);
  - `efd4c32b`, `f5b2a3a4` (#1097): NSOutlineView's disclosure leak; GPUI draws its own sidebar.

## Approach

- Each task follows AGENTS.md > Porting a command group: upstream's Swift sources and tests hold the exact strings.
  Before it starts, a task confirms its "absent" claims with a search of its own names in `crates/` and `mobile/`.
- Every task lands alone with main working, through the lead's pipeline (one worker, review, QA, CI branch,
  landing). A part a user cannot use yet stays behind an inactive path, as Overview says.
- Where upstream overlaps an ngterm feature or deliberate deviation (`docs/development.md`,
  `conformance/docs/rust-build.md`), ngterm's form wins: a task adapts upstream's change onto it or leaves the
  contradicting part out, and records it in rust-build.md.
- Behavior upstream builds on a macOS API gets a form for macOS, Linux and Windows (AGENTS.md > Platforms), or a
  recorded reason why an OS has none. Cmd in upstream's chords is Ctrl (or what the keymap says) on Linux and Windows.
  Upstream strings that name "another Mac" stay verbatim where the suite reads them, and say "another machine" where
  rust-build.md already renames them.
- The mobile apps: a feature task names the apps it reaches. A behavior the apps get through `ngterm-core`'s remote
  client with no mobile code carries a `ngterm-mobile` test item in its feature task; app screens are Tasks 52 and 53
  (UI work through the `frontend-design` skill, inside each app's `DESIGN.md`).
- New conformance cases carry `since("0.43.0")`, `since("0.44.0")`, `since("0.44.1")` or `since("0.45.0")` by the
  release that brought the behavior (Context > Changes). They stay skipped on Rust until Task 54 raises the claim: a
  skipped case is not verification and does not go into the ratchet before then. Each task also runs its new cases
  once on a local build whose `PARITY_LEVEL` (`crates/ngterm-proto/src/version.rs`) it raised for that run only, never
  committed, and records the result in its commit message.
- A listed (ratcheted) test never gets a whole-test `since` and never gains assertions on behavior a later task
  builds: a new case goes into a new test or a `pytest.param(..., marks=pytest.mark.since(...))`. A ratcheted test
  whose upstream string changes moves in the same commit as the Rust string.
- The bundled skill (`resources/skills/ngterm/`) is regenerated whole in Task 51; feature tasks do not edit it.
- Checks per task follow AGENTS.md > Choosing checks, scoped to what the task changes. Windows and macOS builds and
  tests run on CI through the task's `ci/**` branch; a GUI check on Windows uses the throwaway VM, on macOS the Mac,
  each after a mail question to the lead. A new conformance test must also pass on the macOS reference
  (`reference-macos.yml`), which the lead runs.

## Implementation Steps

### Task 1: Catalog v0.45.0, wire and CLI shapes

**Depends on:** the bump commit. **Size:** L.
**Upstream:** `agtermCore/Sources/agtermCore/{ControlProtocol,ControlPayloads,ControlProjection,ControlModes,ControlActions,ControlActionsDefaults,ControlDispatcher,ControlDispatcherOptions}.swift`; `agtermCore/Sources/agtermctlKit/*` (session move, undo, paste, overlay files|expand, update, paste receive, session new --remote); `site/commands.html`. **Swift tests:** `ControlProtocolTests.swift`, `ControlPayloadsTests.swift`, `ControlEventProtocolTests.swift`, `ControlWindowProtocolTests.swift`, `SessionCompanionsCommandsTests.swift`, `SessionCloseCommandsTests.swift`, `OverlayCommandsTests.swift`, `PasteCommandsTests.swift`, `MiscCommandsTests.swift`, `ZmxCommandsTests.swift`.
**Rust side:** regenerate `conformance/catalog.yaml` and `conformance/ui-ids.yaml`
(`.venv/bin/python conformance/tools/gen_catalog.py --tag v0.45.0 --repo .upstream/agterm`); modify
`conformance/agterm_conformance/impls/swift_macos.py` (`PARITY_LEVEL = "0.45.0"`),
`conformance/selftests/{test_gen_catalog,test_impls}.py` (156 commands, 121 ids, the `session new` variants),
`crates/ngterm-gpui/src/ui_ids.rs` (`PENDING`: `link-hover`, `remote-pane-notice-{pane}`, `settings-confirm-quit`,
`update-available`); modify `crates/ngterm-proto/src/{command,request,result,tree,events}.rs`,
`crates/ngterm-core/src/{dispatch,projection}.rs`, `crates/ngterm-ctl/src/{main,session,session_overlay,session_io,companions,live,version,usage}.rs`;
create `crates/ngterm-ctl/src/{update,paste}.rs` where the tree needs them; conformance tests under
`conformance/tests/{protocol,cli}`.
**Apps:** desktop. Android and iOS: `ngterm-mobile` builds and its tests stay green with the new optional fields.
**ngterm's own:** `live.kill.pane` for `zmx.kill.pane`.
**Conformance:** the 31 keys the gate lists: commands `session.terminate`, `session.undo`, `session.remote.new`,
`session.companion.move`, `session.companion.promote`, `session.paste.text`, `session.overlay.files`,
`session.overlay.expand`, `update.check`, `live.kill.pane`; fields `result.macCatalog`, `result.recentID`,
`result.undoID`, `result.updates`, `tree.catalogViewers`, `tree.workspace.root`, `tree.session.scratchPaneID`,
`tree.session.scratchPendingMessages`, `tree.session.activePanes`, `tree.session.followsCompanions`,
`window.catalogViewers`; event `opener.run`; CLI `session move` (variants `--parent`, `--top-level`), `session undo`,
`session paste` (variant `--stdin`), `session overlay files`, `session overlay expand`, `paste receive`,
`update check`, `session new` variant `--remote`; ui `link-hover`, `remote-pane-notice-{pane}`,
`settings-confirm-quit`, `update-available`.

- [ ] Regenerate the catalog and ui ids; move the reference level and the selftest snapshots; park the 4 new ui ids
  in `PENDING`; drop the catalog exemption of `ui:remote-reconnect-note-{pane}`, which upstream removed (the GPUI
  element stays until Task 12 replaces it).
- [ ] Register the 10 commands with their request args and the not-supported refusal (`NAME is not supported by this
  host`) until their tasks land; add the 11 fields as optional, omitted while unset, in upstream's key order; add the
  `opener.run` event kind; update the key-order tests.
- [ ] Add the CLI leaves and variants with upstream's help and parse-time refusals (`session move --parent` and
  `--top-level` and their exclusions, `--index`, `session paste --stdin` with `--pane-id`, `session overlay files
  --go N|PATH`, `session overlay expand on|off|toggle`, `session undo --target UNDO_ID`, `update check`, `paste
  receive` local-only, `session new --remote HOST` and the options it refuses). No success stubs.
- [ ] `conformance/tests/cli/test_registered_ahead_cli.py` (recreated) holds the interim answers on the Rust build:
  the new leaves' help and the 10 refusals by name. The task that builds a command removes its case there and its id
  from `conformance/rust-passing.txt` in the same commit; Task 54 removes the module.
- [ ] Reference conformance tests that cover the keys, `since`-marked; a key no suite host can reach (ssh, a second
  machine, Sparkle) is exempted with its reason, as the catalog allows.
- [ ] Both catalog cargo tests, the command-tree test, the ui-id test, the selftests and the coverage gate pass;
  existing ratchet ids unchanged.

### Task 2: The pane mailbox across machines (#996, #1001)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `f61cb00f`, the `msg` part of `f30f8a06`; `AppStore+Messages.swift`, `MessageBus.swift`, `PresentationFrames.swift`, `PresentationHub.swift`, `RemotePresentationClient.swift`, `AppStore+RemotePresentation.swift`, `ControlServer+Messages.swift`. **Swift tests:** `AppStoreMessagesTests.swift`, `MessageBusTests.swift`, `PresentationMailRelayTests.swift`, `PresentationFramesTests.swift`, `ControlDispatcherMessagesTests.swift`, `MessageCommandsTests.swift`, server `ServerMessagesTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{messages.rs,messages/*,remote/hub.rs,remote/frames.rs,model/remote_presentation.rs,projection.rs,catalog/*}`, `crates/ngterm-headless/` tests.
**Apps:** desktop. Android and iOS: not reached (the apps have no mailbox); a `ngterm-mobile` test shows a `mail`
frame is ignored without error.
**ngterm's own:** `ngterm-headless` already serves `msg.*` through the core; this task proves it and adds the rest.
**Conformance:** new cases in `tests/protocol/test_messages*.py` against `ngterm-headless` (pending counts in its
tree), `since("0.43.0")`.

- [ ] A desktop pane addressing a remote row gets `unknown pane` with detail `remote session`.
- [ ] An ended row drops its main and split mail, a closed session its live scratch's; the headless tree and catalog
  carry pending counts.
- [ ] The `mail` presentation kind: an origin publishes each viewed session's unacked mail per pane in the snapshot
  and as a frame, coalesced to the next main turn, and sends a viewer only a map that differs from its last; a viewer
  keeps it and maps local panes to the origin's in the tree read-back. Each delivered message reaches every viewer of
  the recipient's session as a `message` event.
- [ ] Rust unit tests with the Swift cases; conformance cases.

### Task 3: Headless host-agent reads, kept flag and tint, a remote window's view state (#999)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `b4ac0ee0` commits "serve host-agent reads on agterm-server" and "server-kept flag and tint, saved remote view state, option parity"; `CatalogRoot.swift` (`surfaceCursor` off the window-only list), `CatalogProjection.swift`, `RemoteOperation+Request.swift`, `RemoteWindowViewState.swift`. **Swift tests:** `CatalogProjectionTests.swift`, `CatalogRootTests.swift`, `RemoteOperationRequestTests.swift`, `RemoteCatalogMirrorTests.swift`, `WindowLibraryRemoteTests.swift`, server `ServerHostReadsTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{commands/headless.rs,commands/surface.rs,catalog/*,remote/catalog/*,model/remote_windows.rs,model/snapshot.rs}`, `crates/ngterm-headless/`.
**Apps:** desktop. Android and iOS: their catalog client reads flag and tint from the catalog; a `ngterm-mobile`
catalog test shows a server-kept flag arrives.
**ngterm's own:** most reads are served already (Context); the task adds tests and `surface.cursor`.
**Conformance:** new cases in `tests/cli/test_headless_catalog_cli.py` and `tests/protocol/test_headless*.py`.

- [ ] `surface.cursor` reads the session server's screen on `ngterm-headless`; `events.read` and `session wait`,
  `session info` expiry, `session text --lines`, the tree's foreground program and `live list|screen|prune` work there
  (tests).
- [ ] Flag and tint are catalog fields kept by the server; a remote window sends them and reads them back, and an
  older server keeps them on the viewer.
- [ ] A remote window saves background, pane overrides by pane identity, companion fold, context, workspace focus and
  filter and flagged order, restored on reopen and through detach and reattach.
- [ ] Remote operations carry session.new's workspace-name, create-workspace and tint, companion tint,
  workspace.new's collapsed and tint, and multi-target close and move.
- [ ] Rust unit tests with the Swift cases; conformance cases.

### Task 4: Status and unseen clears applied at the origin (#999)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `b4ac0ee0` "clear remote status and unseen at the origin"; `AppStore+Status.swift`, `AppStore+RemotePresentation.swift`, `PresentationHub.swift` (`status.clear`, `status.seen`). **Swift tests:** `AppStoreStatusTests.swift`, `RemotePresentationStateTests.swift`, `PresentationHubTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{model/status.rs,remote/hub.rs,remote/frames.rs,model/remote_presentation.rs,commands/metadata.rs}`.
**Apps:** desktop. Android and iOS: ngterm's `pane.input` already clears the badge by the origin's rule (ngterm
extension); a `ngterm-mobile` test shows a phone key still clears it with an origin that lists `status.seen`.
**ngterm's own:** `pane.input` stays the phones' path; `status.clear`/`status.seen` are the desktop viewer's.
**Conformance:** behavior over ssh: unit tests; a `tests/behaviors` case on loopback ssh if the suite's harness
reaches it.

- [ ] A status clear or a seen on the viewer travels to the origin with its reason (key, submit, interrupt, select,
  manual, viewed); the origin applies its own reset rules. Typing forwards only from the pane that owns the status,
  plain keys once per status; seen reports are bounded to the first key and first submit after connect or a
  notification.
- [ ] `ngterm-headless` serves `session.seen` and clears the owning pane's status on `session.type` as injected input
  does on a desktop.
- [ ] Both kinds listed in the hello in this task, which builds both ends.

### Task 5: An attached row's lifecycle on its origin (#999)

**Depends on:** Tasks 1, 6. **Size:** L (split by command if the review asks).
**Upstream:** `b4ac0ee0` "run an attached row's lifecycle on its origin", "pane lifecycle on agterm-server"; `AttachedForward.swift`, `ZmxKillOutcome.swift`, `ControlServer+Zmx.swift`, `ControlServer+SessionClose.swift`, `ControlServer+Restart.swift`, `RemoteLayout`. **Swift tests:** `AttachedForwardTests.swift`, `ZmxKillOutcomeTests.swift`, `ControlDispatcherSessionCloseTests.swift`, `AppStoreRemoteLayoutTests.swift`, `ControlServerAttachedForwardTests.swift`, `ControlDispatcherZmxTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{commands/session.rs,commands/live*,commands/restart*.rs,remote/origin_sessions.rs,remote/split.rs,remote/split_mirror.rs,remote/layout.rs}`, `crates/ngterm-ctl/src/{session.rs,live.rs}`, `crates/ngterm-gpui/src/remote.rs`.
**Apps:** desktop. Android and iOS: End Session already terminates on the origin (ngterm extension); a
`ngterm-mobile` test shows a terminate answer closes the session there.
**ngterm's own:** End Session on HOST (ngterm extension) sends `session.terminate`, the wire form, to an origin that
lists it, and keeps its current form toward an older one.
**Conformance:** `session.terminate`, `live.kill.pane` cases against a local instance, `since("0.43.0")`.

- [ ] `session close --terminate` (wire `session.terminate`), restart, a pinned `live kill` (`live.kill.pane`),
  Convert to Companion, Duplicate, a new split and Close Split, the scratch and `session.restore` run once on the
  origin through its `ngtermctl`, never retried or done locally. A request the dispatcher refuses on its own args
  never leaves this machine; a pane token must name a pane of the origin's layout.
- [ ] Terminate closes here only the rows the origin reports closed; `session.close` reports `recentID`.
- [ ] Panes the origin adds after the attach attach here: a new or replacement split into an empty slot and the
  origin's scratch (refused while the row is not connected or the origin too old); each attached row mints its own
  key for the origin scratch.
- [ ] On `ngterm-headless`: kills hang up the pane's foreground job and run its exit transition; a restart escalates
  to SIGKILL before the new shell; `session restart --command` runs the line and returns to the login shell; all
  take operation receipts.
- [ ] Rust unit tests with the Swift cases; conformance cases.

### Task 6: The Live scratch in its own live session (#999)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `b4ac0ee0` "run the Mac scratch in its own daemon in Live sessions mode"; `Session.ScratchDaemon`, `AppStore+Scratch`, `Snapshot.swift`. **Swift tests:** `AppStoreLiveScratchTests.swift`, `SnapshotRoundTripTests.swift`, `LiveResetTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{model/session.rs,model/snapshot.rs,commands/quick.rs or the scratch module,live/*,projection.rs}`, `crates/ngterm-gpui/src/{quick.rs,live_runtime.rs}`.
**Apps:** desktop. Android and iOS: the presentation layout names the scratch session; the phones show the primary
and split only: record that, and a `ngterm-mobile` test that the extra layout entry is ignored.
**ngterm's own:** lazy restore: the restored scratch comes back hidden and unrealized until shown.
**Conformance:** `tree.session.scratchPaneID`, `scratchBacked` cases, `since("0.43.0")`.

- [ ] In Live mode a local scratch runs in a live session named for it; the snapshot saves it, a relaunch restores it
  hidden and adopts it; reap, claims and Live reset treat it as a pane's; the shell's exit ends it; `session.scratch
  --command` replaces it; a requested-Live fallback runs a plain shell and keeps the name for the next Live launch.
- [ ] Lead and cover follow the pane rules (`session lead --pane scratch`); the presentation layout and the remote tree
  name the scratch session; `tree` reports `scratchPaneID`.
- [ ] Rust unit tests with the Swift cases on all three OSes; conformance cases.

### Task 7: Remote Recent Closed and undo (#999, #1070)

**Depends on:** Tasks 1, 5. **Size:** L.
**Upstream:** `b4ac0ee0` "keep attached rows across a relaunch" (Recent Closed part), "undo and reopen closed sessions on remote rows"; `27eadcc2`; `RecentClosed.swift`, `AppStore+RecentClosed.swift`, `WindowLibrary+RecentClosed`, `pending-closes.json`. **Swift tests:** `RecentClosedTests.swift`, `WindowLibraryRecentClosedTests.swift`, `AppStorePendingCloseTests.swift`, `ControlRecentTests.swift`, `ControlDispatcherRecentTests.swift`, `RecentCommandsTests.swift`, `ControlDispatcherSessionCloseTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{model/recent_closed.rs,model/pending_close.rs,commands/recent.rs,commands/session.rs,catalog/*,remote/relaunch.rs}`, `crates/ngterm-ctl/src/{recent.rs,session.rs}`, `crates/ngterm-gpui/src/{app_menu*,remote.rs}`.
**Apps:** desktop only: the phones keep no Recent Closed.
**ngterm's own:** attached rows across a relaunch are ngterm's already; only the Recent Closed and undo parts are
taken.
**Conformance:** `session.undo`, `result.undoID`, `result.recentID` cases (local and `ngterm-headless`),
`since("0.43.0")`; the bare-reopen refusal `since("0.44.0")`.

- [ ] `ngterm-headless` keeps an undo grace for `session close --undoable` and a Recent Closed list: `session undo
  --target UNDO_ID` takes the `undoID` an undoable close answers; a pending close survives a stop as a final close and
  a crash through a journal finished before adopting sessions; `recent.list|open|clear` served; the catalog carries
  the list with a `recent.changed` delta; a close it cannot record answers `undoable: false`.
- [ ] A remote window's Terminate keeps the close undoable; Ctrl-Z/Cmd-Z, Open Recent and Reopen Last Closed read that
  server; `recent.*` and `session.undo` reach a server only with `--window`.
- [ ] A row attached from another machine and closed here is a `remote` entry in `recent list`; reopening it attaches
  again or has the origin reopen its own entry first; a bare reopen with a server window frontmost is refused and
  keeps the entry.
- [ ] Rust unit tests with the Swift cases; conformance cases.

### Task 8: Clicks resolved on the pane's host (#999)

**Depends on:** Tasks 5, 6. **Size:** M.
**Upstream:** `b4ac0ee0` "resolve link clicks on the pane's host"; `AppStore+LinkClickRequest.swift`, `RemoteLinkClick`, `LinkForward`. **Swift tests:** `AppStoreLinkClickRequestTests.swift`, `AppStoreForwardedClickTests.swift`, `PresentationLinkTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{remote/link_click.rs,remote/page_tunnel.rs,remote/ssh.rs,link_policy.rs}`, `crates/ngterm-gpui/src/terminal/*`.
**Apps:** desktop. Android and iOS: not reached (the phones open no links from a pane).
**ngterm's own:** `remote/page_tunnel.rs` opens the ssh forward; reuse it, one forward per port per pool.
**Conformance:** unit tests (needs ssh); a loopback-ssh behavior case if the harness reaches it.

- [ ] A click in a scratch running on its row's origin forwards there with the origin's scratch identity and cwd
  (the headless server tracks the scratch cwd); its session links use the origin's namespace.
- [ ] A loopback web link clicked in a program on another host opens the local end of an ssh forward once it answers,
  keeping path, query and fragment; a server window shares one forward per port until the window closes; an attached
  row uses its own ssh; a failed forward is refused on the row.
- [ ] A loopback URL page on a desktop origin is forwarded to a presenter that can forward it.

### Task 9: The presenter handover (#1008)

**Depends on:** Task 1. **Size:** S.
**Upstream:** `3a3073ea`; `PresentationHub.swift`, `RemotePresentationClient.swift`, `PresentationFrames.swift`. **Swift tests:** `PresentationFramesTests.swift`, `PresenterGrantTests.swift`, `RemotePresentationClientTests.swift`, server `ServerStreamsTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/remote/{hub.rs,frames.rs,client.rs,origin.rs}`.
**Apps:** desktop; Android and iOS through `ngterm-mobile`'s presentation client (Task 52 lists the kind for them).
**Conformance:** unit tests; the suite's two-viewer harness if it has one.

- [ ] The origin sends `presenter.vacant` to the mirrors that list it when the presenter's stream ends; each asks
  again through the existing acquire; the first wins; a repeat acquire from the holder offers no pending work twice.
- [ ] Older mirrors keep the reconnect-only behavior.

### Task 10: Remote work routed to the viewer leading each pane (#1012)

**Depends on:** Task 9. **Size:** L.
**Upstream:** `36f7db16`; `PresentationHub.swift`, `AppStore+Interactions.swift`, `AppStore+Presentation.swift`, `RemotePresentationClient.swift`, `ZmxLead.swift`. **Swift tests:** `PresentationHubTests.swift`, `AppStoreRemoteAskTests.swift`, `AppStoreRemoteOverlayTests.swift`, `AppStoreRemotePageTests.swift`, `SessionPickTests.swift`, `RemotePresentationStateTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/remote/{hub.rs,held.rs,pick.rs,page.rs,client.rs,frames.rs}`, `crates/ngterm-core/src/commands/live/lead.rs`, `crates/ngterm-core/src/projection.rs`, `crates/ngterm-ctl/src/tree.rs`.
**Apps:** desktop; Android and iOS send `lead.report` from `ngterm-mobile` (Task 52).
**Conformance:** `tree` `surfaces[].remote` and `presenters.viewers` read-back cases.

- [ ] `lead.report`: a viewer sends the origin panes it leads, after the hello answer, after a layout, on a lead
  change and on the tick, only when the set changed.
- [ ] New asks, picks, overlays, pages and status sounds go to the viewer leading their pane, else the grant holder;
  follow-ups go to the owner; answers are accepted only from the owner; losing a viewer takes back only its work; a
  clicked page and its refusal return to the clicking viewer; session-wide work follows the primary pane's lead.
- [ ] A headless origin offers held work on a grant, a lead report and after an owner leaves, batched per viewer.
- [ ] `tree` adds `surfaces[].remote` and `presenters.viewers`; the CLI prints "viewed by".
- [ ] A mirror leading the clicked pane forwards link clicks; one leading any pane sends status clear and seen.

### Task 11: Open work follows the pane lead (#1023, #1027)

**Depends on:** Task 10. **Size:** L.
**Upstream:** `1835fffd`, `c82fa3e8`; `AppStore+OpenWork.swift`, `AppStore+PageMove.swift`, `AppStore+RemoteAsk.swift`, `AppStore+RemoteOverlay.swift`, `PresentationHub.swift` (`offer.id`). **Swift tests:** `AppStoreOpenWorkTests.swift`, `AppStorePageMoveTests.swift`, `AppStoreRemoteAskTests.swift`, `PresentationHubTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/remote/{hub.rs,held.rs,page.rs,pick.rs,client.rs}`, `crates/ngterm-core/src/model/{ask.rs,remote_overlay.rs}`.
**Apps:** desktop; Android and iOS echo `offer` and hold asks they cannot show (Task 52).
**ngterm's own:** pages survive: a page no slot can show parks as ngterm does (`page_snapshot`), never ends
dismissed while a parked slot is possible.
**Conformance:** unit tests on the hub; a two-viewer behavior case if reachable.

- [ ] An open ask, pick or page follows the pane's lead between viewers and the origin; a dialog moving to a viewer
  waits for its row to be selected or its picker to close; a page moves as a candidate and the old viewer keeps it
  until the new one takes it; work a lost viewer held goes to the next taker or back to the origin.
- [ ] With `offer.id` negotiated every hand-over frame carries `offer` and the viewer echoes it; a reply to an earlier
  copy is refused; a viewer holds a pick while its modal is busy and a GUI ask while its row is off screen.
- [ ] A shown GUI ask or pick moves only to a viewer with `offer.id`; terminal asks and recovery still reach an older
  viewer.

### Task 12: The ended frame and the pane notice panel (#1030)

**Depends on:** Task 1. **Size:** L.
**Upstream:** `cff4d204`; `PresentationEnds`, `AppStore+AttachedRestore.swift`, `AppStore+RemoteLayout.swift`, `PaneLeadCover.swift` (`remote-pane-notice-{pane}`), the attach wrapper. **Swift tests:** `RemotePresentationClientTests.swift`, `AppStoreAttachedRestoreTests.swift`, `AppStoreRemoteLayoutTests.swift`, `PaneLeadCoverTests.swift`, server `ServerStreamsTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/remote/{hub.rs,client.rs,relaunch.rs,reconnect.rs,attach.rs}`, `crates/ngterm-core/src/model/remote_presentation.rs`, `crates/ngterm-session/src/attach_tty*` (no printed exit line), `crates/ngterm-gpui/src/pane_lead.rs` (the panel; `remote-pane-notice-{pane}` off `PENDING`, `remote-reconnect-note-{pane}` replaced).
**Apps:** desktop; Android and iOS close an ended session silently and show the notice (Tasks 52, 53).
**ngterm's own:** attached rows across a relaunch (ngterm's): a relaunch closes a row whose origin no longer has the
session instead of the banner's "gone" entry; the banner keeps unreachable machines.
**Conformance:** `ended` unit tests; the surface node's `attachEnded` and `reconnect` read-back cases where a local
instance can show them; ui `remote-pane-notice-{pane}` exempted with ssh.

- [ ] The origin records every session it removes for good and finishes each viewer's stream with a final `ended`;
  a reconnect to such a session is answered hello then `ended`; a session in its undo grace keeps being presented;
  a session rebuilt under its old id is dropped from the record.
- [ ] The viewer stops for good on `ended` and closes the row without a notice; a local split keeps the row; a
  relaunch closes a row whose origin no longer has the session.
- [ ] The attach prints nothing after ssh exits except a mode reset; a remote pane consumes the "Process exited"
  line; a held exit pings an origin that sends `ended`, else shows "SESSION on HOST ended".
- [ ] One bottom panel for the ended and the reconnecting state with ssh's last reason, read back as `attachEnded`
  and `reconnect` on the surface node; a remote window row's panel omits "any key closes".
- [ ] `ngterm-gpui`'s ui-id test reads every catalog id, `removed-upstream` ones included: keep
  `remote-reconnect-note-{pane}` on the panel's reason line, or make the test skip `removed-upstream` entries in this
  commit.

### Task 13: A desktop window served as a remote window (#1018, core)

**Depends on:** Tasks 1, 7. **Size:** L.
**Upstream:** `4ed1c518` (catalog parts), `b374388f` (origin catalog keeps a confirmed pane); `OriginCatalog.swift`, `CatalogStream.swift`, `CatalogOperationBook.swift`, `CatalogPublisher.swift`, `WindowLibrary+OriginCatalog`. **Swift tests:** `OriginCatalogTests.swift`, `OriginCatalogScopeTests.swift`, `CatalogStreamTests.swift`, `CatalogOperationBookTests.swift`, `CatalogPublisherTests.swift`, `WindowLibraryOriginCatalogTests.swift`, `CatalogFramesTests.swift`, `CatalogDiffTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{catalog/*,commands/catalog.rs,commands/window.rs,commands/recent.rs,model/window_library.rs,model/recent_closed.rs}`, `crates/ngterm-proto/src/result.rs`, `crates/ngterm-ctl/src/{catalog.rs,window.rs}`.
**Apps:** desktop (an origin on any of the three OSes). Android and iOS: their catalog client reaches a desktop
origin's window too; a `ngterm-mobile` catalog test against a desktop-origin catalog.
**ngterm's own:** the refusal "catalog.subscribe is served only by ngterm-headless" becomes upstream's Live-mode
refusal for a desktop without Live sessions; rust-build.md's table moves with it.
**Conformance:** `result.macCatalog`, `window.catalogViewers`, `tree.catalogViewers`, `catalog subscribe --window`
cases against a local Live instance, `since("0.43.0")`.

- [ ] A desktop in Live mode answers `catalog.subscribe` and `catalog.op` for the window `--window` names: one
  catalog per window, kept until quit; an op runs in its window; a targeted op stays inside it; a workspace holding
  attached rows is not deleted.
- [ ] Receipts persist through the window's store; a closed or deleted window's file is never written; creation runs
  without selecting; undo, Recent Closed and `workspace.new` keep the origin's selection; per-window Recent Closed
  (list, clear, reopen refusing an entry restored into another window); a refused frame ends a stream with its reason.
- [ ] `version` reports `macCatalog`; `window.list` and `tree` report `catalogViewers`; flag, tint, undo and recent
  open take `--op-id` and `--epoch`; a conversion sent from a viewer does not select or focus on the origin; a split
  added from a viewer takes no focus.

### Task 14: Open a desktop window as a remote window (#1018, viewer)

**Depends on:** Task 13. **Size:** M.
**Upstream:** `4ed1c518` (viewer parts and the lead fixes); `RemoteOriginWindow.swift`, `RemoteCatalogMirror.swift`, `WindowLibrary+Remote.swift`, `AppActions+RemoteCatalog`. **Swift tests:** `RemoteOriginWindowTests.swift`, `RemoteCatalogMirrorTests.swift`, `RemoteCatalogMirror+DetachTests.swift`, `RemoteCatalogActionsTests.swift`, `WindowCommandsTests.swift`, ui `RemoteWindowUITests`.
**Rust side:** modify `crates/ngterm-core/src/{remote/catalog/*,commands/remote_window.rs,model/remote_windows.rs}`, `crates/ngterm-ctl/src/window.rs`, `crates/ngterm-gpui/src/{remote.rs,remote_strip.rs,app_menu*}`.
**Apps:** desktop. Android and iOS: their machine list already offers a desktop origin's sessions; record "no window
picker on the phones".
**Conformance:** `window remote open --origin-window` parse and refusal cases; the picker UI exempted with ssh.

- [ ] File > Open Remote Window… and `window remote open HOST --origin-window W` ask a desktop origin for its windows
  and open the one picked; one window needs no question; an origin not running Live sessions is refused before any
  window is made.
- [ ] A desktop-origin window's rows take the lead on a user's open, for rows this machine creates, reopens or
  brings back by undo, never on reconnect or relaunch; the mirror keeps the claim of a pane still starting.
- [ ] Clear Menu and `recent clear` act in that window alone; Clear Flagged works; a window still connecting
  refuses.

### Task 15: New Remote Session (#1034, #1061)

**Depends on:** Tasks 1, 5. **Size:** M.
**Upstream:** `71172775`, `1f27a585`; `RemoteSessionCreate.swift`, `ControlServer+RemoteSessionNew.swift`, `BuiltinAction.swift` (`new_remote_session`), `PaletteCatalog.swift`, `RemoteSession.optionArgument`. **Swift tests:** `RemoteSessionCreateTests.swift`, `RemoteSessionTests.swift`, `BuiltinActionTests.swift`, `PaletteCatalogTests.swift`, `ControlServerRemoteSessionNewTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{remote/origin_sessions.rs,commands/session.rs,keymap/*,palette_catalog.rs,remote/companions.rs}`, `crates/ngterm-ctl/src/session.rs`, `crates/ngterm-gpui/src/{app_menu*,remote.rs,picker/*}`.
**Apps:** desktop. Android and iOS: their New Session is ngterm's own; record that.
**ngterm's own:** Attach Remote's New Session (ngterm extension) stays; File > New Remote Session… uses the same
create path in `origin_sessions.rs` and attaches into the workspace current at entry.
**Conformance:** `session new --remote` refusals (placement and creation fields the row cannot carry), keymap
`new_remote_session` listing, `since("0.43.0")`.

- [ ] `session.remote.new` identifies the host strictly (a Live desktop or `ngterm-headless`), picks the origin's
  window, runs the origin's `session new` once and attaches the result into the workspace captured at entry.
- [ ] File > New Remote Session…, the keyless `new_remote_session` action and its palette row, disabled with no
  remotes.
- [ ] Values travel joined to their flag when nonempty and as their own word when empty, for remote sessions and
  companions (`--name -label`, `--cwd ""`).

### Task 16: Move a companion under another session; Move to and Move Under (#1014, #1081)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `83144974`, `93fa13f5`; `AppStore+SessionMoves.swift`, `SidebarDrop.swift`, `RemoteCatalogActions.swift`, `AttachedForward.swift`, `WorkspaceSidebar+ContextMenu.swift`. **Swift tests:** `AppStoreCompanionsTests.swift`, `ControlDispatcherCompanionsTests.swift`, `SessionCompanionsCommandsTests.swift`, `SidebarDropTests.swift`, `WorkspaceSidebarCompanionsTests.swift`, `AppActions+RemoteCatalogTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{model/session_moves.rs,model/companions.rs,commands/companions.rs,commands/session.rs,sidebar_drop.rs,remote/companions.rs,catalog/*}`, `crates/ngterm-ctl/src/{session.rs,companions.rs}`, `crates/ngterm-gpui/src/sidebar/*`.
**Apps:** desktop. Android and iOS: their sessions list regroups from the tree; a `ngterm-mobile` test of a moved
companion.
**Conformance:** `session.companion.move` cases, `since("0.43.0")`; the sibling-only error now names `--parent`.

- [ ] `session move --parent P [--index N]` moves one companion under another top-level session of the same window,
  keeping the same session; a row attached from another host joins only a group from the same origin; the
  sibling-only refusal names `--parent`.
- [ ] Sidebar drop: a single companion dropped on a top-level row becomes its first companion; one dropped in a gap
  or on another group's row lands there; flagged layouts keep sibling-only drops.
- [ ] Row menu: Move to lists the destinations; Move Under lists the parents grouped by workspace and is left out
  with no eligible parent.
- [ ] A server window's move goes to the server under an operation id; an attached row's move runs on its origin,
  then here; an older server answers "too old for companion moves".

### Task 17: Top-level sessions, core and control API (#1069)

**Depends on:** Task 1. **Size:** L.
**Upstream:** `078c2829`; `AppStore+Root`, `Workspace.swift`, `Snapshot.swift`, `CatalogRoot.swift` (`provision`, `ensureRoot`), `ControlTargetResolver.swift`, `AppStore+Catalog.swift`, `RecentClosed.swift`. **Swift tests:** `AppStoreRootTests.swift`, `AppStoreCurrentWorkspaceTests.swift`, `AppStoreNavigationTests.swift`, `SnapshotRoundTripTests.swift`, `CatalogRootTests.swift`, `ControlResolveTests.swift`, `RecentClosedTests.swift`, `ZmxCommandsTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{model/workspace.rs,model/store.rs,model/snapshot.rs,model/navigation.rs,model/recent_closed.rs,resolve.rs,commands/workspace.rs,commands/session.rs,commands/live/*,catalog/*,projection.rs}`, `crates/ngterm-proto/src/tree.rs`.
**Apps:** desktop; Android and iOS group root sessions as "Top-Level Sessions" (Task 53); `ngterm-mobile` reads
`root: true`.
**Conformance:** `tree.workspace.root`, `session new --workspace root`, `session move root`, `workspace focus
--target root`, the root refusals of workspace-only commands, the last workspace deletable, `since("0.44.0")`.

- [ ] One implicit root container per window and per headless catalog, stored after the named workspaces, shown
  first, persisted with a snapshot marker, reported in `tree`, the catalog and `live.tree` as a workspace node with
  `root: true`, adopted by a mirror only from an owner that marks it.
- [ ] Workspace-only commands refuse on the root; display-order walks start with the root; flat lists drop the
  workspace label for a root session; the last named workspace can be deleted.
- [ ] `root` addresses the top-level sessions in `session.new`, `session.move --workspace`, `live attach` and
  `live attach group --workspace`, `workspace focus --target root`; a remote window refuses rename, delete, move and
  tint of a root before forwarding.
- [ ] A closed top-level session's Recent Closed entry names no workspace and reopens among the top-level sessions.

### Task 18: Top-level sessions in the sidebar and menus (#1069)

**Depends on:** Task 17. **Size:** M.
**Upstream:** `078c2829` (UI parts); `WorkspaceSidebar*.swift`, `AppActions`, `BuiltinAction.swift` (`new_root_session`), `PaletteCatalog.swift`. **Swift tests:** `WorkspaceSidebarTests.swift`, `BuiltinActionTests.swift`, `PaletteCatalogTests.swift`, ui `SidebarRootUITests`.
**Rust side:** modify `crates/ngterm-gpui/src/{sidebar/*,app_menu*,palette/*}`, `crates/ngterm-core/src/{keymap/*,palette_catalog.rs,sidebar_drop.rs}`.
**Apps:** desktop.
**ngterm's own:** the sidebar search keeps root sessions as matches with no workspace row.
**Conformance:** ui tests of the root rows and `new_root_session`, `since("0.44.0")`.

- [ ] Root sessions render as unindented top-level rows above the workspace rows; a top-level parent's triangle sits
  inside its selection pill; workspace drag counts named workspaces only.
- [ ] Drag into the gap above the first workspace row or onto a root row joins the root; a folder dropped on a root
  row opens there; Move to lists Top-Level Sessions first; a root row offers Focus and Add to Focus, labeled
  "Top-Level Sessions".
- [ ] File > New Top-Level Session, its palette row and the keyless `new_root_session`; new sessions follow the
  focused container.

### Task 19: A session becomes a companion and back (#1073)

**Depends on:** Tasks 16, 17. **Size:** M.
**Upstream:** `74af7eea`; `AppStore+CompanionPromotion.swift`, `AppStore+SessionMoves.swift`, `SidebarDrop.swift`. **Swift tests:** `AppStoreCompanionsTests.swift`, `SidebarDropTests.swift`, `ControlDispatcherCompanionsTests.swift`, `SessionCompanionsCommandsTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{model/session_moves.rs,model/companions.rs,commands/companions.rs,sidebar_drop.rs,remote/companions.rs}`, `crates/ngterm-ctl/src/session.rs`, `crates/ngterm-gpui/src/sidebar/*`.
**Apps:** desktop.
**Conformance:** `session.companion.promote` cases, `--parent` with a top-level session, `since("0.44.0")`.

- [ ] A top-level session dropped on the center of another top-level row becomes its first companion with its own
  companions; `session move --parent` accepts a top-level session.
- [ ] `session move --target C --top-level [WORKSPACE | --after X | --before X]` (wire `session.companion.promote`)
  makes a companion top-level, by default right after its former group; an older app answers "the running app is too
  old for companion promotion"; a plain move on a companion refuses, naming `--top-level`.
- [ ] Drop on a workspace row or in a gap among top-level rows, and the workspaces at the top of Move to, promote.
- [ ] A server window's row is promoted by its server; an attached row on its origin when its parent comes from that
  origin; a promoted remote row starts following its own companions (Task 20).

### Task 20: Follow origin companions on attached rows (#1044)

**Depends on:** Tasks 1, 12. **Size:** L.
**Upstream:** `de4e5171`; `AppStore+CompanionMembership.swift`, `CompanionFollow`, `WindowLibrary` (`markFollowed`), `PresentationHub.swift` (`companions`), `RemotePageChannel.swift`. **Swift tests:** `AppStoreCompanionMembershipTests.swift`, `AppStoreFollowCompanionsTests.swift`, `WindowLibraryFollowCompanionsTests.swift`, `PresentationHubTests.swift`, `RemotePresentationStateTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{remote/hub.rs,remote/frames.rs,remote/companions.rs,remote/companion_page.rs,remote/page_channel.rs,model/remote_companions.rs,model/saved_remote_rows.rs,model/window_library.rs,projection.rs}`, `crates/ngterm-ctl/src/tree.rs`.
**Apps:** desktop. Android and iOS: their session list shows companions from `live.tree` already; a
`ngterm-mobile` test that a `companions` frame is accepted when listed.
**ngterm's own:** saved attached rows (ngterm's) store the handled set with the row.
**Conformance:** `tree.session.followsCompanions` unit tests (needs ssh); exempted in the catalog with ssh.

- [ ] An origin sends its ordered companion list in the snapshot and as a `companions` frame one turn after a tree
  change, only to viewers listing the kind and only when it differs.
- [ ] An attached row keeps the handled origin companion ids, saved with the row, and attaches each new one without
  taking the lead or the selection; one closed here stays closed; two copies get one row; a failed attach waits for
  the next change or reconnect; every copy (open, pending close, closed window) is marked.
- [ ] A desktop page root follows through a membership-only observer; `tree` reports `followsCompanions`; the CLI
  shows "follows companions".

### Task 21: Attach into a named workspace (#1049)

**Depends on:** Task 17. **Size:** S.
**Upstream:** `53e41b61`; `ControlServer+Zmx.swift`, `ControlServer+RemoteGroup.swift`, `ZmxCommands.swift`. **Swift tests:** `ControlServerZmxTests.swift`, `ControlServerRemoteGroupTests.swift`, `ZmxCommandsTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{commands/live/attach*.rs,remote/attach.rs,remote/group_attach.rs}`, `crates/ngterm-ctl/src/live.rs`.
**Apps:** desktop.
**Conformance:** `live attach --workspace|--workspace-name|--create-workspace` parse and refusal cases,
`since("0.44.0")`.

- [ ] `live attach` takes `--workspace`, `--workspace-name` and `--create-workspace` for a row that stands alone; a
  companion joining its parent's row goes where that row is; a blank `--workspace` fails to resolve; the workspace is
  created only once the row can be placed.

### Task 22: Paste and drop files and images, locally and into remote panes (#1035)

**Depends on:** Task 1. **Size:** L.
**Upstream:** `9944602a`; `PasteOffer.swift`, `PasteBundle.swift`, `PasteStaging.swift`, `RemoteSession.swift` (`pasteReceiveCommand`), `ControlServer+PasteTransfer.swift`, `PasteCommands.swift`. **Swift tests:** `PasteOfferTests.swift`, `PasteBundleTests.swift`, `PasteStagingTests.swift`, `PasteCommandsTests.swift`, `ControlServerPasteTransferTests.swift`.
**Rust side:** create `crates/ngterm-core/src/paste_transfer/{offer,bundle,staging}.rs`; modify `crates/ngterm-ctl/src/paste.rs` (`paste receive`), `crates/ngterm-gpui/src/{terminal/*,pane.rs,remote.rs}` (Ctrl+V/Cmd-V, Edit > Paste, drop), `crates/ngterm-core/src/{clipboard_policy.rs,remote/ssh.rs}`.
**Apps:** desktop. Android and iOS: the phones' file sending is ngterm's `agent upload`; not changed.
**Platforms:** the clipboard's file list and image: macOS `NSPasteboard` (file URLs, PNG/TIFF), Linux through GPUI's
clipboard (`text/uri-list`, `image/png` on Wayland and X11), Windows `CF_HDROP` and `CF_DIBV5`/PNG; a drop on every OS
through GPUI's external paths.
**ngterm's own:** `paste receive` stages under the same private, size-capped rules as `agent upload`.
**Conformance:** `paste receive` cases (stdin bundle in, JSON paths out, refusals), `session paste` with an image-only
clipboard where the suite can seed one, `since("0.44.0")`.

- [ ] One precedence for every paste and drop: files and folders paste as shell-escaped paths; otherwise text as
  text; otherwise a clipboard image is saved as a PNG and its path pasted (locally too).
- [ ] The versioned bundle with its bounded, validating reader; `ngtermctl paste receive` stages a bundle read on
  stdin and prints the staged paths as JSON, reached over plain ssh stdio.
- [ ] Files or an image pasted into a remote pane are copied to that host first, with progress and failures shown;
  the shortcut matches by the layout's chord rule; errors show the message.

### Task 23: Session links from other apps; plain-text session links (#1041, `5eee361e`)

**Depends on:** none. **Size:** M.
**Upstream:** `cc610ded`, `5eee361e`; `LaunchHandoff.swift`, `agtermApp.swift`, `Info.plist` (URL types), libghostty's URL pattern. **Swift tests:** `LaunchHandoffTests.swift`, `WindowLibrarySessionLinkTests.swift`, `LinkPolicyTests.swift`.
**Rust side:** modify `crates/ngterm-gpui/src/{instance/*,activation.rs,app.rs}`, `crates/ngterm-core/src/link_policy.rs` (plain-text detection), packaging: the Linux `.desktop` file (`MimeType=x-scheme-handler/ngterm;`), the macOS bundle's `CFBundleURLTypes`, the Windows installer's `ngterm` protocol key.
**Platforms:** macOS `application:openURLs:` through GPUI; Linux the `.desktop` handler and the running instance's
D-Bus activation (`GApplication` `Open`); Windows the protocol key and the single-instance forward.
**Apps:** desktop. Android and iOS: not reached (no session links from other apps there).
**ngterm's own:** `ngterm://`, not `agterm://`.
**Conformance:** a behavior case that runs the CLI form of a link open on a local instance where the harness can;
otherwise unit tests on the handoff.

- [ ] `ngterm://session/<id>` from another app selects that session and raises its window, starting ngterm when
  needed; the id must name exactly one open row; gates match the in-pane link.
- [ ] A cold launch by link or by folder keeps every saved window; a cold link waits for the restored windows'
  raises; a replacement link keeps the wait.
- [ ] Plain-text `ngterm://session/<id>` in pane output is a clickable link.

### Task 24: Take back a lead lost with the link (#1072, zmx 0008)

**Depends on:** none. **Size:** L.
**Upstream:** `9fdf74cd`; `scripts/zmx-patches/0008-reclaim-dropped-lead.patch`, `RemoteReconnectBook`, `RemoteAttachLines.scratchAttach`, `ZmxLead.swift`. **Swift tests:** `ZmxLeadTests.swift`, `RemoteReconnectTests.swift`, `check.py` reclaim cases.
**Rust side:** modify `crates/ngterm-session/src/server/{lead.rs,attach.rs,clients.rs}`, `crates/ngterm-session/src/{protocol.rs,attach_tty*,client*}`, `crates/ngterm-core/src/remote/{reconnect.rs,attach.rs}`, `crates/ngterm-core/src/live/*`.
**Apps:** desktop; Android and iOS pass the reclaim token on reconnect (Task 52).
**ngterm's own:** the attach contract's names: an identity token and `NGTERM_LIVE_MANAGED_RECLAIM` (rust-build.md's table
gains the row).
**Conformance:** `ngterm-session` e2e tests on real PTYs; a `live.lead` behavior case on a local instance.

- [ ] Every managed attach sends its token after its claim; on a reconnect the token of the attach that led at the
  drop. At start such an attach leads while the leader is the named attach, or one that filled a vacancy without a
  claim and has sent no key, paste or mouse press since (control keys, Esc, kitty keys and kitty paste events count;
  a terminal's own replies, focus reports and mouse motion do not). An older server ignores it.
- [ ] The viewer keeps the leading attach's token from the drop through the reconnect wait; an origin scratch books
  its own; a claiming attach that drops before its first report reclaims its own token.

### Task 25: Leads taken back after a relaunch or a reopened window (#1082)

**Depends on:** Task 24. **Size:** M.
**Upstream:** `ac745fe5`; `AppStore+AttachedRestore.swift`, `AppStore+Snapshot.swift`, `AttachedSnapshot.swift`, `RemoteWindowViewState.swift`, `WindowLibrary+Remote.swift`. **Swift tests:** `AppStoreAttachedRestoreTests.swift`, `SnapshotRoundTripTests.swift`, `WindowLibraryRemoteTests.swift`, `RemoteReconnectTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{model/snapshot.rs,model/saved_remote_rows.rs,remote/relaunch.rs,remote/reconnect.rs,live/*}`, `crates/ngterm-gpui/src/live_runtime.rs`.
**Apps:** desktop. Android and iOS: the phones save no layout; not reached.
**ngterm's own:** attached rows across a relaunch (ngterm's) save the reclaim token with the row.
**Conformance:** a local Live relaunch case: a pane another attachment filled without use comes back led.

- [ ] Each save keeps the lead a pane held; the first attach after a launch or a reopened window offers it once with
  no claim under Task 24's rule; a remote window offers it on its first snapshot only; a local fallback keeps the
  saved token for the next Live attach; finalizing a session forgets its panes' leads.
- [ ] A pane waiting to reconnect saves its parked token; finalizing a session cancels its reconnect waits; closing a
  remote window ends its panes' reconnect waits.

### Task 26: The cover: Reconnecting, the lead during a reconnect, clicks (#1066, #1071, #1095, #1100)

**Depends on:** Task 12. **Size:** M.
**Upstream:** `38a27624`, `61b347a5`, `18dde27b`, `1f3ec21d`; `PaneLead.swift` (`take`), `PaneLeadCover.swift`, `ControlServer+PaneLead.swift`, `DashboardView.swift`. **Swift tests:** `PaneLeadCoverTests.swift`, `PaneLeadTests.swift`, `ControlServerPaneLeadTests.swift`.
**Rust side:** modify `crates/ngterm-gpui/src/{pane_lead.rs,dashboard/*}`, `crates/ngterm-core/src/{commands/live/lead.rs,remote/reconnect.rs}`.
**Apps:** desktop; Android and iOS covers in Task 53.
**Conformance:** `session lead` during a reconnect (unit), ui cover cases on a local Live pane covered by a second
attach.

- [ ] The cover reads "Taking over…" only for an attach that claims the lead and "Reconnecting…" for one that does
  not.
- [ ] `session lead` and a fresh key on a reconnecting cover queue the claim for the first report; the cover shows
  "Press any key or click to use it here".
- [ ] A click on the "In use from another Mac" cover takes the lead as a key does; a click on the reconnect panel or
  a waiting pane's cover retries at once; dashboard cells keep their click-through and show no takeover hint.

### Task 27: Hold a Live pane's program until its terminal attaches (#1083)

**Depends on:** Task 1. **Size:** L.
**Upstream:** `6ddbc3bd`; zmx `0013-hold-until-attach.patch` and `0005`'s setsid acknowledgement, the session host's held create, `ControlArgs.attachPending`, `Session.rendersPane`, `exitConfig`. **Swift tests:** `SessionHostServerTests.swift`, `HostBackendTests.swift`, `ControlServerRestartTests.swift`, `CommandRestoreTests.swift`, `RemoteCatalogActionsTests.swift`.
**Rust side:** modify `crates/ngterm-session/src/{server/spawn/*,server/pane*,server/attach.rs,launch*}`, `crates/ngterm-core/src/{commands/session.rs,commands/restart*.rs,commands/companion_duplicate.rs,remote/origin_sessions.rs}`, `crates/ngterm-proto/src/request.rs` (`attachPending`), `crates/ngterm-ctl/src/session.rs`, `crates/ngterm-gpui/src/{overlay.rs,live_runtime.rs}`.
**Apps:** desktop. Android and iOS: a phone's New Session with a command attaches and releases the hold through
`ngterm-session attach`; a `ngterm-mobile` e2e item.
**ngterm's own:** `ngterm-session` creates panes itself; the hold is its create option, under `NGTERM_LIVE_*`.
**Conformance:** a `--command` program that queries the terminal at startup gets the attached terminal's answer
(OSC 10/11) on a local Live pane; a fast command's output reaches the pane; `since("0.44.1")`.

- [ ] A pane created with a program parks it before exec until the first leading terminal's start (after the resize)
  or the bound: 5 s locally, 30 s on `ngterm-headless`; a kill or teardown before release never runs it; plain login
  shells start at once.
- [ ] A held pane reports no foreground; restart confirms only once its command runs; a restart of a pane the window
  does not lay out asks no hold.
- [ ] `--attach-pending` on a session or companion created with a command, Duplicate as Companion, a scratch with a
  command and restart toward a server; a far CLI too old for it refuses and the viewer reruns without it.
- [ ] A `--wait` pane keeps its hold across a background change and a config reload; a Live `--wait` pane's fast
  success is not drawn as "failed to launch".

### Task 28: Attach client output and cleanup (zmx 0007, 0011, 0012)

**Depends on:** none. **Size:** M.
**Upstream:** `603e53f0`, `97ba1655`, `scripts/zmx-patches/{0007-drain-output-on-exit,0011-init-keeps-frame-boundary,0012-bounded-signal-cleanup}.patch` and their zig tests.
**Rust side:** modify `crates/ngterm-session/src/{attach_tty*,client*,server/clients.rs,server/lifecycle.rs}`; e2e tests in `crates/ngterm-session/tests`.
**Apps:** desktop; Android and iOS through `ngterm-session attach` on the origin (no mobile code).
**Platforms:** termios on macOS and Linux; the Windows console attach has its own flush: give it the same deadline.
**Conformance:** `session new --command ... --wait` on a Live pane keeps its last output, `since("0.44.0")`.

- [ ] After a hangup that is not a detach or a dead server the client reads to EOF and writes stdout under one 2 s
  deadline; the server keeps sending unread output to its clients up to a shared 2 s deadline and takes no new
  attach, input or command meanwhile; a kill ends at once.
- [ ] A client stopped by a signal flushes, restores the terminal at once and gives the reset 100 ms.
- [ ] A client's first start never cuts a half-sent frame.
- [ ] Tests reproduce each case failing on the old code (AGENTS.md > Testing).

### Task 29: Publish a respawn past the reply's wait (#1057)

**Depends on:** none. **Size:** M.
**Upstream:** `b374388f`; `ZmxLifecycle.swift`, `ServerActions+Restart.swift`, `ControlServer+Restart.swift`. **Swift tests:** `ZmxLifecycleTests.swift`, `WindowLibraryRestartTests.swift`, `ControlServerRestartTests.swift`, server `ServerActionsRestartTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{commands/restart.rs,commands/restart_live.rs,remote/respawn.rs}`.
**Apps:** desktop; Android and iOS reattach on the published respawn (a `ngterm-mobile` test).
**Conformance:** unit tests with a slow restart.

- [ ] Past the 10 s reply a follow keeps looking for up to 60 s and publishes the respawn once the shell shows up;
  restart holds are counted per pane; a follow stops on a later restart's kill, the pane closing past undo, a parent
  respawn or the pane's exit record; a session in its undo grace keeps its follow.

### Task 30: Pane leaders, quit capture and a closed pane's job without a listing (#1043, #1101, #1025)

**Depends on:** none. **Size:** S.
**Upstream:** `6c357ddd`, `2eedd326`, `6a8e025f`. **Swift tests:** `ZmxDaemonForegroundTests.swift`, server `PaneObserverTests.swift`, `ProcTableTests.swift`, `ServerPanesTests.swift`.
**Rust side:** tests in `crates/ngterm-core/src/{restore/*,commands/live*}`, `crates/ngterm-session/tests`, `crates/ngterm-headless/tests`; code only where a test fails.
**Apps:** desktop.
**ngterm's own:** `ngterm-session` owns each pane's child, so no listing can stall these reads (Context).
**Conformance:** existing restore and live ids.

- [ ] Tests: with one live session stopped (SIGSTOP on its child), quit capture, `restore.capture`, the tree's
  foreground, Duplicate as Companion, restart and a kill's hangup still read the others' leaders.
- [ ] Tests: closing a session on `ngterm-headless` hangs up a `--command` program running in its own group.
- [ ] Test: a pane whose program's `/proc` stat name is cut inside a multibyte character keeps its foreground read
  (`crates/ngterm-session/src/procfs.rs` decodes only the fields around the name today).

### Task 31: Hidden splits after a Live relaunch (#1091, #1092)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `ed8f473a`, `52b41c97`, `664e9971`, `d01832ff`; `AppStore+ControlTree.swift`, `AppStore+Messages.swift`, `AppStore+Panes.swift`, `ZmxSupport.swift` (daemon probe), `Session.swift` (`paneRole(forToken:)`). **Swift tests:** `AppStoreHiddenSplitExitTests.swift`, `AppStoreMessagesTests.swift`, `WindowLibraryTests.swift`, `SessionTests.swift`, `ControlServerSurfaceIOTests.swift`, `ControlServerRestartTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{messages.rs,model/session.rs,model/panes.rs,commands/surface_target.rs,commands/messages.rs,commands/font.rs,commands/live/*,projection.rs}`.
**Apps:** desktop.
**ngterm's own:** lazy restore: a pane with no terminal answers `session not realized` already; the task aligns the
split refusals with upstream's.
**Conformance:** `tree.session.scratchPendingMessages`, mail to a hidden split, `--pane-id` of a surfaceless split,
the refusal texts, `since("0.45.0")`.

- [ ] A local pane with no terminal is a live mail pane while its live session runs (the probe: running with its
  leader, absent, unknown; the leader pid checked on every mail access); a confirmed kill of such a pane drops its
  mail; the tree lists the split's `paneID`; `scratchPendingMessages`.
- [ ] On the primary's exit a surfaceless split is promoted unless its session is known gone, carrying its pending
  command and cwd.
- [ ] `--pane-id` resolves a surfaceless primary or split; a right pane with no terminal answers `session not
  realized` when the split exists and `session has no split pane` when not, in `session text|type|paste|restart`,
  `font.*` and `session.lead`; a token for the primary never falls back to the split.

### Task 32: `session paste --stdin` (#1091)

**Depends on:** Tasks 1, 31. **Size:** S.
**Upstream:** `47ab7441`; `ControlServer+SurfaceIO.swift`, `PageSessionRefusal.swift`. **Swift tests:** `ControlServerSurfaceIOTests.swift`, `PasteCommandsTests.swift`, server `ServerCommandPolicyTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/commands/{typing.rs,surface_target.rs,headless.rs}`, `crates/ngterm-ctl/src/session_io.rs`, `crates/ngterm-term` (paste through the encoder).
**Apps:** desktop.
**Conformance:** `session.paste.text` cases (bracketed framing, control bytes replaced, `--pane-id` to the split and
the scratch, `session not realized`), `since("0.45.0")`.

- [ ] `session paste --stdin` pastes its input through the terminal's paste encoder without the clipboard;
  `--pane-id` reaches the split and the scratch; an unknown token refuses unless `--pane` names a fallback;
  `ngterm-headless` refuses it; a viewer of a server window pastes through its own surface.

### Task 33: A pane another window holds stays alive (#1122)

**Depends on:** none. **Size:** S.
**Upstream:** `df7dec54`; `WindowLibrary.swift` (`paneClaims`), `AppStore+Panes.swift`. **Swift tests:** `WindowLibraryTests.swift`, `WindowLibraryClaimsTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/model/{window_library.rs,store.rs,panes.rs}`.
**Apps:** desktop.
**Conformance:** unit tests (two windows holding one pane needs an older build's file: seed it).

- [ ] Session close, split close, the Live scratch end and window delete skip panes another window, a closed window
  or a pending undo holds: no kill, no viewer `ended`, no lead or reconnect clears, the split's mail kept.

### Task 34: A split session stays active while either pane works (#1016)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `07ef04da`; `AppStore+Status.swift`, `AppStore+Panes.swift`, `PresentationFrames.swift`, `AppStore+RemotePresentation.swift`. **Swift tests:** `AppStoreStatusTests.swift`, `AppStoreTreeProjectionTests.swift`, `ControlServerStatusTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{model/status.rs,commands/metadata.rs,projection.rs,remote/hub.rs}`.
**Apps:** desktop; Android and iOS show the row's status from the stream; a `ngterm-mobile` test that a split row
stays active.
**Conformance:** `tree.session.activePanes`, the removed `blocked status owned by pane` refusal, `since("0.43.0")`;
a ratcheted test that holds the old refusal moves in this commit.

- [ ] Each pane's active is kept until that pane ends it; the row falls back to it when the shown pane completes; a
  status from another pane under a block is recorded; `tree` reports `activePanes`.
- [ ] On an attached row this machine's own pane finishing does not replace the origin's active.

### Task 35: The agent-status package to v0.45.0 (#1098, #1117, #1121, #1125, `2b66c171`)

**Depends on:** Task 34. **Size:** M.
**Upstream:** `agterm/Resources/agent-status/` at v0.45.0 (`agent-owner.sh` new; `agterm-claude-status.sh` background shells and `AGTERM_CLAUDE_IGNORE_SHELLS`, jq on Linux; `agterm-codex-status.sh` the owner walk); `AgentHooksInstall.swift` (5 s timeouts). **Swift tests:** `ClaudeStatusHookTests.swift`, `CodexStatusHookTests.swift`, `AgentHooksInstallTests.swift`, `AgentHooksFilesTests.swift`.
**Rust side:** `resources/agent-status/` through `sync-resources.sh` with `build/patches/agent-status/*` refreshed (first `0001-linux-glue.patch`); modify `crates/ngterm-app/src/integrations/{hooks.rs,hooks_config.rs,mod.rs}` (header release, timeouts); tests in `crates/ngterm-app/tests`.
**Apps:** desktop (macOS, Linux, Windows forms of the hooks); Android and iOS see the statuses through the stream.
**ngterm's own:** the Codex worker silence and the Oh My Pi parent rule are ngterm's; `agent-owner.sh` is taken where
it carries both, else ngterm's walk stays. `NGTERM_CLAUDE_IGNORE_SHELLS` for the variable.
**Conformance:** existing hook ids; new `ngterm-app` tests.

- [ ] Refresh the patches against v0.45.0; `sync-resources.sh --check` passes; bump the release named in
  `crates/ngterm-app/src/integrations/mod.rs`.
- [ ] A `run_in_background` shell keeps Claude's row active; `NGTERM_CLAUDE_IGNORE_SHELLS=1` leaves shells out.
- [ ] Payloads read with jq on Linux even when a GNUstep `plutil` exists.
- [ ] Generated Claude entries and the Codex block carry `timeout = 5`; a rerun adds it to entries it generated, byte
  for byte, and leaves user timeouts alone.

### Task 36: Status hooks for the Antigravity CLI (agy) (#1102)

**Depends on:** Task 35. **Size:** M.
**Upstream:** `202639ac`; `agterm-agy-status.sh`, `AgentHooksInstall.swift`, `AgentHooksFiles.swift`. **Swift tests:** `AgyStatusHookTests.swift`, `AgentHooksInstallTests.swift`, `AgentHooksFilesTests.swift`.
**Rust side:** `resources/agent-status/ngterm-agy-status.sh` (through the patches); modify `crates/ngterm-app/src/integrations/{hooks.rs,hooks_config.rs}`, `crates/ngterm-headless` (`--install-agent-hooks`, upstream's `agterm-server install-hooks`), `crates/ngterm-gpui/src/integrations.rs`.
**Platforms:** `~/.gemini/config` on macOS and Linux; on Windows `%USERPROFILE%\.gemini\config` with the PowerShell
wrapper form.
**Apps:** desktop.
**Conformance:** `ngterm-app` tests with the Swift cases.

- [ ] Install Agent Status Hooks merges an `ngterm-status` named hook into `~/.gemini/config/hooks.json` when it
  exists: a model call active, `ask_question`/`ask_permission` blocked, the end of a turn completed; `fullyIdle:
  false` keeps active; `NGTERM_AGY_IGNORE_BACKGROUND=1` completes anyway; a cookbook block is replaced only when every
  command is the adapter plus one action, else kept and reported; a write failure is a warning.
- [ ] agy joins the owner walk: an `agy -p` from a Claude or Codex tool call stays silent, and so does a `claude -p`
  started by agy.

### Task 37: Status hooks for GitHub Copilot CLI (#1120, #1121)

**Depends on:** Task 35. **Size:** M.
**Upstream:** `9f59a1ab`, `018f81db`, `0309241c`, `eb712e83`; `agterm-copilot-status.sh`, `AgentHooksInstall.swift`, `OpenCodeEnvironmentProbe.swift` (`COPILOT_HOME`). **Swift tests:** `CopilotStatusHookTests.swift`, `AgentHooksInstallTests.swift`, `AgentHooksFilesTests.swift`, `OpenCodeEnvironmentProbeTests.swift`.
**Rust side:** as Task 36, plus the login-shell probe's `COPILOT_HOME`.
**Platforms:** `~/.copilot` or `COPILOT_HOME` on each OS.
**Apps:** desktop.
**Conformance:** `ngterm-app` tests with the Swift cases.

- [ ] An ngterm-owned hooks file under `~/.copilot` or `COPILOT_HOME`: prompt or tool call active, permission prompt
  blocked, end of turn completed, `/exit` or `/clear` idle; a subagent's stop does not complete the turn; a `copilot
  -p` started by another agent leaves its spawner alone; an unchanged copy of the recipe's hook file moves to `.bak`.
- [ ] `COPILOT_HOME` from the login-shell probe reaches the hooks file and the install alert, and `ngterm-headless`
  reads it from its environment.

### Task 38: Diff page file jumps (#997)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `c1bd2d57`; `text.js`, `text.css`, `AppStore+HtmlOverlay.swift`, `ControlProjection+Text.swift`, `HtmlBridge.swift`, the diff file index. **Swift tests:** `TextPageTests.swift`, `HtmlOverlayTests.swift`, `HtmlBridgeTests.swift`, `ControlDispatcherOverlayTests.swift`, `OverlayCommandsTests.swift`.
**Rust side:** `resources/markdown/{text.js,text.css}` through `scripts/sync-markdown-resources.py` (the first page task refreshes the resources whole and checks that `resources/html/text-narrow.css` and `text-repaint.js` still apply); modify `crates/ngterm-core/src/{html/text_page.rs,commands/overlay_text.rs,remote/frames.rs,remote/remote_text.rs}`, `crates/ngterm-ctl/src/session_overlay.rs`.
**Apps:** desktop. The phones show no pages.
**Conformance:** `session.overlay.files` cases and `htmlOverlays[].text.files`, `since("0.43.0")`.

- [ ] The bar shows the file in view (`b.go 2/4`); a click or `f` opens a filterable file list (arrows, Ctrl-N/P,
  Enter); a jump puts the header under the bar and makes its first change current.
- [ ] `session overlay files --go N|PATH` answers the file reached; the index covers git and plain unified headers,
  renames, mode-only and binary sections and quoted paths; remote pages through `page.files`.
- [ ] Wrap at the bar's left end; a fixed-width change counter; under 480px the counter hides its text.

### Task 39: JSON Lines pages (#1028)

**Depends on:** Task 38. **Size:** M.
**Upstream:** `cebd3964`; `JSONLines.swift`, `TextPage.swift`, `HtmlOverlay.swift` (`textExpand`), `LogFollower`. **Swift tests:** `JSONLinesTests.swift`, `TextPageTests.swift`, `HtmlOverlayTests.swift`, `ControlDispatcherOverlayTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{html/text_page.rs,link_policy.rs,commands/overlay_text.rs,remote/frames.rs}`, `crates/ngterm-app/src/log_follower/*`, `crates/ngterm-ctl/src/session_overlay.rs`.
**Apps:** desktop.
**Conformance:** `session.overlay.expand` cases, a clicked `.jsonl` opening as a text page, `since("0.43.0")`.

- [ ] `.jsonl` and `.ndjson` open as a text page highlighted as JSON; Expand (`e`) lays records over indented rows
  with the gutter numbered by file line; `session overlay expand on|off|toggle`; `text.expand` read back; refused on
  log pages; remote through `page.expand`.
- [ ] A rebuild keeps the search field's focus and caret on static and log pages.

### Task 40: Text and image page fixes (#1075, #1090, #1074, #1078)

**Depends on:** Task 38. **Size:** M.
**Upstream:** `b7193b10`, `2335830c`, `bab9fa43`, `d526a19c`; `TextPage.swift`, `ImagePage.swift`, `ImagePageSource.swift`. **Swift tests:** `TextPageTests.swift`, `LinkPolicyTests.swift`, `ImagePageTests.swift`, `ImagePageSourceTests.swift`, `HtmlOverlayRegistryTests.swift`, `OverlayCommandsTests.swift`.
**Rust side:** `resources/markdown/text.js` (static ranges); modify `crates/ngterm-core/src/{html/text_page.rs,html/image_page.rs,link_policy.rs}`, `crates/ngterm-gpui/src/html_overlay/*` and the WPE scheme handler, `crates/ngterm-ctl/src/session_overlay.rs`.
**Platforms:** the page scheme on WPE (Linux), WKWebView (macOS) and WebView2 (Windows).
**Apps:** desktop.
**Conformance:** `/dev/fd` refusals, `.tsx`/`.jsx`/`.dart`/`.zig` clicks opening text pages, `since("0.44.0")` and
`since("0.45.0")`.

- [ ] Search highlights use static ranges.
- [ ] Upstream's added source and build extensions open as text pages, highlighted where a grammar fits.
- [ ] An image page's picture is served through the page scheme, once per load; a failed reload stays failed when the
  earlier load reports late.
- [ ] `ngtermctl` refuses a whole `/dev/fd/<n>` argument for `--html`, `--image`, `--markdown` and `--text`, with
  upstream's hint.

### Task 41: Esc closes viewer pages (#1110)

**Depends on:** Task 38. **Size:** S.
**Upstream:** `79102012`; `text.js`, `AppStore.closeViewerOnEscape`, `HtmlOverlayWebView`. **Swift tests:** `HtmlOverlayTests.swift`, hosted page tests.
**Rust side:** `resources/markdown/text.js`; modify `crates/ngterm-gpui/src/html_overlay*`, `crates/ngterm-core/src/model/overlay*.rs`.
**Platforms:** `⌘.` on macOS; Esc on every OS.
**Apps:** desktop.
**Conformance:** ui test: Esc steps back one layer and closes an image, markdown and text page, keeps a web page.

- [ ] On picture, markdown, text, log, diff and JSONL pages each Esc closes an open file list, clears a search or
  leaves the find box, or closes the viewer; web pages keep Esc; page companions stay open; held repeats are
  dropped.

### Task 42: Link routing to local IP ranges; the hovered link's target (`1c7e7f3d`, #1001)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `1c7e7f3d`, the hover part of `f30f8a06`; `LinkPolicy.swift` (`loadsPlainHTTP`), `LinkHover.swift`, `LinkHoverLabel.swift`. **Swift tests:** `LinkPolicyTests.swift`, `LinkHoverTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/link_policy.rs`, create `crates/ngterm-core/src/link_hover.rs`; modify `crates/ngterm-gpui/src/terminal/*` (`link-hover` off `PENDING`), `crates/ngterm-gpui/src/hud.rs`.
**Apps:** desktop.
**Conformance:** routing cases for 100.x, public, private, link-local and IPv6 literals; ui `link-hover`.

- [ ] Plain http goes to the overlay for loopback, private and link-local literals only; any other literal opens in
  the browser.
- [ ] Holding the link modifier over a link shows its target at the pane's bottom-left, a session link by the
  session it selects; `link-previews` in ghostty.conf turns it off; a HUD hands its label to the pane under it;
  leaving the window clears it.

### Task 43: Open rules for clicked files (#1051, local)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `c5ac24a4` (keymap and local parts), `49ed3d70`; `Keymap.swift` (`open`), `FileOpener.swift`, `KeymapFormatter.swift`, `AppStore+Events.swift` (`opener.run`). **Swift tests:** `KeymapTests.swift`, `ControlKeymapTests.swift`, `KeymapFormatterTests.swift`, `EventCommandsTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{keymap/*,link_policy.rs,events.rs,commands/keymap.rs}`, `crates/ngterm-gpui/src/terminal/*`, `crates/ngterm-ctl/src/keymap.rs`.
**Platforms:** the rule's shell is `sh -c` on macOS and Linux and the configured shell on Windows (as custom commands).
**Apps:** desktop.
**Conformance:** `keymap list` openers, a clicked file running a rule and the `opener.run` event,
`since("0.44.0")`.

- [ ] `open <selectors> [failure options] <shell...>` takes files by extension or basename, last line wins per
  selector; `keymap.list` reports `openers`; a plain click on a detected link to a previewable regular file runs the
  rule from HOME with `$AGT_PATH`-style variables (ngterm's names) and the pane's variables, reports failures through
  the custom-command path and emits `opener.run`; an OSC 8 link keeps the built-in page.

### Task 44: Open rules on a file from another host (#1051, remote)

**Depends on:** Tasks 43, 8. **Size:** M.
**Upstream:** `c5ac24a4` (remote parts); `PendingOpenerClicks.swift`, `OpenerStaging.swift`, `RemoteOpeners.swift`, `link.snapshot`. **Swift tests:** `PendingOpenerClicksTests.swift`, `OpenerStagingTests.swift`, `PresentationLinkTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/remote/{link_click.rs,page_serve.rs,hub.rs,frames.rs}`, create `crates/ngterm-core/src/remote/opener_staging.rs`.
**Apps:** desktop.
**Conformance:** unit tests (ssh); the snapshot handshake on `ngterm-headless` where the suite reaches it.

- [ ] A forwarded click carries an id and the viewer's selectors; the origin answers a fitting file with a one-time
  `link.snapshot` claim served through `session.overlay.page.serve` (exactly the offered size); the viewer stages a
  private copy and runs the rule with the host on `opener.run`; every refusal names its click; offers expire on the
  server's clock.

### Task 45: `update check` and the title-bar element (#1029)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `728a0938`; `UpdateFlow.swift`, `ControlDispatcher+Update`, `AppSettings.swift` (interface element), `WindowContentView+Titlebar.swift` (`update-available`). **Swift tests:** `UpdateFlowTests.swift`, `ControlDispatcherUpdateTests.swift`, `MiscCommandsTests.swift`, `AppSettingsTests.swift`.
**Rust side:** create the `update` command group in `crates/ngterm-core/src/commands/`; modify `crates/ngterm-core/src/{settings_model.rs,titlebar/*}`, `crates/ngterm-gpui/src/{updater.rs,titlebar/*}` (`update-available` off `PENDING`), `crates/ngterm-ctl/src/{update.rs,version.rs}`, `crates/ngterm-update`.
**Apps:** desktop. Android has its own self-update; iOS updates through the App Store: not reached.
**ngterm's own:** ngterm's updater (Context). Taken: `update.check` (asks the app to check now, or to bring up an
update a background check found; refused by a build without updates, a check already running and `ngterm-headless`),
`version`'s `updates` (automatic or not, the last check), the title-bar element's id and a Settings > Interface toggle
that hides it. Left: Sparkle, the appcast, "Restart to update?".
**Conformance:** `update.check` refusals on a source build, `version` `updates`, `since("0.43.0")`.

- [ ] The command, the read-back, the id and the toggle, onto `ngterm-update`'s existing check.

### Task 46: The quit confirmation can be turned off (#1112, #1115)

**Depends on:** Task 1. **Size:** S.
**Upstream:** `b4460858`, `3dc9f06a`; `AppSettings.swift` (`confirmQuit`), `QuitPrompt.swift`, `SettingsView.swift`. **Swift tests:** `AppSettingsTests.swift`, `QuitPromptTests.swift`, `SettingsModelTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{settings_model.rs,first_run.rs or the quit prompt model}`, `crates/ngterm-gpui/src/{app.rs,window.rs,settings/*}` (`settings-confirm-quit` off `PENDING`).
**Apps:** desktop.
**Conformance:** settings read-back of `confirmQuit`; ui test of the toggle, `since("0.45.0")`.

- [ ] A default-on `confirmQuit`; the quit prompt's "Don't ask again" takes effect only when Quit is chosen and the
  prompt names Settings > General; Settings > General > Confirm before quitting turns it back on.

### Task 47: A theme preview stays out of unrelated saves (#1113)

**Depends on:** none. **Size:** S.
**Upstream:** `5e2b9b14`; `SettingsModel.swift`. **Swift tests:** `SettingsModelTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/{settings_model.rs,palette/run.rs,commands/theme.rs}`.
**Apps:** desktop.
**Conformance:** a behavior case: preview a theme, change another setting, cancel; `settings.json` keeps the old
theme, `since("0.45.0")`.

- [ ] Unrelated settings changes save the last committed theme values; no setter records a preview as committed.

### Task 48: Show the hidden overlay that blocks a config editor (`142bb118`)

**Depends on:** none. **Size:** S.
**Upstream:** `142bb118`; `AppStore+OverlayVisibility.swift`, `AppActions+Overlay.swift`. **Swift tests:** `AppStoreOverlayVisibilityTests.swift`, `AppActionsOverlayTests.swift`, `AppStoreReplicaPageTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/model/overlay_visibility.rs`, `crates/ngterm-gpui/src/app_menu*`.
**Apps:** desktop.
**Conformance:** unit tests.

- [ ] Edit Keymap, Edit Hooks and Edit ghostty.conf refused by a hidden session overlay also show it; a pane overlay
  keeps its visibility; control opens still refuse a hidden slot.

### Task 49: Desktop UI-only and platform fixes

**Depends on:** none (the marker item: Task 34). **Size:** M.
**Upstream:** `d79b72a0`, `9ba9239a`, `6b4aaa6e`, `7f3b76c4`, `3452138d`, `6361b1b1`, `22da20ca`, `a160e735`, `b294b74d`, `84f01cc9`, `f091d745`. **Swift tests:** `AppStoreCompanionsTests.swift`, `WorkspaceSidebarCompanionsTests.swift`, `SidebarRowViewsTests.swift`, `SidebarInfoRowTests.swift`, `LaunchTraceTests.swift`.
**Rust side:** `crates/ngterm-core/src/model/companions.rs`, `crates/ngterm-gpui/src/{sidebar/*,macos.rs,macos.m,app.rs,pane.rs}`, `crates/ngterm-server`.
**Apps:** desktop.

- [ ] The stack marker on a folded parent takes the most urgent hidden companion's status color (blocked, active,
  completed), shows for a working companion, lists each companion's status in its tooltip; unread-only companions do
  not light it (core rule with unit tests; GPUI drawing).
- [ ] A selected row's fold triangle uses the selected text color on every theme (Catppuccin Mocha check); the
  session info line is not clipped at sidebar font sizes 11 to 20 (GPUI checks).
- [ ] Launch milestones logged once per process under a `launch` tracing target on every OS.
- [ ] macOS: hold an activity that keeps App Nap off while the control socket is bound, idle system sleep allowed.
  Linux and Windows: no counterpart (no app napping that slows a bound socket); recorded.
- [ ] Pane close never waits on the main thread for a child that ignores its hangup: a test closes a session whose
  program ignores SIGHUP and checks the control socket answers meanwhile; quit hangs up pending children within 1 s.
- [ ] A control request answers while another client's remote request runs (upstream #1109's hosted test, on
  `ngterm-server`).
- [ ] macOS: a launch with stale AppKit saved state opens its window (check on the Mac; the `f091d745` cause, if
  present, gets ngterm's fix).

### Task 50: The agterm peer at v0.45.0

**Depends on:** Tasks 9 to 12, 20, 24, 27. **Size:** M.
**Upstream:** the presentation and CLI contract at v0.45.0 as tasks above ported it.
**Rust side:** modify `crates/ngterm-core/src/remote/peer.rs`, `conformance/agterm_conformance/fake_agterm.py` (answers as v0.45.0), `crates/ngterm-mobile/tests/support/agterm.rs`, `conformance/tests/protocol/test_agterm_peer*.py`, `mobile/android/.../e2e/AgtermPeerE2eTest.kt`.
**Apps:** desktop, Android, iOS (each reaches an agterm origin).
**ngterm's own:** the peer is AGENTS.md's one exception for agterm names.
**Conformance:** the agterm peer ids stay green against the v0.45.0 fake.

- [ ] Toward an agterm v0.45.0 origin: `--attach-pending`, `ZMX_MANAGED_RECLAIM`, the kinds this plan added where both
  ends speak them, `agterm://` links; an unpinned listing falls back as before; the fake answers as v0.45.0.

### Task 51: The bundled skill to v0.45.0

**Depends on:** every feature task whose command the skill names (run it last among the feature tasks). **Size:** M.
**Upstream:** `plugins/agterm/skills/agterm/` at v0.45.0.
**Rust side:** `resources/skills/ngterm/` through `sync-resources.sh` with `build/patches/skill-ngterm/*` refreshed (first `0001-live-group.patch` at `SKILL.md:163`); a new patch adapts this sync's text (renamed commands, ngterm-only forms, what ngterm left out).
**Apps:** desktop.
**Conformance:** `sync-resources.sh --check v0.45.0 v0.45.0` passes.

- [ ] Regenerate the skill whole; every command it names is `ngtermctl`'s and exists; the description stays within
  1024 characters.

### Task 52: The mobile core: new presentation kinds and leads

**Depends on:** Tasks 9 to 12, 24, 27, 34. **Size:** L.
**Mobile core:** modify `crates/ngterm-mobile/src/{presentation*,pane*,reconnect.rs,sessions*,api.rs}`; `MobileEvent`
gains the ended notice and the reconnect reason.
**Android:** none in this task; **iOS:** none in this task.
**Apps:** Android, iOS.

- [ ] List and handle `presenter.vacant` (ask again), `lead.report` (send the panes a phone leads), `offer.id` (echo
  `offer`, hold a pick or ask it cannot show yet), `ended` (stop for good, close the session silently); pass the
  reclaim token on a reconnect; hold-until-attach is released by the phone's leading attach.
- [ ] Tests on the fakes for each; the both-apps e2e stays green.

### Task 53: The mobile apps: ended and reconnect notices, the cover, top-level sessions, active panes

**Depends on:** Tasks 17, 26, 52. **Size:** M.
**Mobile core:** modify `crates/ngterm-mobile/src/{sessions*,api.rs}` (`root` in the session list, `activePanes`).
**Android:** `mobile/android/app/src/main/kotlin/...` the sessions list and session screen, inside
`mobile/android/DESIGN.md`; **iOS:** `mobile/ios/...` the same, inside `mobile/ios/DESIGN.md`. UI through the
`frontend-design` skill.
**Apps:** Android, iOS.

- [ ] A session's pane shows "SESSION on HOST ended" and the reconnecting state with its reason as a bottom panel; a
  tap on a covered pane takes the lead, a tap on a waiting pane retries.
- [ ] Root sessions group under "Top-Level Sessions" first; a split session stays active while either pane works.
- [ ] JVM tests (Android) and unit tests (iOS); instrumented checks on the emulator; the iOS build and tests on the
  Mac (mail question to the lead first).

### Task 54: Claim v0.45.0 parity and update the docs

**Depends on:** every task above. **Size:** M.

- [ ] Raise `PARITY_LEVEL` and its mirrors (`tag-mentions.sh v0.42.3`, class `claim`): `ngterm-proto/src/version.rs`,
  `dispatch.rs`, `ngterm-server/tests/server.rs`, `conformance/agterm_conformance/impls/rust.py`, rust-build.md's
  level and its "Release behavior at v0.45.0" section; the `review`-class test fixtures that name v0.42.3 as the
  current release move where they mean the current release.
- [ ] Remove `conformance/tests/cli/test_registered_ahead_cli.py` and its remaining ids; add every newly green id to
  the ratchet (and `rust-passing-windows.txt` where CI shows it).
- [ ] README.md, docs/development.md (the parity notes, its Android and iOS sections), conformance/README.md and
  conformance/docs/rust-build.md describe what changed, with the renamed strings and the deviations above.
