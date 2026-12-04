"""`session.paste` of a clipboard that holds only an image (upstream's #1035): the image is saved as a PNG in the
instance's private paste folder and its path pasted, and the reply comes only once the PNG is there, as upstream's
`pasteSession` awaits the copy.

A program seeds the clipboard through the Kitty clipboard protocol (capability `kitty-clipboard`, a Rust-only
extension, conformance/docs/rust-build.md > Rust-only extensions), so the case runs where that clipboard is the
instance's own (`private-clipboard`): the ui layer's display on Linux. The pane's program is the probe of
agterm_conformance/kitty_clipboard.py, which echoes what is pasted into it."""

import base64

import pytest
from agterm_conformance.ghostty_config import configured
from agterm_conformance.kitty_clipboard import PNG, image_write_transaction, requesting, wait_echoed, wait_reply
from agterm_conformance.match import assert_ok

pytestmark = [
    pytest.mark.requires(
        "kitty-clipboard",
        reason="a Rust-only extension: the Kitty clipboard protocol of Ghostty 1.4, after upstream's pin",
    ),
    pytest.mark.requires(
        "private-clipboard",
        reason="the program's write would overwrite the clipboard the desktop shares with the user's session",
    ),
    pytest.mark.requires("osc-answers", reason="the program's write is seen done by its reply, an OSC answer"),
]


@pytest.mark.since("0.44.0")
@pytest.mark.covers("session.paste")
def test_an_image_only_clipboard_pastes_the_path_of_a_png_staged_before_the_reply(launch, tmp_path):
    ctl = launch()
    with configured(ctl, "clipboard-write = allow\n"):
        sid = requesting(ctl, tmp_path, image_write_transaction())
        try:
            wait_reply(ctl, sid, "type=write:status=DONE")
            assert_ok(ctl.request("session.paste", sid))
            staged = sorted((ctl.instance.state_dir / "paste").rglob("clipboard-*.png"))
            assert len(staged) == 1, f"the reply came before the PNG was staged: {staged}"
            assert staged[0].read_bytes() == base64.b64decode(PNG)
            wait_echoed(ctl, sid, staged[0].name)
        finally:
            ctl.request("session.close", sid)
