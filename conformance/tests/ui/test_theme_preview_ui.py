"""The theme palette's live preview stays out of `settings.json` (#1113): a setting saved while the palette previews,
or after its Escape, keeps the theme the palette found. The preview is a person's selection in the palette, so the
case is a ui test."""

import pytest
from agterm_conformance.match import assert_ok, session_ids
from agterm_conformance.state_files import wait_saved
from agterm_conformance.wait import wait_until

COMMITTED = "Alabaster"
PREVIEWED = "Dracula"


def _wait_settings(ctl, accept):
    return wait_saved(ctl.instance.state_dir / "settings.json", accept)


def _live_theme(ctl):
    return assert_ok(ctl.request("theme.list")).get("theme")


@pytest.mark.since("0.45.0")
@pytest.mark.covers("theme.set", "theme.list", "sidebar.density", "ui:command-palette")
def test_a_setting_saved_mid_preview_keeps_the_committed_theme(launch, ui_for):
    # upstream 5e2b9b14: every settings write takes the theme slots from the last commit, so neither a save mid-preview
    # nor one after the palette's Escape writes the previewed theme
    ctl = launch()
    ui = ui_for(ctl)
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    assert_ok(ctl.request("theme.set", name=COMMITTED, dark="none"))

    ui.menu("View", "Select Theme…")
    ui.set_text(ui.find("command-palette", role="text-field"), PREVIEWED)
    wait_until(lambda: (_live_theme(ctl) or "").startswith(PREVIEWED), timeout=ui.timeout)
    assert_ok(ctl.request("sidebar.density", mode="compact"))
    saved = _wait_settings(ctl, lambda settings: settings.get("sidebarDensity") == "compact")
    assert saved.get("theme") == COMMITTED, saved

    ui.press("escape")
    ui.absent("command-palette")
    assert _live_theme(ctl) == COMMITTED
    assert_ok(ctl.request("sidebar.density", mode="default"))
    saved = _wait_settings(ctl, lambda settings: "sidebarDensity" not in settings)
    assert saved.get("theme") == COMMITTED, saved


@pytest.mark.covers("theme.list", "ui:command-palette")
def test_a_part_of_an_accented_name_finds_the_theme(adapter, launch, ui_for):
    name = "Monet — Nymphéas"
    ctl = launch()
    ui = ui_for(ctl)
    if adapter.name != "rust" and name not in assert_ok(ctl.request("theme.list"))["themes"]:
        pytest.skip("this build's Ghostty has no such theme")
    (sid,) = session_ids(ctl.tree())
    ctl.wait_mounted(sid, "left")
    ui.menu("View", "Select Theme…")
    ui.set_text(ui.find("command-palette", role="text-field"), "Nymph")
    wait_until(lambda: _live_theme(ctl) == name, timeout=ui.timeout)
    ui.press("return")
    ui.absent("command-palette")
    _wait_settings(ctl, lambda settings: settings.get("theme") == name)
