---
worth: yes
where: conformance/tests/ui/test_live_clear_ui.py:137
added: 2026-12-29
---
# The viewer clear test fails with a guest origin on Linux

The guest-origin run on Linux in `conformance/README.md` (`CONFORMANCE_GUEST_ORIGIN`, with
`--only-requiring posix-origin -k headless`) selects
`test_a_clear_in_a_viewer_clears_the_session_on_its_origin[headless]`. The test ends with a `TypeError` before it
makes a session: `RecordingProgram` calls `write_text(..., encoding="utf-8")`, and `GuestPath.write_text` has no
`encoding` parameter. The program of the test also needs the files of this host, which a guest does not have in general.

No CI job is affected. The guest-origin job runs on Windows, where `posix-command-line` skips the test.

Fix: delete the mark `requires("posix-origin")` from the test and keep `requires("posix-command-line")`, as
`test_mouse_shift_capture.py` does. The test never cuts a link, so it does not need `posix-origin`.

Found in the revmux review of task #2645, round 2. The limit of that review was failures on CI.
