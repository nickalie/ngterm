"""Settings > Phones: the phones of the host's keys file, the ssh server that pairing goes through, and Add Phone. The
app takes a directory of the test's own for the user's home and for sshd's own (`agterm_conformance.phone_host`), so the
account's keys file is never read or written. A pairing case runs a real sshd and a real login of the phone."""

import json
import os
import sys

import pytest
from agterm_conformance.command_line import read_written
from agterm_conformance.loopback_ssh import SSHD_DIRECTORIES, find_program
from agterm_conformance.phone_host import Phone, PhoneFiles, PhoneHost, answers, code_fields
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.wait import wait_until

pytestmark = pytest.mark.requires(
    "phone-fixture", reason="upstream's release app edits the keys file of the account"
)

ID = "0f2c7a4e-9b1d-4c3a-8e5f-1a2b3c4d5e6f"
KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El"


@pytest.fixture
def host(cli, tmp_path):
    host = PhoneHost(cli, tmp_path)
    yield host
    host.stop()


def _open_phones(ui):
    if ui.name in ("atspi", "uia"):
        ui.menu("ngterm", "Settings…")
    else:
        ui.press("cmd+,")
    ui.click(ui.tab("Phones"))


def _click_port(ui):
    # this row comes when the keys file is read, and it moves the port field down
    ui.find("settings-phones-none")
    ui.mouse_click("settings-phones-sshd-port")


def _settings(ctl):
    """What the app stored; nothing before its first change."""
    path = ctl.instance.state_dir / "settings.json"
    return json.loads(read_written(path)) if path.exists() else {}


def _codes(host):
    """How many codes sshd would accept."""
    return host.keys.read_text(errors="replace").count("ngterm-pairing:") if host.keys.exists() else 0


def _remove(ui, phone):
    return ui.ui_ids.expand("settings-phones-remove-{phone}", phone=phone)


@pytest.mark.covers("ui:settings-phones-remove-{phone}", "ui:settings-phones-note", "ui:settings-phones-add")
@pytest.mark.since("0.47.2")
def test_the_page_removes_a_phone_and_warns_of_a_key_that_stays(launch, ui_for, cli, tmp_path):
    files = PhoneFiles(cli, tmp_path)
    foreign = f"{KEY} by-hand\n".encode()
    files.write(foreign + f"restrict,pty {KEY} ngterm-phone:{ID}:2026-12-01:Pocket\n".encode())
    ui = ui_for(launch(ssh_home=files.directory))
    _open_phones(ui)
    ui.find("settings-phones-add", role="button")
    ui.click(ui.find(_remove(ui, ID), role="button"))
    ui.absent(_remove(ui, ID))
    assert "Pocket's key is still in" in ui.text("settings-phones-note")
    assert files.keys.read_bytes() == foreign


@pytest.mark.covers("ui:settings-phones-theme", "ui:settings-phones-idle")
@pytest.mark.since("0.47.2")
def test_the_theme_switch_and_the_inactivity_timer_are_off_and_persist(launch, ui_for, tmp_path):
    ctl = launch(ssh_home=tmp_path)
    ui = ui_for(ctl)
    _open_phones(ui)
    assert not {"phonesUseTheme", "macIdleMinutes"} & _settings(ctl).keys()
    theme = ui.find("settings-phones-theme", role="checkbox", value=0)
    ui.click(theme)
    wait_until(lambda: _settings(ctl).get("phonesUseTheme") is True)
    ui.find("settings-phones-theme", role="checkbox", value=1)
    for item, minutes in (("10 minutes", 10), ("Off", None)):
        ui.click(ui.find("settings-phones-idle", role="popup"))
        ui.choose(item)
        wait_until(lambda minutes=minutes: _settings(ctl).get("macIdleMinutes") == minutes)


@pytest.mark.covers(
    "ui:settings-phones-sshd-enabled",
    "ui:settings-phones-sshd-program",
    "ui:settings-phones-sshd-config",
    "ui:settings-phones-sshd-port",
    "ui:settings-phones-sshd-program-reset",
    "ui:settings-phones-sshd-config-reset",
    "ui:settings-phones-sshd-problem",
)
@pytest.mark.since("0.47.2")
def test_another_ssh_server_is_checked_and_its_fields_reset(launch, ui_for, tmp_path):
    program, config = os.fspath(tmp_path / "absent-sshd"), os.fspath(tmp_path / "sshd_config")
    server = {"enabled": True, "program": program, "config": config, "port": ""}
    ctl = launch(ssh_home=tmp_path, settings={"pairingSshd": server})
    ui = ui_for(ctl)
    _open_phones(ui)
    ui.find("settings-phones-sshd-enabled", role="checkbox", value=1)
    assert ui.text("settings-phones-sshd-program") == program
    assert ui.text("settings-phones-sshd-config") == config
    assert ui.text("settings-phones-sshd-problem") == f"{program} is not an executable file."
    ui.find("settings-phones-add", enabled=False)

    _click_port(ui)
    # not type_text: GPUI on Windows drops its text until the next frame gives the field the keyboard
    ui.press(*"2222")
    wait_until(lambda: _settings(ctl)["pairingSshd"]["port"] == "2222")
    ui.click("settings-phones-sshd-config-reset")
    ui.absent("settings-phones-sshd-config-reset")
    ui.click("settings-phones-sshd-program-reset")
    ui.absent("settings-phones-sshd-program-reset")
    stored = {"enabled": True, "program": "", "config": "", "port": "2222"}
    wait_until(lambda: _settings(ctl)["pairingSshd"] == stored)
    wait_until(lambda: ui.text("settings-phones-sshd-problem") == "Choose the sshd program.")


@pytest.mark.clipboard
@pytest.mark.covers(
    "ui:settings-phones-qr",
    "ui:settings-phones-address",
    "ui:settings-phones-copy",
    "ui:settings-phones-added",
    "ui:settings-phones-done",
    "ui:settings-phones-ended",
    "ui:settings-phones-renew",
)
@pytest.mark.since("0.47.2")
def test_a_phone_that_scans_the_code_logs_in(launch, ui_for, host, clipboard, tmp_path):
    ctl = launch(ssh_home=host.directory)
    ui = ui_for(ctl)
    _open_phones(ui)
    ui.click("settings-phones-add")
    ui.find("settings-phones-qr")
    ui.find("settings-phones-address", role="popup")

    # a code that another program removed adds nobody
    host.write(b"")
    assert "no phone was added" in ui.text("settings-phones-ended")
    ui.click("settings-phones-renew")
    ui.find("settings-phones-qr")

    copied = clipboard(ctl)
    ui.click("settings-phones-copy")
    wait_until(lambda: (copied.text() or "").startswith("ngterm://host?"))
    code = code_fields(copied.text())
    assert (code["h"], code["p"], code["fp"]) == ("127.0.0.1", str(host.port), host.fingerprint())
    phone = Phone(tmp_path, "Pocket")
    (answer,) = answers(phone.asks(host, host.scanned(code, tmp_path)))
    assert (answer["added"], answer["phone"]["name"]) == (True, "Pocket")
    assert ui.text("settings-phones-added").startswith("Pocket was added.")
    ui.click("settings-phones-done")
    (listed,) = host.phone("list", "--json").json()
    ui.find(_remove(ui, listed["id"]))
    assert host.run(phone.identity, "echo", "in").stdout == "in\n"


@pytest.mark.covers("ui:settings-phones-remote-login", "ui:settings-phones-unconfirmed")
@pytest.mark.since("0.47.2")
def test_an_ssh_server_that_does_not_answer_gives_no_code(launch, ui_for, host):
    ui = ui_for(launch(ssh_home=host.directory))
    _open_phones(ui)
    ui.click("settings-phones-add")
    ui.find("settings-phones-qr")
    ui.press("escape")
    ui.absent("settings-phones-qr")
    wait_until(lambda: _codes(host) == 0)

    host.stop()
    ui.click(ui.tab("General"))
    ui.click(ui.tab("Phones"))
    silent = f"No ssh server answers at 127.0.0.1 port {host.port}."
    assert ui.text("settings-phones-remote-login").startswith(silent)
    ui.click("settings-phones-add")
    assert ui.text("settings-phones-unconfirmed").startswith("No pairing code: ")


@pytest.mark.covers("ui:settings-phones-sshd-unanswered")
@pytest.mark.since("0.47.2")
def test_another_ssh_server_that_does_not_answer_says_so_in_its_section(launch, ui_for, host):
    server = {
        "enabled": True,
        "program": find_program("sshd", SSHD_DIRECTORIES),
        "config": os.fspath(host.config),
        "port": "",
    }
    host.stop()
    ui = ui_for(launch(ssh_home=host.directory, settings={"pairingSshd": server}))
    _open_phones(ui)
    assert ui.text("settings-phones-sshd-unanswered").endswith(f" port {host.port}.")
    ui.absent("settings-phones-remote-login")


def _copied_code(ui, copied, after=None):
    """The fields of the code that the dialog shows, through Copy Code; `after` is the text copied before."""

    def fresh():
        text = copied.text() or ""
        return text if text.startswith("ngterm://host?") and text != after else None

    ui.click("settings-phones-copy")
    return code_fields(wait_until(fresh))


@pytest.mark.clipboard
@pytest.mark.covers("ui:settings-phones-add", "ui:settings-phones-qr", "ui:settings-phones-copy")
@pytest.mark.since("0.47.2")
def test_a_dialog_that_closes_early_leaves_no_code_and_never_changes_the_next(
    launch, ui_for, host, clipboard, tmp_path
):
    slow = host.sshd_that_waits()
    ctl = launch(ssh_home=host.directory, settings={"pairingSshd": slow.setting})
    ui = ui_for(ctl)
    _open_phones(ui)
    with slow.held() as wait_for_query:
        ui.click("settings-phones-add")
        ui.find("settings-phones-copy", enabled=False)
        wait_for_query()
        ui.press("escape")
        ui.absent("settings-phones-copy")
        ui.click("settings-phones-add")
        ui.find("settings-phones-copy", enabled=False)
    ui.find("settings-phones-qr")
    # the query of the closed dialog ends now too, and must give no second code
    wait_until(lambda: _codes(host) == 1)
    code = _copied_code(ui, clipboard(ctl))
    phone = Phone(tmp_path, "Pocket")
    (answer,) = answers(phone.asks(host, host.scanned(code, tmp_path)))
    assert answer["added"] is True
    assert ui.text("settings-phones-added").startswith("Pocket was added.")
    ui.click("settings-phones-done")
    ui.absent("settings-phones-done")
    assert _codes(host) == 0


@pytest.mark.clipboard
@pytest.mark.covers("ui:settings-phones-address", "ui:settings-phones-qr")
@pytest.mark.since("0.47.2")
def test_another_address_during_the_preparation_gets_the_only_code(launch, ui_for, host, clipboard):
    slow = host.sshd_that_waits()
    ctl = launch(ssh_home=host.directory, settings={"pairingSshd": slow.setting})
    ui = ui_for(ctl)
    _open_phones(ui)

    def pick(address):
        ui.click(ui.find("settings-phones-address", role="popup", enabled=True))
        ui.choose(address)

    ui.click("settings-phones-add")
    ui.find("settings-phones-qr")
    copied = clipboard(ctl)
    assert _copied_code(ui, copied)["h"] == "127.0.0.1"
    before = copied.text()
    with slow.held() as wait_for_query:
        pick("127.1")
        ui.absent("settings-phones-qr")
        wait_for_query()
        wait_until(lambda: _codes(host) == 0)
        pick("127.0.0.1")
        pick("127.1")
    ui.find("settings-phones-qr")
    code = _copied_code(ui, copied, after=before)
    assert (code["h"], code["p"]) == ("127.1", str(host.port))
    wait_until(lambda: _codes(host) == 1)
    ui.press("escape")
    wait_until(lambda: _codes(host) == 0)


@pytest.mark.clipboard
@pytest.mark.covers("ui:settings-phones-remove-{phone}", "ui:settings-phones-add")
@pytest.mark.since("0.47.2")
def test_remove_stops_the_login_and_the_quit_ends_a_code_and_neither_loses_a_line(
    launch, ui_for, host, clipboard, tmp_path
):
    mine = f"# mine\n\n{KEY} laptop\n".encode() + b"# \xff\xfe\n"
    host.write(mine)
    host.keys.chmod(0o640)
    ctl = launch(ssh_home=host.directory)
    ui = ui_for(ctl)
    _open_phones(ui)
    ui.click("settings-phones-add")
    ui.find("settings-phones-qr")
    phone = Phone(tmp_path, "Pocket")
    answers(phone.asks(host, host.scanned(_copied_code(ui, clipboard(ctl)), tmp_path)))
    ui.click("settings-phones-done")
    (listed,) = host.phone("list", "--json").json()
    assert host.run(phone.identity, "echo", "in").stdout == "in\n"
    ui.click(_remove(ui, listed["id"]))
    ui.absent(_remove(ui, listed["id"]))
    refused = host.run(phone.identity, "echo", "in")
    assert (refused.returncode, refused.stdout) == (255, ""), refused.stderr
    assert host.keys.read_bytes() == mine

    ui.click("settings-phones-add")
    ui.find("settings-phones-qr")
    assert _codes(host) == 1
    launch.stop(ctl)
    assert host.keys.read_bytes() == mine
    assert host.keys.stat().st_mode & 0o777 == 0o640


@pytest.mark.covers(
    "ui:settings-phones-none",
    "ui:settings-phones-sshd-port",
    "ui:settings-phones-sshd-problem",
    "ui:settings-phones-add",
)
@pytest.mark.since("0.47.2")
def test_a_wrong_port_turns_add_phone_off_until_it_is_right_and_stays_after_a_restart(launch, ui_for, tmp_path):
    server = {"enabled": True, "program": sys.executable, "config": "", "port": ""}
    ctl = launch(ssh_home=tmp_path, settings={"pairingSshd": server})
    ui = ui_for(ctl)
    _open_phones(ui)
    ui.find("settings-phones-add", enabled=True)
    _click_port(ui)
    ui.press(*"65536")
    wait_until(lambda: _settings(ctl)["pairingSshd"]["port"] == "65536")
    assert ui.text("settings-phones-sshd-problem") == "The port must be 1 to 65535."
    ui.find("settings-phones-add", enabled=False)

    ctl = launch.relaunch(ctl)
    ui = ui_for(ctl)
    _open_phones(ui)
    ui.find("settings-phones-sshd-port", value="65536")
    ui.find("settings-phones-add", enabled=False)
    _click_port(ui)
    ui.press("end", "delete")
    wait_until(lambda: _settings(ctl)["pairingSshd"]["port"] == "6553")
    ui.absent("settings-phones-sshd-problem")
    ui.find("settings-phones-add", enabled=True)


test_the_page_removes_a_phone_and_warns_of_a_key_that_stays_below_the_level = ported_ahead(
    test_the_page_removes_a_phone_and_warns_of_a_key_that_stays
)
test_the_theme_switch_and_the_inactivity_timer_are_off_and_persist_below_the_level = ported_ahead(
    test_the_theme_switch_and_the_inactivity_timer_are_off_and_persist
)
test_another_ssh_server_is_checked_and_its_fields_reset_below_the_level = ported_ahead(
    test_another_ssh_server_is_checked_and_its_fields_reset
)
test_a_phone_that_scans_the_code_logs_in_below_the_level = ported_ahead(test_a_phone_that_scans_the_code_logs_in)
test_an_ssh_server_that_does_not_answer_gives_no_code_below_the_level = ported_ahead(
    test_an_ssh_server_that_does_not_answer_gives_no_code
)
test_another_ssh_server_that_does_not_answer_says_so_in_its_section_below_the_level = ported_ahead(
    test_another_ssh_server_that_does_not_answer_says_so_in_its_section
)
test_a_dialog_that_closes_early_leaves_no_code_and_never_changes_the_next_below_the_level = ported_ahead(
    test_a_dialog_that_closes_early_leaves_no_code_and_never_changes_the_next
)
test_another_address_during_the_preparation_gets_the_only_code_below_the_level = ported_ahead(
    test_another_address_during_the_preparation_gets_the_only_code
)
test_remove_stops_the_login_and_the_quit_ends_a_code_and_neither_loses_a_line_below_the_level = ported_ahead(
    test_remove_stops_the_login_and_the_quit_ends_a_code_and_neither_loses_a_line
)
test_a_wrong_port_turns_add_phone_off_until_it_is_right_and_stays_after_a_restart_below_the_level = ported_ahead(
    test_a_wrong_port_turns_add_phone_off_until_it_is_right_and_stays_after_a_restart
)
