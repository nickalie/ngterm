# Upstream sync v0.45.0 -> v0.47.2

## Overview

- This plan brings ngterm from upstream `umputun/agterm` v0.45.0 to v0.47.2: 162 commits in 5 releases (v0.46.0 of
  2026-12-07, v0.46.1 of 2026-12-09, v0.47.0 of 2026-12-15, v0.47.1 and v0.47.2 of 2026-12-16).
- The mechanical part is the commit before this plan (`chore(upstream): parity target to agterm v0.47.2`). It changes
  only Markdown and it lands alone. These parts are not in it, because they cannot land without code: the catalog and
  the ui ids (Task 1), the agent-status package (Task 24), the bundled skill (Task 42), the parity claim (Task 43).
- Each task lands alone with main working. A part that a user cannot use yet stays behind an inactive path: a command
  that gives the not-supported refusal, a presentation kind that no hello lists, a screen behind a hidden flag.
- Order: Task 1 names and CLI shapes. Tasks 2 to 8 corrections, close and companions. Tasks 9 to 13 navigation,
  progress, restore and dashboard. Tasks 14 to 18 remote sessions. Tasks 19 to 23 pages and links. Tasks 24 to 27
  hooks, settings and UI. Tasks 28 to 34 the host side of the phones. Tasks 35 to 40 the mobile apps. Tasks 41 to 43
  the peer, the skill and the claim.
- **Task 2 goes first.** It corrects a data loss that ngterm has now. Tasks 3 and 7 also correct bugs of today.
- Each task reaches the desktop on macOS, Linux and Windows unless it says otherwise. Android and iOS are named in
  each task.

## Context

- Upstream: `.upstream/agterm` in the primary checkout, at v0.47.2 (`5ae6af0e`; v0.45.0 is `da326f5a`). Read a commit
  with `git -C .upstream/agterm show <sha>`.
- **Deleted Swift tests.** Commit `894f3464` (#1208) removed most Swift tests. Read the tests of a feature at its own
  commit, or at `894f3464^`. A removed test is not a removed behavior.
- The contract is in `.claude/rules/control-api.md`, `keymap.md`, `menu-actions.md`, `settings.md`, `sidebar.md`,
  `windows.md`, and in `site/commands.html` and `site/docs.html`. Design notes are in `docs/plans/completed/` (page
  accept files, ios app, pdf link viewer, osc progress, phone push, session progress, session back forward, attached
  session rename, phone pages, iphone testflight feedback).
- Changes by release (task in brackets):
  - v0.46.0: accepting pages (#1144) [20]; PDF pages (#1155) [21]; progress bars (#1164, #1166, #1167) [10, 11]; Attach
    Remote Attention (#1143) and Edit Remotes (#1169) [14]; switch on focus (#1161) [25]; `keymap check` (#1163) [4];
    stopped jobs (#1160) [3]; agy and Claude hooks (#1142, #1162) [24]; small text (`679d5ca4`, #1132) [5]; sidebar
    rows (#1178) and renderer blur (`b3cd8c06`) [27]; the iPhone app, pairing, held questions and alerts (#1179) [28
    to 33, 35 to 37, 40].
  - v0.46.1: back and forward (#1182) [9]; restarted remote panes (#1191) [18]; failed pages (#1176, #1188) [19]; phone
    corrections (#1186, #1190, #1192, #1193, #1197) [28, 30 to 33, 36, 37].
  - v0.47.0: checked close (#1119, #1213) [6]; rename on the origin (#1196) [16]; `*.localhost` (#1207) [19]; unreadable
    shell files (#1209) [done]; the clicked line (#1210) [23]; broken settings (#1211) [2]; reopened companions
    (#1214) [7]; running commands (#1223) [12]; drag of more sessions (#1227) [8]; `remote list` (#1231) [15];
    dashboard (#1237, #1238, #1240) [13]; menu chords (#1199, #1202) and the footer menu (#1217) [27]; phone pages
    (#1215, #1233) [34, 38, 39]; compose, pairing and status looks (#1201, #1204, #1224, #1226, #1228, #1242) [28, 29,
    30, 35 to 37].
  - v0.47.1: origin folder names (#1243) [17]; markdown page rows (#1244) [22]; name weight (#1249) [26]; phone
    feedback, alerts and looks (#1246, #1247, #1250) [29, 31, 33, 36, 37].
  - v0.47.2: the phone follows its own light and dark colors (#1251) [30, 31].
- Catalog: 7 new commands, 6 new fields, 1 new event, 10 new CLI entries, 24 new ui ids. `gen_catalog.py` stops on
  v0.47.2 until Task 1 corrects it.
- Already in ngterm, found in the code:
  - #1209: the hooks installer leaves a file that is not UTF-8 alone (`integrations/files.rs`), with a test.
  - The disabled menu chord (#1199): the first press is consumed (`keymap_dispatch.rs`). Task 27 adds the repeat tests.
  - Phones: sticky keys, cursor shapes, fling, the HUD banner, question cards, the lead card, rename, the color scheme.
- Baseline: the bump commit changes only Markdown, so no crate, ratchet id or resource can move.
  `conformance/selftests` on it: 2106 passed, 107 skipped, 1 failed. The failed test (`test_agterm_peer_harness.py`,
  the forced command's `PATH`) also fails on the base commit: the login shell of that host adds `/opt/rocm/bin`.
  Expected reds when Task 1 makes the catalog again, all corrected in Task 1: the catalog tests of `ngterm-proto`, the
  command-tree test of `ngterm-ctl`, the ui-id test of `ngterm-gpui`, and the coverage gate.
- Upstream's pins did not move: zmx v1.0.1 (`a35f00a2`) and Ghostty v1.4.0 (`83fb9562`, the same commit as
  `LIBGHOSTTY_VT_REV`).
- `sync-resources.sh --check`: `resources/agent-status` conflicts at `0002-ngterm-identity.patch` (Task 24), and
  `resources/skills/ngterm` at `0001-live-group.patch` (Task 42). The ghostty defaults, the license and the Markdown renderer did not change.
- New presentation kinds: `progress`, `job.progress`, `rename`, `rename.result`, `snapshot.name`, `page.accept`,
  `page.pdf`, `lead.device`, `asks.only`, `appearance`, `question.held`, `question.handback`. New catalog kinds:
  `windows`, `catalog.windows`, `catalog.window`. A hello lists a kind only when both ends are built.
- ngterm's own features (ngterm's form wins):
  - **Names.** `live` for `zmx`, `ngterm-headless` for agterm-server, `ngterm://`, `NGTERM_*`. "Mac" in upstream's phone
    texts means each desktop and each headless machine.
  - **Phones.** ngterm has its own Android and iOS apps over `ngterm-mobile`, with a chat view that answers Claude
    through the terminal. Upstream's app is a reference for behavior, not a source of code.
  - **Updates.** ngterm has its own updater, so `780b2cb4` (Sparkle) has no effect.
  - **Lazy restore**, **pages survive** (`page_snapshot` is the one saved form), the **Settings popup** and the order of
    the Attach Remote picker stay.
- Two board tasks stay separate. "Pages follow the pane lead": this range changes it (Task 34). "Server windows send
  restart, kill, Duplicate and Convert to their server with headless `--wait`": Task 18 touches the same restart path.
- Not ported:
  - cookbook recipes and their corrections (annotate-document, mailbox chat, teleport-session, Copilot and Codex
    recipes); ngterm has its own small cookbook;
  - site redesigns, backlog, CLAUDE.md and rules notes, release metadata, CI, signing and TestFlight scripts, test
    deletions (#1208) and test corrections (#1194, #1239);
  - `131b693f` (Swift 6.2 closures), #1130 (a KVO leak), #1158 (a SwiftUI dashboard host): causes that only AppKit or
    Swift has;
  - #1118: Linux build scripts of upstream;
  - #1171: ngterm does not draw `minimum-contrast` yet. Task 43 records the rule in the backlog item.

## Approach

- Follow AGENTS.md > Porting a command group. Before a task starts, search `crates/` and `mobile/` again for the names
  that the task calls absent.
- New conformance cases carry `since("<release>")` with the release that brought the behavior. They stay skipped until
  Task 43 raises the claim. Run them one time on a local build with a raised `PARITY_LEVEL`, which you do not commit,
  and put the result in the commit message.
- A ratcheted test gets no `since` and no assertion about a later task. Change a ratcheted string in the same commit
  as the Rust string.
- When upstream adds a rule to a shared protocol list, find each user of the list (desktop, headless, mobile, peer).
- A change to the session server protocol raises its `PROTOCOL_VERSION` (7 now).
- Feature tasks do not edit the bundled skill. Task 42 does.
- Mobile UI work goes through the `frontend-design` skill and stays in the `DESIGN.md` of each app.

## Validation Commands

- `cargo fmt --all --check` and strict clippy for the changed crates.
- `cargo test -p <changed crate>`; the coverage script for a crate with new code.
- `.venv/bin/python -m pytest conformance/selftests` when the catalog, the harness or a resource changes.
- The conformance files that the task names, on a private state dir. HTML page cases need WPE WebKit: where a host
  does not have it, CI is the judge.
- Android and iOS: the commands in docs/development.md. The iOS apps and the macOS and Windows GUI go on CI runners.

## Implementation Steps

### Task 1: Wire names, catalog and CLI skeletons

**Depends on:** none. **Size:** M.
**Upstream:** `ControlProtocol.swift`, `ControlPayloads.swift`, `ControlEvents.swift`, `ControlModes.swift`,
`ControlActions.swift`, `ControlActionsDefaults.swift`, `ControlDispatcherOptions.swift`; agtermctlKit
`QuestionCommands.swift`, `RemoteCommands.swift`, `PhoneCommands.swift`, `Session+Close.swift`,
`SessionMetadataCommands.swift`, `MiscCommands.swift`. **Swift tests:** `ControlDispatcherTests.swift`
(`everyCommandIsAnsweredWhateverItsArguments`), `ControlEventProtocolTests.swift`.
**Rust side:** modify `crates/ngterm-proto/src/`, `crates/ngterm-core/src/{dispatch.rs,events.rs,commands/mod.rs}`,
`crates/ngterm-ctl/src/main.rs` and its group modules, `crates/ngterm-gpui/src/ui_ids.rs`,
`conformance/tools/gen_catalog.py` and its selftests, `conformance/catalog.yaml`, `conformance/ui-ids.yaml`, the
reference level in `conformance/agterm_conformance/impls/swift_macos.py`, `conformance/selftests/test_impls.py`;
create `crates/ngterm-ctl/src/{question.rs,remote.rs,phone.rs}`.
**Platforms:** all three desktops; `ngterm-headless`.
**Apps:** desktop.
**ngterm's own:** the CLI keeps ngterm's names (`NGTERM_*`, `live`).
**Conformance:** the regenerated catalog (163 commands, 180 fields, 15 events, 162 CLI entries, 144 ui ids);
registered-ahead cases in `test_registered_ahead_cli.py`; new ids `PENDING`.

- [x] Correct `gen_catalog.py` for v0.47.2: the synopsis and wire lines are `class="sig"` and `class="wire"`; an
  interpolation can hold a method call (`phone.id.uuidString.lowercased()`); a comma can divide wire names (`ask.open,
  ask.agent`); `ask.agent` is a variant of `ask open` under `--agent-question`; the id helper of
  `PhonesSettingsView.swift` gets manual entries. Each rule gets a selftest.
- [x] Register the 7 new commands (`session.close.checked`, `session.progress`, `sidebar.workspace-weight`,
  `ask.agent`, `remote.list`, `question.answer`, `question.presence`) with the not-supported refusal, the 6 new
  fields, the `progress` event and the 10 new CLI entries. A CLI entry whose command is not built yet says so and
  exits 1.
- [x] Put the 24 new ui ids in `PENDING`. Keep `PARITY_LEVEL` of the Rust build at 0.45.0.
- [x] Checks: `cargo test` and clippy for `ngterm-proto`, `ngterm-core`, `ngterm-ctl`, `ngterm-gpui`; new tests for
  the new code, with the Swift cases named above; `conformance/selftests`; the conformance cases of the Conformance
  line; the Windows and macOS jobs of CI for the code that is different on these OSes.

### Task 2: A broken settings.json does not end Live shells (#1211)

**Depends on:** none. **Size:** S.
**Upstream:** `ba69349f`; `SettingsStore.swift`, `RestoreMode.swift`, `ControlServer+RestoreMode.swift`. **Swift
tests:** `SettingsStoreTests.swift`, `RestoreModeTests.swift` at `ba69349f`.
**Rust side:** modify
`crates/ngterm-core/src/{persist/settings.rs,restore/mode.rs,live/lifecycle.rs,commands/live/launch.rs}`,
`crates/ngterm-app/src/restore_launch.rs`.
**Platforms:** all three desktops; `ngterm-headless`.
**Apps:** desktop; a phone keeps the sessions it views.
**ngterm's own:** the `live` names.
**Conformance:** a behavior case: a Live shell stays after a launch on a broken `settings.json`, `since("0.47.0")`.
The fix does not wait for the claim: unit tests show it at once.

- [x] This is a data-loss bug that ngterm has now. `SettingsStore::load` gives the defaults for a file that it cannot
  read or decode, and an unknown mode decodes as none. `names_to_kill` then gets a request that is not Live and ends
  each daemon with no client.
- [x] The load tells if the restore mode is known. When it is not known, the launch does not kill a daemon, it
  keeps the saved daemon of a scratch, and it logs the reason.
- [x] Tests: an unreadable file, invalid JSON, an unknown mode, an absent file (the usual behavior stays).
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-app`; new tests for the new code, with the Swift
  cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the code that
  is different on these OSes.

### Task 3: Stopped foreground jobs continue after a pane close (#1160)

**Depends on:** none. **Size:** S.
**Upstream:** `041deb29`; `ProcessSweep.swift`, `ProcessTable`, `ZmxClient.swift`, `AgtermServerKit/ProcTable.swift`.
**Swift tests:** `ProcessSweepTests.swift` (`onceTheShellIsGoneOnlyStoppedSurvivorsAreResumable`).
**Rust side:** modify `crates/ngterm-session/src/{server/,process_table/,procfs.rs}`,
`crates/ngterm-term/src/pane.rs`, `crates/ngterm-core/src/commands/restart_live.rs`.
**Platforms:** macOS and Linux; Windows has no job-control stop (record it).
**Apps:** desktop; sessions that a phone ends.
**ngterm's own:** `ngterm-session` owns the child, so the rule lives there and not in a client.
**Conformance:** unit tests on real PTYs; no wire change.

- [x] After a confirmed kill, wait a maximum of 3 s for the shell to end (pid and start time). Then send SIGCONT to
  each stopped member of its foreground job.
- [x] Do not touch a job whose shell still runs or a pid that another process uses now.
- [x] Checks: `cargo test` and clippy for `ngterm-session`, `ngterm-term`, `ngterm-core`; new tests for the new code,
  with the Swift cases named above; the Windows and macOS jobs of CI for the code that is different on these OSes
  (these jobs run at the landing).

### Task 4: `keymap check` and escapes in inline comments (#1163)

**Depends on:** Task 1. **Size:** S.
**Upstream:** `03affdeb`; `Keymap.swift`, `MiscCommands.swift`, `KeymapFormatter.swift`. **Swift tests:**
`KeymapTests.swift`, agtermctlKit tests at `03affdeb`.
**Rust side:** modify `crates/ngterm-core/src/keymap/parse/lines.rs` (`strip_comment`),
`crates/ngterm-ctl/src/keymap.rs`.
**Platforms:** all three desktops.
**Apps:** desktop.
**ngterm's own:** on Windows a backslash is a path separator: `C:\dir\ # x` must keep a documented result. Choose it
in this task and record it in rust-build.md.
**Conformance:** CLI cases for `keymap check FILE`: `ok`, diagnostics with exit 1, a missing file, a file that is not
UTF-8; `since("0.46.0")`.

- [x] Outside single quotes a backslash escapes the next character. The quoted name of a `command` line stays literal.
- [x] `keymap check FILE` reads the file with the same parser, needs no socket, and exits 1 on any diagnostic.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-ctl`; new tests for the new code, with the Swift
  cases named above; the conformance cases of the Conformance line.

### Task 5: Small command text and limit changes

**Depends on:** none. **Size:** S.
**Upstream:** `679d5ca4`, `52691f24` (#1132), the `PendingAsk.maxMessageLines` part of `d62a7746`;
`ControlDispatcher+Ask.swift`, `Ask.swift`, `ControlServer+PaneLead.swift`. **Swift tests:** `AskTests.swift` at
`d62a7746`.
**Rust side:** modify `crates/ngterm-core/src/commands/{typing.rs,ask.rs}`, `crates/ngterm-core/src/modal.rs`,
`crates/ngterm-gpui/src/ask_dialog.rs`, `crates/ngterm-ctl/src/{session_overlay.rs,ask.rs}`.
**Platforms:** all three desktops; `ngterm-headless`.
**Apps:** desktop; a phone shows the ask message (a `ngterm-mobile` test with 8 lines).
**ngterm's own:** the string says "live session", not "zmx daemon" (renamed strings of rust-build.md).
**Conformance:** ask message of 8 and 9 lines, `since("0.46.0")`; the typing string in the failure case.

- [x] `session type` says that it could not confirm that the live session queued the input and that the caller must
  not retry automatically.
- [x] An ask message can have a maximum of 8 lines. Other control characters stay refused. The dialog draws each line.
- [x] The help of `session overlay submit --block` says that it prints the outcome JSON.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`, `ngterm-ctl`; new tests for the new code, with
  the Swift cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the
  code that is different on these OSes.

### Task 6: `session close --expect-companions` (#1119, #1213)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `1ac04762`, `b8ab1f44`; `ControlDispatcher.swift`, `AppStore.swift` (`closeSessionChecked`),
`ControlServer+SessionClose.swift`, `Session+Close.swift`. **Swift tests:**
`ControlDispatcherSessionCloseTests.swift`, `AppStoreCompanionsTests.swift` (`checkedClose…`),
`HtmlBridgeTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/commands/session.rs`,
`crates/ngterm-core/src/model/{store.rs,companions.rs,pending_close.rs}`, `crates/ngterm-core/src/html/bridge.rs`,
`crates/ngterm-ctl/src/session.rs`.
**Platforms:** all three desktops; `ngterm-headless`.
**Apps:** desktop.
**ngterm's own:** none.
**Conformance:** full UUID checks, a different companion set, a remote session, a page that must name its session;
`since("0.47.0")`.

- [x] The close occurs only when the live companions are exactly the given set. The list order has no effect. A
  refusal changes nothing.
- [x] The refusals use upstream's strings. The flag does not combine with `--undoable`, `--terminate` or the catalog
  options.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-ctl`; new tests for the new code, with the Swift
  cases named above; the conformance cases of the Conformance line.

### Task 7: Reopened companions go under their live parent (#1214)

**Depends on:** none. **Size:** S.
**Upstream:** `a432a7d7`; `AppStore+RecentClosed.swift`, `AppStore+Snapshot.swift`. **Swift tests:**
`AppStoreCompanionsTests.swift` (`closingARowOfAReopenedWorkspace…`, `reopeningASessionEntry…`,
`anUndoneCompanionClose…`), `AppStoreTests.swift` (`reopeningRecentWorkspace…`).
**Rust side:** modify `crates/ngterm-core/src/model/{recent_closed.rs,restore.rs,companions.rs}`.
**Platforms:** all three desktops; `ngterm-headless`.
**Apps:** desktop.
**ngterm's own:** saved remote rows (`saved_remote_rows.rs`) keep their order.
**Conformance:** unit tests; a behavior case with `recent.reopen`, `since("0.47.0")`.

- [x] ngterm has this bug now: `merge_recent_workspace` appends the missing sessions at the end, so a companion can
  come after a session that is not its parent. A close of that session then ends the companion.
- [x] Both reopen paths and the lone-session path put each companion in the group of its live parent. A companion with
  no parent in the window becomes top-level.
- [x] With no saved selection, select the first session of the reopened workspace after the placement.
- [x] Checks: `cargo test` and clippy for `ngterm-core`; new tests for the new code, with the Swift cases named above;
  the conformance cases of the Conformance line.

### Task 8: Drag more than one session to nest and unnest (#1227)

**Depends on:** none. **Size:** M.
**Upstream:** `b1f2e0f3`; `AppActions+Companions.swift`, `WorkspaceSidebar+DragDrop.swift`,
`AppStore+CompanionPromotion.swift`, `AppStore+SessionMoves.swift`. **Swift tests:** `AppStoreCompanionsTests.swift`
(`movingSeveralSessions…`, `promotingSeveralCompanions…`), `WorkspaceSidebarCompanionsTests.swift`.
**Rust side:** modify
`crates/ngterm-core/src/{sidebar_drop.rs,model/companions.rs,model/companion_promotion.rs,model/session_moves.rs}`,
`crates/ngterm-gpui/src/sidebar/{drag.rs,menu.rs}`.
**Platforms:** all three desktops.
**Apps:** desktop.
**ngterm's own:** backlog item `a-companion-drop-below-a-parents-last-companion-ignores-the-pointers-indent.md` is in
the same code: close it here if the change covers it.
**Conformance:** ui test for a drag of two rows under a parent and back, `since("0.47.0")`.

- [x] A drag of two or more selected rows onto a session makes them its companions, in their order, before its own
  companions.
- [x] A drag of two or more companions to a top-level slot promotes them in their order. Remote rows send one request
  for each row to their origin.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`; new tests for the new code, with the Swift
  cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the code that
  is different on these OSes.

### Task 9: Back and forward navigation (#1182)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `24c96ae4`, `035494d4`; `NavigationHistory.swift`, `AppStore+NavigationHistory.swift`,
`BuiltinAction.swift`, `ControlProjection.swift`, `SettingsView.swift`. **Swift tests:**
`AppStoreNavigationHistoryTests.swift`, `KeymapTests.swift` (`existingCmdBracketCustomCommands…`).
**Rust side:** create `crates/ngterm-core/src/model/navigation_history.rs`; modify
`crates/ngterm-core/src/{app_actions.rs,keymap/,palette_catalog.rs,titlebar/mod.rs,projection.rs,commands/session.rs,settings_model.rs}`,
`crates/ngterm-gpui/src/{titlebar.rs,app_menu.rs,settings/interface.rs,settings/general.rs}`,
`crates/ngterm-ctl/src/session.rs`.
**Platforms:** all three desktops. The default chord on Linux and Windows is not Ctrl+[ (it is Escape in a terminal):
choose one as `keymap` does for its other ⌘ chords and record it.
**Apps:** desktop.
**ngterm's own:** the Settings popup layout of ngterm stays; Quick terminal size moves to General as upstream does.
**Conformance:** `session go --to back|forward`, `tree.canGoBack` and `tree.canGoForward` (absent on
`ngterm-headless`), ids `back-button` and `forward-button`; `since("0.46.1")`.

- [x] Each window keeps a history of the sessions that the user selects. A select from the control socket, a reopen
  and a restore do not record.
- [x] Back skips hidden and closed sessions. Forward stays after the sidebar filter becomes narrower.
- [x] The title-bar buttons are hidden by default. A custom command that already uses the chord keeps it.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`, `ngterm-ctl`; new tests for the new code, with
  the Swift cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the
  code that is different on these OSes.

### Task 10: Progress bars under the session names (#1164, #1166)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `d4f0af62`, `3fe350db`, `3cc29fb4`; `PaneProgress.swift`, `AppStore+Progress.swift`,
`agtermApp+Progress.swift`, `AppSettings.swift`. **Swift tests:** `AppStoreProgressTests.swift`; deleted cases at
`d4f0af62` and `3fe350db`.
**Rust side:** create `crates/ngterm-core/src/model/progress.rs`; modify
`crates/ngterm-core/src/{projection.rs,settings_model.rs,ghostty_config/}`,
`crates/ngterm-gpui/src/{pane.rs,overlay.rs,sidebar/view.rs,settings/interface.rs}`,
`crates/ngterm-headless/src/panes.rs`.
**Platforms:** all three desktops; `ngterm-headless` keeps the state.
**Apps:** desktop.
**ngterm's own:** `ngterm-term` already sends `PaneEvent::Progress` (`effects.rs`), and nothing reads it. Lazy
restore: a pane with no terminal has no progress.
**Conformance:** `tree.session.progress`, id `session-progress`; `since("0.46.0")`. Sequences go through a real pane.

- [x] Read OSC 9;4 from each pane, the scratch and program overlays. Keep one state for each pane.
- [x] A state ends 15 s after its last report. Percent changes go out a maximum of once each 100 ms, and the last one
  is never lost.
- [x] A clear occurs for the reasons that upstream lists (end of the program, restart, close). `progress-style =
  false` in the ghostty config stops the bars.
- [x] Settings > Interface can hide the bar. Reduced motion stops the animation.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`, `ngterm-headless`; new tests for the new code,
  with the Swift cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI
  for the code that is different on these OSes.

### Task 11: `session progress`, the event and the remote frames (#1167)

**Depends on:** Task 10. **Size:** M.
**Upstream:** `b1972ccb`; `ControlDispatcher+SessionProgress.swift`, `AppStore+ProgressMirror.swift`,
`PresentationFrames.swift`, `ServerActions+Progress.swift`. **Swift tests:** `AppStoreProgressTests.swift`,
`RemotePresentationClientTests.swift` at `b1972ccb`.
**Rust side:** create `crates/ngterm-core/src/commands/progress.rs`; modify
`crates/ngterm-core/src/{events.rs,remote/frames.rs,remote/hub.rs,remote/client.rs,remote/viewer.rs}`,
`crates/ngterm-ctl/src/session_meta.rs`, `crates/ngterm-headless/src/main_loop.rs`.
**Platforms:** all three desktops; `ngterm-headless`.
**Apps:** desktop; Android and iOS get the state through `ngterm-mobile` in Task 35.
**ngterm's own:** session context, name and info mirroring stay as they are.
**Conformance:** modes `set|pause|error|indeterminate|clear`, the percent rules, pane names, the `progress` event,
kinds `progress` and `job.progress`; `since("0.46.0")`.

- [x] The command sets and clears the state of a pane. It has the same lifetime as a program report.
- [x] Add the two kinds to the hello only with both ends built. A mirrored state clears while the stream is down.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-ctl`, `ngterm-headless`; new tests for the new code,
  with the Swift cases named above; the conformance cases of the Conformance line.

### Task 12: Running commands are saved each 5 minutes (#1223)

**Depends on:** none. **Size:** M.
**Upstream:** `90066c14`; `ForegroundAutosave.swift`, `Session+ForegroundSample.swift`, `CommandRestore.swift`.
**Swift tests:** `SnapshotRoundTripTests.swift`, `SessionRestartTests.swift`, `AppDelegateCaptureTests.swift`,
`LaunchSeedTests.swift` at `90066c14`.
**Rust side:** modify `crates/ngterm-core/src/restore/{capture.rs,spawn_plan.rs}`,
`crates/ngterm-core/src/model/{snapshot.rs,session.rs}`, `crates/ngterm-gpui/src/app.rs`,
`crates/ngterm-app/src/process_table.rs`.
**Platforms:** all three desktops. Windows reads the foreground from the console process list (known limit: backlog
`windows-console-foreground-can-name-a-background-child.md`).
**Apps:** desktop.
**ngterm's own:** lazy restore: a pane that was not realized keeps its saved command; `restore.capture` stays.
**Conformance:** a behavior case: kill the app with no quit, launch, the command is there; `since("0.47.0")`.

- [x] In the mode that captures commands at exit, sample the foreground command of each pane each 5 minutes, off the
  main thread. Write only when it changed. A failed lookup changes nothing.
- [x] Save the command only with the directory in which it ran. Drop it at launch when that directory does not exist.
- [x] Do no work in the other restore modes.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`, `ngterm-app`; new tests for the new code, with
  the Swift cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the
  code that is different on these OSes.

### Task 13: Dashboard MRU rules (#1237, #1238, #1240)

**Depends on:** none. **Size:** S.
**Upstream:** `c026f50f`, `486d5290`, `c6810fae`; `AppStore+Dashboard.swift`, `AppStore+Recency.swift`,
`PaletteCatalog.swift`, `ControlServer+Dashboard.swift`. **Swift tests:** `AppStoreRecencyTests.swift`,
`PaletteCatalogTests.swift` (`dashboardNeedsContent…`).
**Rust side:** modify
`crates/ngterm-core/src/{dashboard.rs,model/recency.rs,commands/dashboard.rs,palette_catalog.rs}`,
`crates/ngterm-gpui/src/{app_menu.rs,dashboard.rs}`.
**Platforms:** all three desktops.
**Apps:** desktop.
**ngterm's own:** none.
**Conformance:** the MRU grid with page sessions, the flagged view and the workspace filter; `since("0.47.0")`.

- [x] `recent_sessions` takes 9 sessions before the page sessions drop out, so the grid loses cells. Filter first.
- [x] The MRU grid follows the flagged view and the workspace filter. The menu item and the palette row are off when
  the grid has nothing to show, but they always close an open grid.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`; new tests for the new code, with the Swift
  cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the code that
  is different on these OSes.

### Task 14: Attach Remote Attention and Edit Remotes (#1143, #1169)

**Depends on:** none. **Size:** M.
**Upstream:** `20ae3258`, `a73f34b0`, the order part of `835a601d` (#1228); `AppActions+RemoteAttach.swift`,
`ConfigPaths.swift`, `PaletteCatalog.swift`, `BuiltinAction.swift`, `RemoteAttachScope.swift`. **Swift tests:**
`ConfigPathsTests.swift`, `PaletteCatalogTests.swift`, `RemoteAttachTests.swift`.
**Rust side:** modify
`crates/ngterm-core/src/{app_actions.rs,keymap/,palette_catalog.rs,paths.rs,remote/remotes.rs,remote/agents.rs}`,
`crates/ngterm-app/src/remotes_watcher.rs`, `crates/ngterm-gpui/src/{remote.rs,app_menu.rs,picker.rs}`.
**Platforms:** all three desktops.
**Apps:** desktop.
**ngterm's own:** ngterm's own order of the Attach Remote picker stays; the new picker uses the same order.
**Conformance:** ui tests: the attention picker and the starter file; `since("0.46.0")`.

- [x] `attach_remote_attention` lists only the remote sessions whose agent waits. Its ⌥⇧⌘R chord gets the usual Linux
  and Windows form.
- [x] File > Edit Remotes… opens the remotes file in the editor overlay and writes a starter with comments when the
  file does not exist.
- [x] The items are off while the remotes file lists no host.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-app`, `ngterm-gpui`; new tests for the new code, with
  the Swift cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the
  code that is different on these OSes.

### Task 15: `remote list` and `session new --remote` options (#1231)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `3f8ef1c8`; `Remotes.swift`, `RemoteCommands.swift`, `RemoteSessionCreate.swift`,
`RemotesWatcher.swift`, `ControlServer+AppCommands.swift`. **Swift tests:** `RemotesTests.swift`,
`RemoteSessionCreateTests.swift`, `ServerCommandPolicyTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/remote/{remotes.rs,session_new.rs,session_new_run.rs}`,
`crates/ngterm-core/src/html/bridge.rs`, `crates/ngterm-app/src/remotes_watcher.rs`,
`crates/ngterm-gpui/src/remote.rs`, `crates/ngterm-ctl/src/{remote.rs,session.rs}`.
**Platforms:** all three desktops: each OS reads its own host names and addresses for the "this machine" check.
**Apps:** desktop.
**ngterm's own:** the recipe `teleport-session` is not ported.
**Conformance:** `result.remotes`, `--workspace` id or `root`, `--no-select`; `since("0.47.0")`.

- [x] `remote list` gives each host of the remotes file and marks the one that is this machine.
- [x] The pickers leave out this machine.
- [x] `session new --remote` accepts `--workspace` and `--no-select`. Find every user of the shared options list, as
  memory of the last sync requires.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-app`, `ngterm-gpui`, `ngterm-ctl`; new tests for the
  new code, with the Swift cases named above; the conformance cases of the Conformance line; the Windows and macOS
  jobs of CI for the code that is different on these OSes.

### Task 16: Rename an attached session on its origin (#1196)

**Depends on:** none. **Size:** M.
**Upstream:** `9aadf159`; `AppStore+Naming.swift`, `PresentationFrames.swift`, `RemotePresentationClient.swift`,
`PresentationHub.swift`, `AppStore+AttachedRestore.swift`. **Swift tests:** `AppStoreNameSanitizeTests.swift`
(`aNameTooLargeForAFrameStillTravels`); deleted cases at `9aadf159`.
**Rust side:** modify
`crates/ngterm-core/src/{model/naming.rs,commands/metadata.rs,remote/frames.rs,remote/hub.rs,remote/client.rs,remote/viewer.rs,model/snapshot.rs}`,
`crates/ngterm-gpui/src/sidebar/menu.rs`, `crates/ngterm-mobile/src/sessions.rs`.
**Platforms:** all three desktops; `ngterm-headless` as origin.
**Apps:** desktop; the phones already rename on the origin: keep their path and test it.
**ngterm's own:** ngterm already mirrors the origin name (`ClientEffect::Name`, kind `name`) and lets a local rename
win. Upstream's rule replaces the second part. Keep one kind `name` that both products read, and keep a row that an
older build renamed locally.
**Conformance:** kinds `rename`, `rename.result`, `snapshot.name`; the refusals for not connected, not the presenter
and not confirmed; `since("0.47.0")`.

- [x] A rename of an attached row goes to the origin. The row shows the new name after the origin confirms it.
- [x] An origin without the kind keeps the local rename of today.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`, `ngterm-mobile`; new tests for the new code,
  with the Swift cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI
  for the code that is different on these OSes.

### Task 17: Attached sessions get the origin folder as their name (#1243)

**Depends on:** none. **Size:** S.
**Upstream:** `96d58ce9`; `ControlServer+Zmx.swift`, `ControlServer+RemoteGroup.swift`,
`AppStore+AttachedRestore.swift`. **Swift tests:** `AppStoreAttachedRestoreTests.swift`
(`anOriginCheckRepairsARowSavedWithThisMacsHome`).
**Rust side:** modify `crates/ngterm-core/src/remote/{attach.rs,group_attach.rs,relaunch.rs}`,
`crates/ngterm-core/src/model/saved_remote_rows.rs` (line 303 uses the local home).
**Platforms:** all three desktops.
**Apps:** desktop.
**ngterm's own:** the saved remote rows are ngterm's form.
**Conformance:** attach of a session with no manual name; the hint text of a group attach; `since("0.47.1")`.

- [x] Take the origin directory as the initial directory of the row. Start the local ssh in a directory that exists
  here.
- [x] The check after a relaunch repairs a row that an older build saved with the local home.
- [x] A companion that the origin does not list as attachable adds one hint about a hidden split at the end of the
  error.
- [x] Checks: `cargo test` and clippy for `ngterm-core`; new tests for the new code, with the Swift cases named above.

### Task 18: A restarted remote pane leads again, and `originPaneID` (#1191)

**Depends on:** none. **Size:** S.
**Upstream:** `7a21d93a`; `ZmxLead.swift`, `ControlServer+PaneLead.swift`, `AppStore+ControlTree.swift`,
`Session+Lead.swift`. **Swift tests:** `RemotePresentationStateTests.swift` and `ControlProtocolTests.swift` at
`7a21d93a`.
**Rust side:** modify
`crates/ngterm-core/src/{remote/attached.rs,remote/relaunch.rs,projection.rs,commands/restart_follow.rs,commands/live/}`,
`crates/ngterm-ctl/src/session.rs`.
**Platforms:** all three desktops.
**Apps:** desktop; a phone that restarts a pane (a `ngterm-mobile` test).
**ngterm's own:** `AttachedOrigin::origin_pane_id` exists: this task puts it in the tree. The open board task "server
windows send restart, kill, Duplicate and Convert to their server" touches the same restart path: tell its worker.
**Conformance:** `originPaneID` in `tree`, `session lead --pane-id` and its refusals; `since("0.46.1")`.

- [x] The viewer that restarts a remote pane asks for the lead of the new one.
- [x] `session lead` accepts `--pane-id`. It does not combine with `--pane`.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-ctl`; new tests for the new code, with the Swift
  cases named above; the conformance cases of the Conformance line.

### Task 19: Pages at `*.localhost` names, and keys over a failed page (#1207, #1176, #1188)

**Depends on:** none. **Size:** S.
**Upstream:** `d79ac01c`, `29920c50`, `8f1db9dc`; `HtmlOverlay.swift`, `HtmlNavigationPolicy`. **Swift tests:**
`HtmlOverlayTests.swift` (`isLocalhostNameMatchesOnlyNamesUnderLocalhost`).
**Rust side:** modify `crates/ngterm-core/src/html/{mod.rs,navigation.rs}`,
`crates/ngterm-gpui/src/html_overlay/{policy.rs,input.rs,panel.rs}`.
**Platforms:** all three desktops: WKWebView, WebView2 and WPE each get the rule and the key test.
**Apps:** desktop; phones in Task 38 and Task 39.
**ngterm's own:** backlog `a-dotless-numeric-or-full-width-host-loads-public-plain-http-in-the-overlay.md` is near
this rule: do not make it wider.
**Conformance:** `http://app.localhost/` loads, `http://localhost.example/` does not; `since("0.47.0")`. One test now
asserts the old rule (`html/mod.rs`, near line 1284): change it here.

- [x] Plain http loads at `localhost` and at names that end in `.localhost`, with or without a last dot.
- [x] Menu chords, the keymap and Ctrl/Cmd+. operate while the failure panel shows. If ngterm does this already, add
  only the tests.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`; new tests for the new code, with the Swift
  cases named above; the Windows and macOS jobs of CI for the code that is different on these OSes.

### Task 20: Pages that accept files (`--accept-files`, #1144)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `f2b81326`; `HtmlOverlayFileDrop.swift`, `HtmlBridge.swift`, `ControlServer+PasteTransfer.swift`,
`AppStore+PageMove.swift`, `PresentationPageFrames.swift`. **Swift tests:** `AppStorePageMoveTests.swift`
(`anAcceptingPage…`), `PasteBundleTests.swift`, `HtmlBridgeTests.swift`.
**Rust side:** modify
`crates/ngterm-core/src/{html/bridge.rs,commands/overlay_page.rs,paste_transfer.rs,remote/page.rs,remote/page_serve.rs,remote/frames.rs}`,
`crates/ngterm-gpui/src/html_overlay/{page.rs,view.rs,webview2/,wkwebview/}`, `crates/ngterm-ctl/src/overlay_page.rs`.
**Platforms:** all three desktops: the drop and the paste of each engine.
**Apps:** desktop; a phone shows the page and has no way to add files (upstream's rule, Tasks 38 and 39).
**ngterm's own:** the DOM event is `ngterm:files`; the upload rules are those of `paste receive`.
**Conformance:** the option refusals, the `page.accept` kind, a drop in a ui test; `since("0.46.0")`.

- [x] A page opened with `--html --js --accept-files` gets the paths of files that the user drops or pastes on it. No
  other page gets a path.
- [x] On a remote page the files go to the origin first. The page gets the origin paths.
- [x] A page moves only to a viewer that lists `page.accept`.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`, `ngterm-ctl`; new tests for the new code, with
  the Swift cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the
  code that is different on these OSes.

### Task 21: PDF pages (#1155)

**Depends on:** Task 1. **Size:** L.
**Upstream:** `fa66d85d`; `PdfPage.swift`, `ControlServer+PdfPage.swift`, `LinkPolicy.swift`, `ImagePage.swift`,
`PageServeStream.swift`. **Swift tests:** `HtmlOverlayTests.swift` (`pdfPagePolicy…`), `LinkPolicyTests.swift`,
`RemotePageResourcesTests.swift`.
**Rust side:** create `crates/ngterm-core/src/html/pdf_page.rs`; modify
`crates/ngterm-core/src/{html/document_page.rs,link_policy.rs,remote/page_serve.rs,remote/frames.rs,commands/overlay_page.rs,persist/snapshot.rs}`,
`crates/ngterm-gpui/src/html_overlay/{documents.rs,policy.rs,webview2/,wkwebview/}`, `crates/ngterm-wpe/`,
`crates/ngterm-ctl/src/overlay_page.rs`.
**Platforms:** macOS: WKWebView shows a PDF. Windows: WebView2 shows a PDF; its print and save buttons go off. Linux:
first find if the pinned WPE WebKit build has PDF.js in it. If not, vendor PDF.js (Apache-2.0, `NOTICE` row, a vendor
script) as a page of ngterm.
**Apps:** desktop; phones in Task 38 and Task 39.
**ngterm's own:** `persist/snapshot.rs` already accepts an unknown `pdf` kind from a newer file.
**Conformance:** `--pdf` refusals, `open *.pdf` rules, the `page.pdf` kind, a file over 64 MB, a file without `%PDF-`;
`since("0.46.0")`.

- [x] `session overlay open --pdf` and a click on a .pdf file open a PDF page. The page loads only its own address and
  gives web links to the system.
- [x] A viewer gets the bytes from the origin through the page channel, with the 64 MB limit.
- [x] Commit 1: core and wire with the kind not listed. Commit 2: each engine. The kind goes in the hello only when
  all three engines show the page.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`, `ngterm-wpe`, `ngterm-ctl`; new tests for the
  new code, with the Swift cases named above; the conformance cases of the Conformance line; the Windows and macOS
  jobs of CI for the code that is different on these OSes.

### Task 22: Markdown files as page sessions and companions (#1244)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `8c40d67e`; `SessionCommands.swift`, `ControlServer+MarkdownPage.swift`,
`ControlServer+CompanionPage.swift`, `RemoteCatalogActions.swift`. **Swift tests:** `RemoteCatalogActionsTests.swift`
(`aServerCliThatRefusesAMarkdownPageRow…`), `HtmlOverlayTests.swift` at `8c40d67e`.
**Rust side:** modify
`crates/ngterm-core/src/{commands/companion_page.rs,commands/overlay_page.rs,html/markdown_page.rs,model/catalog_page.rs,remote/companion_page.rs}`,
`crates/ngterm-ctl/src/overlay_page.rs`.
**Platforms:** all three desktops; `ngterm-headless` as origin.
**Apps:** desktop; phones in Task 38 and Task 39.
**ngterm's own:** "Pages survive": `page_snapshot` is the one saved form, so a markdown row must come back after a
relaunch through it.
**Conformance:** `--markdown` with `--page`, `--companion` and `--navigation`; the refusal strings; a relaunch;
`since("0.47.1")`.

- [x] `--markdown` makes a page row as `--html` does. The row reloads when the file changes.
  As upstream and as an `--html` row, it reads the file again on `session overlay reload`. It does not watch the file.
- [x] An origin whose CLI refuses the option gives one final answer, with no second try.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-ctl`; new tests for the new code, with the Swift
  cases named above.

### Task 23: Open rules get the clicked line (#1210)

**Depends on:** none. **Size:** S.
**Upstream:** `d60e5872`; `LinkPolicy.swift`, `HtmlOverlay+Text.swift`, `ControlServer+LinkOverlay.swift`. **Swift
tests:** `LinkPolicyTests.swift` (`aClickNamesItsLineUnlessAFileIsSpelledThatWay`).
**Rust side:** modify
`crates/ngterm-core/src/{commands/keymap.rs,link_policy.rs,keymap/starter.rs,html/text_page.rs,remote/link_click.rs}`.
**Platforms:** all three desktops; `%AGT_LINE%` in the Windows starter.
**Apps:** desktop.
**ngterm's own:** the variable keeps the name `AGT_LINE`, as `AGT_PATH` does.
**Conformance:** `file:12`, `file:12:3`, a file whose name ends in `:12`, a remote click; `.tex` opens as a text page;
`since("0.47.0")`.

- [x] Set `AGT_LINE` for an open rule when the click names a line. Without a line the variable is empty.
- [x] Add `tex` to the text file extensions.
- [x] Checks: `cargo test` and clippy for `ngterm-core`; new tests for the new code, with the Swift cases named above.

### Task 24: The agent-status package and its installer (#1142, #1162)

**Depends on:** none. **Size:** M.
**Upstream:** `6e7c53d7`, `fc633911`, `c9bfaf5e` (#1209), `d62a7746` (the question hook); `AgentHooksInstall.swift`,
`AgentHooksFiles.swift`, `ClaudeVersionProbe.swift`, `LoginShellProbe.swift`, `agterm/Resources/agent-status/`.
**Swift tests:** `AgyStatusHookTests.swift`, `ClaudeStatusHookTests.swift`, `AgentHooksFilesTests.swift`.
**Rust side:** modify `resources/agent-status/` through `sync-resources.sh` and its patches (conflict now:
`0002-ngterm-identity.patch`, `agterm-agy-status.sh:34`),
`crates/ngterm-app/src/integrations/{hooks.rs,hooks_config.rs}`, `crates/ngterm-gpui/src/integrations.rs`.
**Platforms:** all three desktops: the Windows runner starts the scripts through its interpreter; the version probe
finds `claude.cmd`.
**Apps:** desktop; the status is what a phone shows.
**ngterm's own:** #1209 is in ngterm already: `files::read_existing` refuses a file that is not UTF-8, and
`integrations/tests.rs` (near line 746) tests it.
**Conformance:** hook script cases in the Rust tests; `since("0.46.0")` for the CLI part.

- [x] An agy subagent sends `active --if-idle` when `lastUserInput` is empty.
- [x] Add Claude's interrupt hook only when `claude --version` is 2.1.101 or newer. The report says when it was not
  added.
- [x] Bring `ngterm-claude-question.sh` into the package, but do not register it: Task 32 does.
- [x] Checks: `cargo test` and clippy for `ngterm-app`, `ngterm-gpui`; new tests for the new code, with the Swift
  cases named above; `conformance/selftests`; the conformance cases of the Conformance line; the Windows and macOS
  jobs of CI for the code that is different on these OSes.

### Task 25: Keyboard layout: switch on focus (#1161)

**Depends on:** Task 1. **Size:** M.
**Upstream:** `21a42558`; `InputSourceLock.swift`, `SettingsView.swift`. **Swift tests:** `InputSourceLockTests.swift`
(`switchOnFocusLeavesAManualSwitchAlone…`).
**Rust side:** modify `crates/ngterm-core/src/{input_source_lock.rs,settings_model.rs}`,
`crates/ngterm-gpui/src/{input_source.rs,settings/key_mapping.rs}`.
**Platforms:** the platforms on which the layout lock operates now; say in the task which Linux desktops have no
interface for it.
**Apps:** desktop.
**ngterm's own:** none.
**Conformance:** id `settings-input-source-mode`; `since("0.46.0")`.

- [x] The setting has three modes: off, lock, switch on focus. Switch on focus sets the layout one time when ngterm
  gets the focus, permits a manual change, and puts the earlier layout back when ngterm loses the focus.
- [x] An old settings file with the lock on reads as lock.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`; new tests for the new code, with the Swift
  cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the code that
  is different on these OSes.

### Task 26: Workspace name weight (#1249)

**Depends on:** Task 1. **Size:** S.
**Upstream:** `f34a5dad`; `AppSettings.swift`, `ControlDispatcher.swift`, `MiscCommands.swift`. **Swift tests:**
`ControlDispatcherTests.swift` and `AppSettingsTests.swift` at `f34a5dad`.
**Rust side:** modify `crates/ngterm-core/src/{settings_model.rs,commands/sidebar.rs,projection.rs}`,
`crates/ngterm-gpui/src/{sidebar/look.rs,settings/interface.rs}`, `crates/ngterm-ctl/src/sidebar.rs`.
**Platforms:** all three desktops.
**Apps:** desktop.
**ngterm's own:** copy the form of `sidebar_density`.
**Conformance:** the 5 weights, the refusal string, `tree.sidebarWorkspaceWeight`, id
`settings-sidebar-workspace-weight`; `since("0.47.1")`.

- [x] `sidebar workspace-weight light|regular|medium|semibold|bold` and the setting change the workspace names at
  once.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-gpui`, `ngterm-ctl`; new tests for the new code, with
  the Swift cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the
  code that is different on these OSes.

### Task 27: Desktop UI-only and settings corrections

**Depends on:** none (the menu-chord item: Task 9). **Size:** M.
**Upstream:** `0b0bdebe` (#1178), `668990f8` (#1217), `d4f0af62` (hover help), `b3cd8c06`, `3125d778`, `1909fc20`
(#1199, #1202), `ed010e0f` (#1158), `a2217aa4` (#1135). **Swift tests:** `SidebarRowIndentTests.swift`,
`DisabledMenuChordTests.swift`, `AppSettingsTests.swift` at their commits.
**Rust side:** modify
`crates/ngterm-gpui/src/{sidebar/view.rs,sidebar/look.rs,popovers.rs,settings/*,keymap_dispatch.rs}`,
`crates/ngterm-core/src/theme.rs` (near line 272).
**Platforms:** all three desktops.
**Apps:** desktop.
**ngterm's own:** GPUI draws its own sidebar and menus, so the AppKit causes do not exist; the result for the user is
what counts.
**Conformance:** ui tests for the row position and the hover help; `since("0.46.0")` and `since("0.47.0")`.

- [x] Align a top-level session with the first visible glyph of a workspace row when icons or chevrons are hidden.
  Keep its selection pill complete.
- [x] The footer add-session menu stays on its own display.
- [x] Each Settings label has hover help.
- [x] Push `background-blur = 0` at each opacity. Now ngterm pushes it only below 1.0.
- [x] Test that the repeats of a chord whose menu item went off do not go to the pane. `keymap_dispatch.rs` already
  consumes the first press.
- [x] Test that an in-place name edit operates in the flat and flagged views, and that a dashboard cell gets no
  accessibility change from the deck.
- [x] Checks: `cargo test` and clippy for `ngterm-gpui`, `ngterm-core`; new tests for the new code, with the Swift
  cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the code that
  is different on these OSes.

### Task 28: Catalog stream: all windows, times and the session look

**Depends on:** none. **Size:** M.
**Upstream:** `d62a7746`, `28174498` (#1193), `3f21514e` (#1226); `CatalogFrames.swift`, `CatalogStream.swift`,
`CatalogProjection.swift`, `CatalogPublisher.swift`, `ServerCatalog.swift`. **Swift tests:**
`CatalogStreamTests.swift`, `CatalogFramesTests.swift`, `CatalogProjectionTests.swift`, `CatalogPublisherTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/catalog/`, `crates/ngterm-core/src/model/catalog_rows.rs`,
`crates/ngterm-core/src/commands/catalog.rs`, `crates/ngterm-headless/src/main_loop.rs`,
`crates/ngterm-ctl/src/catalog.rs`.
**Platforms:** all three desktops; `ngterm-headless`.
**Apps:** desktop as origin; the readers are in Task 35.
**ngterm's own:** `ngterm-mobile` has its own catalog reader: keep old phones and old hosts in operation (an absent
field is normal). Backlog `the-catalog-stream-is-written-twice-for-desktop-and-mobile.md`: do not add a third copy.
**Conformance:** protocol cases for a hello with `windows`, `catalog.windows` and `catalog.window`; `since("0.46.0")`.

- [x] One stream gives the window list and the rows of each window. It sends the list again when a window opens,
  closes or gets a new name.
- [x] A row can carry `activity`, `statusSince`, and the status shape, color and blink that the host shows.
- [x] A row that is too large for one frame loses the context of its question first, then the question.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-headless`, `ngterm-ctl`; new tests for the new code,
  with the Swift cases named above; the conformance cases of the Conformance line.

### Task 29: Phone keys and pairing: `ngtermctl phone` (#1179, #1204, #1224)

**Depends on:** Task 1. **Size:** L.
**Upstream:** `d62a7746`, `380cb334`, `59db98c4`, `43997e3e`; `AuthorizedPhones.swift`, `PairingInvite.swift`,
`PairingCode.swift`, `PairingSshd.swift`, `HostIdentity.swift`, `PhoneCommands.swift`. **Swift tests:**
`AuthorizedPhonesTests.swift`, `HostIdentityTests.swift`, `PairingCodeTests.swift`, `PairingInviteTests.swift`,
`PairingSshdTests.swift`, `PhoneCommandsTests.swift`.
**Rust side:** create
`crates/ngterm-core/src/phones/{mod.rs,authorized.rs,invite.rs,code.rs,sshd.rs,host_identity.rs}`; modify
`crates/ngterm-ctl/src/phone.rs`; reuse `owner_only.rs` and `state_lock.rs`.
**Platforms:** macOS and Linux: `~/.ssh/authorized_keys`. Windows OpenSSH: an administrator uses
`%ProgramData%\ssh\administrators_authorized_keys` with a strict ACL. The key line runs `ngtermctl`, and the default
shell is cmd or PowerShell: quote for both.
**Apps:** the host side of Android and iOS.
**ngterm's own:** the marker is `ngterm-phone:`. The pairing code is ngterm's own URL form with the `ngterm` scheme.
Today a user adds the public key of a phone by hand: that stays possible.
**Conformance:** CLI cases on a private HOME: `phone pair`, `list`, `remove`, hidden `redeem` and `upgrade`;
`since("0.46.0")`.

- [x] Security task: upstream's tests are the minimum. Keep each byte of the lines of other programs. Refuse a key
  that is also on such a line. Write private modes and replace the file by a rename.
- [x] `phone pair` shows a QR code and its text, waits for the phone, shows the digits and adds the key only after the
  user agrees. An invite works one time and ends.
- [x] The key line has `restrict,pty` and a localhost-only forward. `phone upgrade --key` gives an older managed line
  the same options.
- [x] The code names only the host keys that the listening sshd showed. A custom sshd port, program and config are
  options.
- [x] No app can use the code before Task 35. The command says which app version it needs.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-ctl`; new tests for the new code, with the Swift
  cases named above; the conformance cases of the Conformance line.

### Task 30: Settings > Phones (#1179, #1190, #1204)

**Depends on:** Task 29. **Size:** M.
**Upstream:** `d62a7746`, `2a68d584`, `380cb334`, `2d459ef3`; `PhonesSettingsView.swift`. **Swift tests:**
`SettingsModelTests.swift` at those commits.
**Rust side:** create `crates/ngterm-gpui/src/settings/phones.rs`; modify
`crates/ngterm-gpui/src/{settings.rs,ui_ids.rs}`, `crates/ngterm-core/src/settings_model.rs`.
**Platforms:** all three desktops. The "Remote Login is off" note becomes the sshd check of each OS.
**Apps:** the host side of Android and iOS.
**ngterm's own:** the popup form of the ngterm Settings.
**Conformance:** the `settings-phones-*` ids go off `PENDING`; a ui test with a private HOME; `since("0.46.0")` to
`since("0.47.2")`.

- [x] The page lists the phones, adds one with a QR code and removes one. It copies the code and renews it.
- [x] The sshd port, program and config can be set; each has a reset button. A problem shows the reason that sshd
  gave.
- [x] The inactivity timer (2, 5, 10, 30 minutes) is off by default. The switch "use this theme on phones" is off by
  default.
- [x] The page stays behind a hidden flag until Task 36 or Task 37 lands, because no app can read the code before
  that.
- [x] Checks: `cargo test` and clippy for `ngterm-gpui`, `ngterm-core`; new tests for the new code, with the Swift
  cases named above; the conformance cases of the Conformance line; the Windows and macOS jobs of CI for the code that
  is different on these OSes.

### Task 31: Presentation kinds for phones (#1179, #1186, #1250, #1251)

**Depends on:** none. **Size:** M.
**Upstream:** `d62a7746`, `7d2fc062`, `7b387047`, `2d459ef3`; `PresentationDevice.swift`, `MacActivity.swift`,
`PresentationHub.swift`, `PresentationFrames.swift`, `ZmxLead.swift` (`RemoteWork`). **Swift tests:**
`PresentationHubTests.swift` (`onlyAPhoneGetsTheOriginsLook…`), `AppStoreOpenWorkTests.swift`.
**Rust side:** create `crates/ngterm-core/src/{host_activity.rs,remote/device.rs}`; modify
`crates/ngterm-core/src/remote/{frames.rs,hub.rs,client.rs,open_work.rs}`, `crates/ngterm-host/src/`,
`crates/ngterm-gpui/src/{remote.rs,pane_lead.rs}`, `crates/ngterm-app/src/`.
**Platforms:** `HostActivity` needs a source on each OS. macOS: display sleep, lock, idle time. Windows: session lock
and last input. Linux: logind `LockedHint` and `IdleHint`, with a fallback of "in use" when no source answers.
**Apps:** both ends on desktop; the phone end is in Task 35.
**ngterm's own:** the name in user text is "this machine", not "Mac". ngterm phones already take the lead back and
show pages as refused.
**Conformance:** protocol cases for `lead.device`, `asks.only`, `appearance`, and `view.report` with `inUse`;
`since("0.46.0")` and `since("0.47.2")`.

- [x] The cover over a pane that a phone leads says "In use from" and the device name. ngterm adds `android` to
  upstream's `iphone`; an unknown device shows the general text.
- [x] A viewer that lists `asks.only` gets asks, but no overlay or pick.
- [x] The host sends its terminal look only to a phone, only while the switch is on, and only when it changed.
- [x] A desktop viewer reports `inUse` to the origin. An origin ignores it from a phone.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-host`, `ngterm-gpui`, `ngterm-app`; new tests for the
  new code, with the Swift cases named above; the conformance cases of the Conformance line; the Windows and macOS
  jobs of CI for the code that is different on these OSes.

### Task 32: Held questions: Claude's question goes to the phone (#1179, #1197)

**Depends on:** Task 1, Task 24, Task 28, Task 29, Task 31. **Size:** L.
**Upstream:** `d62a7746`, `8ca52181`; `HeldQuestions.swift`, `AppStore+AgentAsk.swift`,
`ControlDispatcher+Question.swift`, `ControlServer+HeldQuestions.swift`, `HeldQuestionKey.swift`,
`AgentQuestion.swift`, `ServerActions+HeldQuestions.swift`. **Swift tests:** `HeldQuestionsTests.swift`,
`AppStoreAgentAskTests.swift`, `ControlDispatcherQuestionTests.swift`, `ServerActionsHeldQuestionsTests.swift`,
`ClaudeStatusHookTests.swift`.
**Rust side:** create `crates/ngterm-core/src/{held_questions.rs,commands/question.rs}`,
`crates/ngterm-ctl/src/agent/question.rs`; modify
`crates/ngterm-core/src/{commands/ask.rs,model/ask.rs,catalog/,remote/hub.rs}`, `crates/ngterm-gpui/src/pane.rs`,
`crates/ngterm-headless/src/`, `crates/ngterm-app/src/integrations/hooks_config.rs`.
**Platforms:** all three desktops; `ngterm-headless`.
**Apps:** the host side of Android and iOS.
**ngterm's own:** the chat view of the ngterm phones answers a question through the picker of Claude in the terminal.
A phone that has the pane or its chat open counts as a viewer (`question.presence`), so the question stays in the
terminal and the chat view operates as before.
**Conformance:** `ask.agent`, `question.answer`, `question.presence`, `result.token`, kinds `question.held` and
`question.handback`; `since("0.46.0")`.

- [x] Nothing is held with no paired phone, while a machine is in use, while the pane is in view, or while a phone has
  it open. The answer is then `not presented` and Claude asks in its own terminal.
- [x] A question goes back to Claude when the user comes to a machine, presses the first key in the pane (this key
  does not reach the agent), opens the pane on a phone, closes the session or removes the last phone, at the deadline,
  and when the hook stops its polls.
- [x] The checks run again every 2 s. The token of an answer holds the next question of the same call.
- [x] Register the hook with a time limit of 3600 s. Without a `ngterm-phone:` line it exits before it does other
  work.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-ctl`, `ngterm-gpui`, `ngterm-headless`, `ngterm-app`;
  new tests for the new code, with the Swift cases named above; the conformance cases of the Conformance line; the
  Windows and macOS jobs of CI for the code that is different on these OSes.

### Task 33: Phone alerts: the host rules (#1179, #1186, #1190, #1247)

**Depends on:** Task 29, Task 31, Task 32. **Size:** M.
**Upstream:** `d62a7746`, `7d2fc062`, `2a68d584`, `506d40fe`; `PhonePush.swift`, `PhonePushRelay.swift`,
`push-relay/`. **Swift tests:** `PhonePushTests.swift`, `PhonePushRelayTests.swift`, `push-relay/test/`.
**Rust side:** create `crates/ngterm-core/src/phones/{push.rs,push_book.rs}`, `crates/ngterm-app/src/push_relay.rs`,
`push-relay/`; modify `crates/ngterm-ctl/src/phone.rs`, `crates/ngterm-headless/src/`.
**Platforms:** all three desktops; `ngterm-headless`.
**Apps:** the host side of Android and iOS.
**ngterm's own:** upstream's relay accepts only upstream's app, so ngterm needs its own relay address and Apple key.
The address is a build value. With no address the host sends nothing and `phone push` says that alerts are not
available (the inactive path). Question 1 of the report asks the user for the decision.
**Conformance:** `phone push` on a private state dir; the episode rules as unit tests with a fake clock;
`since("0.46.0")`.

- [x] One episode of a session gives one alert. A new alert needs a new question or 10 quiet minutes. No alert goes
  out while a machine is in use.
- [x] The registration book is private, uses a lock, and loses the entry of a removed phone.
- [x] Port the relay worker and its tests with its license. Do not deploy it. No key goes into the repository.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-app`, `ngterm-ctl`, `ngterm-headless`; new tests for
  the new code, with the Swift cases named above; the Windows and macOS jobs of CI for the code that is different on
  these OSes.

### Task 34: The origin gives pages to a phone (#1215)

**Depends on:** Task 31. **Size:** M.
**Upstream:** `b0323743`, `a34a5cd1` (#1233); `AppStore+RemotePage.swift`, `AppStore+PageMove.swift`,
`AppStore+OpenWork.swift`, `AppStore+RemoteOverlay.swift`, `PresentationHub.swift`, `AuthorizedPhones.swift`
(options). **Swift tests:** `AppStoreOpenWorkTests.swift` (the page and phone cases), `PageServeClientTests.swift`.
**Rust side:** modify
`crates/ngterm-core/src/remote/{open_work.rs,page.rs,page_serve.rs,page_channel.rs,hub.rs,held.rs,companion_page.rs}`,
`crates/ngterm-core/src/model/html_overlay.rs`.
**Platforms:** all three desktops; `ngterm-headless`.
**Apps:** the host side of Android and iOS.
**ngterm's own:** a parked page stays parked when no viewer can show it ("Pages survive"). This task changes the area
of the open board task "pages follow the pane lead": that task keeps its scope, but it must start from this result.
**Conformance:** behavior cases with a fake phone viewer: lead taken, lead lost, a blocking page, a phone with no page
kinds; `since("0.47.0")`.

- [x] A phone that lists page kinds gets a page when it leads the pane, also a page that was open before. A phone
  without the kinds never gets one, so old ngterm apps see no change.
- [x] A blocking page stays open when the phone leaves. A page that the phone loses two times before it loads ends.
- [x] `remoteOverlays` names the device.
- [x] Checks: `cargo test` and clippy for `ngterm-core`; new tests for the new code, with the Swift cases named above;
  the conformance cases of the Conformance line.

### Task 35: `ngterm-mobile`: pairing, catalog, questions and looks

**Depends on:** Task 11, Task 28, Task 29, Task 31, Task 32. **Size:** L.
**Upstream:** `ios/App/Hosts/Pairing.swift`, `ios/App/Sessions/{CatalogFeed,MacFeed,SessionList,HostSessions}.swift`,
`ios/App/Asks/`, `ios/App/Terminal/QuestionPresence.swift`, `ios/App/Views/ComposeSheet.swift`. **Swift tests:**
`ios/Tests/{PairingTests,CatalogFeedTests,MacFeedTests,SessionListTests,QuestionPresenceTests}.swift`.
**Rust side:** create `crates/ngterm-mobile/src/{pairing.rs,questions.rs}`; modify
`crates/ngterm-mobile/src/{api.rs,actor.rs,catalog.rs,session_list.rs,presentation.rs,pane.rs}`; the fakes in
`mobile/ios/Packages/NgtermCore` and the Android bindings.
**Platforms:** the crate builds on all three OSes; no platform code.
**Apps:** Android and iOS (no screen yet: inactive).
**ngterm's own:** the app keeps its own host-key confirmation: a pairing code can only make it stronger. An agterm
host with no `windows` kind keeps the list of today.
**Conformance:** crate tests on the fakes and against a real `ngterm-headless`.

- [x] Read a pairing code, redeem it, show the digits, check the host key and save the machine.
- [x] Read the window list, `activity`, `statusSince`, the status look, progress and held questions.
- [x] Answer a question through `question answer`. Send `question presence` while the pane or the chat is open.
- [x] A filter gives sessions that are busy, wait or were recently active. A second list gives the sessions that wait
  for the user on all machines.
- [x] Take the theme and cursor of the host only when the app setting permits it.
- [x] Checks: `cargo test` and clippy for `ngterm-mobile`; new tests for the new code, with the Swift cases named
  above; the iOS tests on a CI runner.

### Task 36: Android: pairing, questions, lists and compose

**Depends on:** Task 35. **Size:** L.
**Upstream:** `ios/App/Views/{AddHostView,SessionsView,QuestionSheet,ComposeSheet,StatusMark}.swift` as the behavior
reference. **Swift tests:** `ios/Tests/{ComposeSheetTests,PaneAskTests}.swift`.
**Rust side:** modify
`mobile/android/app/src/main/kotlin/com/nickalie/ngterm/android/ui/{machines,onboarding,sessions,session,asks,terminal,settings}/`,
`mobile/android/DESIGN.md`.
**Platforms:** Android.
**Apps:** Android.
**ngterm's own:** present now, no port: sticky Ctrl and Alt, cursor shapes, fling, HUD banner, chat composer, question
cards, top-level sessions first, the lead card.
**Conformance:** unit, screenshot and e2e tests of the Android section in docs/development.md.

- [x] Scan a pairing code with the camera or paste it. The manual way stays.
- [x] The session list has the recent filter, "Needs you", progress, and the status shape, color and blink of the
  host.
- [x] A held question opens as a sheet from the list. The pane is not necessary.
- [x] A compose sheet for terminal input: more than one line, the keyboard features of the system, and the text stays
  when the link drops.
- [x] Confirm the small upstream corrections and add what is absent: Ctrl on any key (#1250), a drag that scrolls a
  full-screen program and a keyboard switch (#1192), the phone name in the device list (#1246), a second try for the
  device key when the app comes to the front (#1242).
- [x] The first of Task 36 and Task 37 to land shows Settings > Phones on the desktop (Task 30).
- [x] UI work goes through the `frontend-design` skill and stays in DESIGN.md.
- [x] Checks: new tests for the new code, with the Swift cases named above; the conformance cases of the Conformance
  line; the Android unit tests, and the emulator for the screens.

### Task 37: iOS: pairing, questions, lists and compose

**Depends on:** Task 35. **Size:** L.
**Upstream:** the same files as Task 36. **Swift tests:** the same files as Task 36.
**Rust side:** modify `mobile/ios/Packages/NgtermFeatures/`,
`mobile/ios/Packages/{NgtermCore,NgtermDesign,NgtermTerminal}/`, `mobile/ios/NgTerm/Info.plist`,
`mobile/ios/DESIGN.md`.
**Platforms:** iOS (CI runner, or a Mac that the operator gives).
**Apps:** iOS.
**ngterm's own:** as Task 36. Examples of present parts: `FlingDecay`, the HUD `remaining` time.
**Conformance:** unit, snapshot and UI tests of the iOS section in docs/development.md.

- [x] The same six items as Task 36. Use the system code scanner and say in Info.plist why the camera is necessary.
- [x] Checks: new tests for the new code, with the Swift cases named above; the conformance cases of the Conformance
  line; the iOS tests on a CI runner.

### Task 38: `ngterm-mobile` and iOS: pages on the phone (#1215, #1233)

**Depends on:** Task 35, Task 34, Task 21, Task 22, Task 19. **Size:** L.
**Upstream:** `b0323743`, `a34a5cd1`; `PageServeClient.swift`, `ReplicaPage.swift`, `ios/App/Pages/`,
`ios/App/Views/PageView.swift`. **Swift tests:** `PageServeClientTests.swift`, `ios/Tests/PageSessionTests.swift`.
**Rust side:** create `crates/ngterm-mobile/src/{pages.rs,page_forward.rs}`, the pages feature in
`mobile/ios/Packages/NgtermFeatures/`; modify `crates/ngterm-mobile/src/{presentation.rs,transport/}`.
**Platforms:** the crate on all three OSes; iOS.
**Apps:** iOS; the API serves Android too.
**ngterm's own:** now the core refuses each page with `PAGES_UNSUPPORTED`. It keeps that answer for an app that does
not declare that it shows pages.
**Conformance:** crate tests against `ngterm-headless`; iOS unit and UI tests.

- [x] Show HTML pages with their bridge, URL pages, markdown, image, text, log and PDF pages, and page sessions. The
  page covers the pane below a bar with close, the name, navigation and hide.
- [x] A page on the loopback of the origin goes through a local port on the ssh connection of the app. When the key
  does not permit it, run `phone upgrade --key` and try one time more.
- [x] The bridge rules are those of the desktop: a page gets no more access on a phone. A page with `--accept-files`
  shows with no way to add files.
- [x] Checks: `cargo test` and clippy for `ngterm-mobile`; new tests for the new code, with the Swift cases named
  above; the conformance cases of the Conformance line; the iOS tests on a CI runner.

### Task 39: Android: pages on the phone

**Depends on:** Task 38. **Size:** M.
**Upstream:** as Task 38. **Swift tests:** as Task 38.
**Rust side:** create `mobile/android/app/src/main/kotlin/com/nickalie/ngterm/android/ui/pages/`; modify the Android
bindings and `ui/session/`.
**Platforms:** Android.
**Apps:** Android.
**ngterm's own:** the Android WebView shows no PDF: use PDF.js from Task 21 or the `PdfRenderer` of the system.
**Conformance:** Android unit and e2e tests.

- [x] The same pages and rules as Task 38. Give the bridge only to the main frame of the page that the app opened, and
  clear the WebView data when the page closes.
- [x] Checks: new tests for the new code, with the Swift cases named above; the conformance cases of the Conformance
  line; the Android unit tests, and the emulator for the screens.

### Task 40: Alerts on the phones

**Depends on:** Task 36, Task 37, Task 33. **Size:** M.
**Upstream:** `ios/App/Hosts/{PushAlert,PushRegistration}.swift`. **Swift tests:**
`ios/Tests/{PushAlertTests,PushRegistrationTests}.swift`.
**Rust side:** modify `crates/ngterm-mobile/src/`,
`mobile/android/app/src/main/kotlin/com/nickalie/ngterm/android/service/`,
`mobile/ios/Packages/{NgtermFeatures,NgtermPlatform}/`, `mobile/ios/NgTerm/NgTerm.entitlements`.
**Platforms:** Android, iOS.
**Apps:** Android and iOS.
**ngterm's own:** Android needs no relay: its foreground service keeps the catalog stream open and can show a local
notification. Remote delivery on iOS waits for the decision on the relay; its switch stays hidden in a build with no
relay address. The iOS release is unsigned now, and an unsigned app cannot get an alert.
**Conformance:** unit tests of both apps; the payload check with a test key.

- [ ] Android: show a notification when a session starts to wait or holds a question, with the episode rule of the
  host. A tap opens the question.
- [ ] iOS: register with the relay, give the registration to the host through `phone push`, and open the question from
  the alert.
- [ ] Both apps ask for the permission only when the user turns alerts on.
- [ ] Checks: `cargo test` and clippy for `ngterm-mobile`; new tests for the new code, with the Swift cases named
  above; the Android unit tests, and the emulator for the screens; the iOS tests on a CI runner.

### Task 41: The agterm peer at v0.47.2

**Depends on:** Task 11, Task 16, Task 20, Task 21, Task 28, Task 34. **Size:** M.
**Upstream:** `PresentationFrames.swift`, `PresentationHub.swift`, `RemoteSession.swift`, `CatalogFrames.swift`.
**Swift tests:** `PresentationFramesTests.swift`, `RemotePresentationClientTests.swift`.
**Rust side:** modify `crates/ngterm-core/src/remote/peer.rs`, `crates/ngterm-core/src/remote/ssh_agterm_tests.rs`,
`conformance/agterm_conformance/fake_agterm.py`, `crates/ngterm-mobile/tests/support/agterm.rs`.
**Platforms:** all three desktops.
**Apps:** desktop, Android and iOS as viewers of an agterm host.
**ngterm's own:** the peer is the one place with agterm names.
**Conformance:** the peer ui tests with the fake at v0.47.2.

- [x] Test ngterm against an agterm v0.47.2 origin and against an older one: name, rename, progress, page kinds, the
  window list.
- [x] An ngterm phone can read an agterm pairing code only if the formats agree. If not, it says so clearly.
  The formats do not agree. `agterm_code_note` of the mobile core gives the sentence. The pairing screens of Tasks 36
  and 37 must show it.
- [x] Checks: `cargo test` and clippy for `ngterm-core`, `ngterm-mobile`; new tests for the new code, with the Swift
  cases named above; the conformance cases of the Conformance line.

### Task 42: The bundled skill

**Depends on:** all tasks before it that change a command. **Size:** M.
**Upstream:** `plugins/agterm/skills/agterm/{SKILL,reference,examples,troubleshooting}.md`. **Swift tests:** none.
**Rust side:** `resources/skills/ngterm/` through `sync-resources.sh`; the patches in `build/patches/skill-ngterm/`
(conflict now: `0001-live-group.patch`, `SKILL.md:192`; `0016` changes with Task 16).
**Platforms:** all.
**Apps:** desktop.
**ngterm's own:** ngterm's names and its Rust-only commands stay.
**Conformance:** the skill checks of `conformance/selftests`.

- [ ] Rebase each patch on v0.47.2 and make the output again. Remove a patch whose text upstream now has.
- [ ] Run `sync-resources.sh --check` with no conflict.
- [ ] Checks: new tests for the new code; `conformance/selftests`; the conformance cases of the Conformance line.

### Task 43: Claim v0.47.2 and bring the documents up to date

**Depends on:** all. **Size:** M.
**Upstream:** `site/docs.html`, `site/commands.html`. **Swift tests:** none.
**Rust side:** modify `PARITY_LEVEL` in `crates/ngterm-proto/src/version.rs`, `conformance/rust-passing.txt`,
`conformance/docs/rust-build.md`, `docs/development.md`, `build/pins.env` (comment), `docs/backlog/`, the parity lines
that `tag-mentions` gives as `claim`.
**Platforms:** all three desktops.
**Apps:** desktop, Android and iOS.
**ngterm's own:** a "Release behavior at v0.47.2" section lists each deviation of this plan.
**Conformance:** the whole suite; the new green ids go in the ratchet.

- [ ] Raise the claim. Run the cases that were skipped. Correct or record each red one.
- [ ] docs/development.md says that upstream has no mobile app: that is not true after v0.46.0. Correct it.
- [ ] The comment in `build/pins.env` about upstream's Ghostty commit is old: both use `83fb9562` (v1.4.0). Correct
  it.
- [ ] Record for the backlog item `implement-deferred-ghostty-config-keys.md`: when ngterm gets `minimum-contrast`, it
  must judge the contrast against the opaque background (#1171, upstream patch 0005).
- [ ] Checks: `cargo test` and clippy for `ngterm-proto`; new tests for the new code; the conformance cases of the
  Conformance line.
