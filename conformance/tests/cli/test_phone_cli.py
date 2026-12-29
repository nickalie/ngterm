"""The phones that may log in to this host: `ngtermctl phone pair`, `list` and `remove`, and what the phone app runs
over ssh, `phone redeem` and `phone upgrade`. Each command gets a directory of the test's own in place of the user's home
(`agterm_conformance.phone_host`), so the keys file of the account is never read or written. The pairing cases run a
real sshd and a real login of the phone."""

import json
import re
import shlex

import pytest
from agterm_conformance.phone_host import Phone, PhoneFiles, PhoneHost, answers
from agterm_conformance.ported_ahead import ported_ahead

pytestmark = pytest.mark.requires(
    "phone-fixture", reason="upstream's release CLI edits the keys file of the account"
)

ID = "0F2C7A4E-9B1D-4C3A-8E5F-1A2B3C4D5E6F"
OTHER_ID = "1F2C7A4E-9B1D-4C3A-8E5F-1A2B3C4D5E6F"
KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El"
OTHER_KEY = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIN3E0V3cyG8bXmMEn8VhBoQPkGg8LLbsCxH7mLpg8Z4h"
OPTIONS = "restrict,pty,port-forwarding," + ",".join(
    f'{option}="{host}:*"' for option in ("permitopen", "permitlisten") for host in ("localhost", "127.0.0.1", "[::1]")
)
# Lines of other programs, with what an editor or another tool can leave: CRLF, bytes that are no UTF-8, a blank line.
FOREIGN = b"# mine\r\nssh-rsa AAAA laptop\r\n\n\xff\xfe\n"


def _line(name, key=KEY, phone=ID, options=OPTIONS):
    return f"{options} {key} ngterm-phone:{phone.lower()}:2026-12-01:{name}\n".encode()


@pytest.fixture
def files(cli, tmp_path):
    return PhoneFiles(cli, tmp_path)


@pytest.fixture
def host(cli, tmp_path):
    host = PhoneHost(cli, tmp_path)
    yield host
    host.stop()


def _refused(login):
    return login.returncode == 255 and "Permission denied (publickey)" in login.stderr


def _outcome(result):
    return result.returncode, result.stdout, result.stderr


@pytest.mark.covers("cli:phone list")
@pytest.mark.since("0.46.0")
def test_list_shows_only_the_phones_that_ngterm_added(files):
    assert _outcome(files.phone("list")) == (0, "no phones\n", "")
    assert not files.keys.parent.exists()
    files.write(FOREIGN + _line("Pocket") + f"{OTHER_KEY} ngterm-phone:x\n".encode())
    assert _outcome(files.phone("list")) == (0, f"Pocket  paired 2026-12-01  {ID.lower()}\n", "")
    phones = files.phone("list", "--json").json()
    assert phones == [{"id": ID.lower(), "name": "Pocket", "paired": "2026-12-01", "push": False}]


@pytest.mark.covers("cli:phone push", "cli:phone list")
@pytest.mark.since("0.46.0")
@pytest.mark.parametrize("options", [(), ("--clear",)], ids=["file", "clear"])
def test_push_in_a_build_without_a_relay_says_that_alerts_are_not_available(files, options):
    files.write(_line("Pocket"))
    refusal = "Error: phone alerts are not available in this build\n"
    assert _outcome(files.phone("push", "--key", KEY, *options, input="reg_1\n")) == (1, "", refusal)
    assert files.keys.read_bytes() == _line("Pocket")
    assert [phone["push"] for phone in files.phone("list", "--json").json()] == [False]


@pytest.mark.covers("cli:phone remove")
@pytest.mark.since("0.46.0")
def test_remove_takes_one_line_and_keeps_every_other_byte(files):
    files.write(FOREIGN + _line("Twin") + _line("Twin", OTHER_KEY, OTHER_ID))
    ids = f"{ID.lower()}, {OTHER_ID.lower()}"
    refusal = f"Error: several phones are named Twin; remove one by id: {ids}\n"
    assert _outcome(files.phone("remove", "Twin")) == (1, "", refusal)
    assert _outcome(files.phone("remove", ID)) == (0, "removed Twin\n", "")
    assert _outcome(files.phone("remove", ID)) == (1, "", f"Error: no phone {ID}\n")
    assert _outcome(files.phone("remove", "Twin")) == (0, "removed Twin\n", "")
    assert files.keys.read_bytes() == FOREIGN


@pytest.mark.covers("cli:phone remove")
@pytest.mark.since("0.46.0")
def test_remove_says_when_the_key_stays_on_another_line(files):
    files.write(_line("Pocket") + f"{KEY} mine\n".encode())
    warning = f"its key is still in {files.keys} on a line ngterm did not write, so it can still log in"
    assert _outcome(files.phone("remove", "Pocket")) == (0, f"removed Pocket\n{warning}\n", "")


@pytest.mark.covers("cli:phone remove")
@pytest.mark.since("0.46.0")
def test_remove_of_an_unknown_phone_changes_nothing(files):
    assert _outcome(files.phone("remove", "Ghost")) == (1, "", "Error: no phone Ghost\n")
    assert not files.keys.parent.exists()
    keys = FOREIGN + _line("Pocket") + b"# no newline at the end"
    files.write(keys)
    for unknown in ("Ghost", "pocket", OTHER_ID):
        assert _outcome(files.phone("remove", unknown)) == (1, "", f"Error: no phone {unknown}\n")
    assert files.keys.read_bytes() == keys


@pytest.mark.since("0.46.0")
def test_upgrade_gives_an_older_line_todays_options(files):
    files.write(FOREIGN + _line("Pocket", options="restrict,pty"))
    assert _outcome(files.phone("upgrade", "--key", KEY)) == (0, "changed\n", "")
    assert files.keys.read_bytes() == FOREIGN + _line("Pocket")
    assert _outcome(files.phone("upgrade", "--key", KEY)) == (0, "current\n", "")
    refusal = "Error: this key is not a paired phone's\n"
    assert _outcome(files.phone("upgrade", "--key", OTHER_KEY)) == (1, "", refusal)


@pytest.mark.covers("cli:phone pair")
@pytest.mark.since("0.46.0")
def test_pair_needs_a_terminal(files):
    refusal = "Error: phone pair asks you to confirm the phone, so it needs a terminal\n"
    assert _outcome(files.phone("pair", input="")) == (1, "", refusal)


@pytest.mark.covers("cli:phone pair")
@pytest.mark.since("0.46.0")
def test_pair_refuses_an_sshd_or_a_config_it_cannot_use(files, tmp_path):
    """A report of sshd's settings that failed leaves an empty file, which sshd would answer for with its defaults."""
    absent, empty = tmp_path / "absent", tmp_path / "empty"
    empty.write_text("\n")
    for option, value, problem in [
        ("--sshd", "sshd", "the sshd must be an absolute path"),
        ("--sshd", absent, f"{absent} is not an executable file"),
        ("--sshd-config", "sshd_config", "the sshd config must be an absolute path"),
        ("--sshd-config", absent, f"{absent} cannot be read"),
        ("--sshd-config", empty, f"{empty} is empty"),
    ]:
        result = files.phone("pair", option, str(value))
        assert (result.returncode, result.stdout) == (64, ""), result
        assert result.stderr.startswith(f"Error: {option}: {problem}\n"), result.stderr
    assert not files.keys.parent.exists()


@pytest.mark.covers("cli:phone pair")
@pytest.mark.since("0.46.0")
def test_a_confirmed_phone_logs_in_until_it_is_removed(host, tmp_path):
    host.write(FOREIGN)
    phone = Phone(tmp_path, "Pocket")
    with host.pair() as pairing:
        code = pairing.code()
        assert (code["h"], code["p"], code["fp"], code["c"]) == ("127.0.0.1", str(host.port), host.fingerprint(), "1")
        scanned = pairing.scan(tmp_path)
        assert _refused(host.run(phone.identity, "true"))

        asking = phone.asks(host, scanned)
        shown = pairing.shows("any other answer declines")
        digits = re.search(r"Pocket asks to pair\. Check that the phone shows (\d{3}) (\d{3})\.", shown)
        assert digits, shown
        assert _refused(host.run(phone.identity, "true"))
        assert _refused(host.run(scanned))

        pairing.type("y\n")
        pairing.shows("added Pocket")
        assert pairing.exit_code() == 0
    confirm, added = answers(asking)
    assert (confirm["confirm"], asking.process.returncode) == (digits[1] + digits[2], 0)
    (listed,) = host.phone("list", "--json").json()
    listed.pop("push")
    assert (added["added"], added["phone"], listed["name"]) == (True, listed, "Pocket")

    keys = host.keys.read_bytes()
    assert keys.startswith(FOREIGN) and keys.count(b"\n") == FOREIGN.count(b"\n") + 1
    login = host.run(phone.identity, "echo", "over ssh")
    assert (login.returncode, login.stdout) == (0, "over ssh\n"), login.stderr
    assert host.phone("remove", "Pocket").returncode == 0
    assert _refused(host.run(phone.identity, "true"))
    assert host.keys.read_bytes() == FOREIGN


@pytest.mark.covers("cli:phone pair")
@pytest.mark.since("0.46.0")
def test_a_declined_phone_is_not_added(host, tmp_path):
    phone = Phone(tmp_path, "Pocket")
    with host.pair() as pairing:
        asking = phone.asks(host, pairing.scan(tmp_path))
        pairing.shows("any other answer declines")
        pairing.type("n\n")
        pairing.shows("declined: Pocket was not added")
        assert pairing.exit_code() == 0
    assert answers(asking)[1:] == [{"added": False, "confirmed": False}]
    assert asking.process.returncode == 1
    assert host.keys.read_bytes() == b""


@pytest.mark.covers("cli:phone pair")
@pytest.mark.since("0.46.0")
def test_an_answer_typed_before_the_digits_show_does_not_count(host, tmp_path):
    phone = Phone(tmp_path, "Pocket")
    with host.pair() as pairing:
        scanned = pairing.scan(tmp_path)
        pairing.type("y\n")
        asking = phone.asks(host, scanned)
        pairing.shows("any other answer declines")
        assert _refused(host.run(phone.identity, "true"))
        pairing.type("n\n")
        pairing.shows("declined: Pocket was not added")
        assert pairing.exit_code() == 0
    assert answers(asking)[1:] == [{"added": False, "confirmed": False}]
    assert host.keys.read_bytes() == b""


@pytest.mark.covers("cli:phone pair")
@pytest.mark.since("0.46.0")
def test_ctrl_c_takes_the_code_back(host, tmp_path):
    host.write(FOREIGN)
    with host.pair() as pairing:
        scanned = pairing.scan(tmp_path)
        pairing.interrupt()
        assert pairing.exit_code() == 130
    assert host.keys.read_bytes() == FOREIGN
    assert _refused(host.run(scanned))


@pytest.mark.covers("cli:phone pair")
@pytest.mark.since("0.46.0")
def test_no_code_shows_where_no_ssh_server_answers(host):
    host.stop()
    with host.pair() as pairing:
        pairing.shows(f"Error: no pairing code: no ssh server answered at 127.0.0.1 port {host.port}")
        assert pairing.exit_code() == 1
    assert not host.keys.exists()


def _administrators_report(host, tmp_path, options):
    """sshd's report, saved with the command that the refusal of a config that only root reads gives."""
    with host.pair(*options, "--sshd-config", str(host.config)) as pairing:
        shown = pairing.shows("after each change of sshd's config")
        assert pairing.exit_code() == 1
    query = re.search(r"Permission denied; run `([^`]+)` with administrator rights", shown)
    assert query, shown
    assert "lport=" not in query[1] and "for port" not in shown, shown
    assert not host.keys.exists()
    report = tmp_path / "report"
    report.write_text(host.as_administrator(shlex.split(query[1])))
    return report


@pytest.mark.covers("cli:phone pair")
@pytest.mark.since("0.46.0")
def test_a_phone_pairs_with_the_report_of_a_config_that_only_root_reads(host, tmp_path):
    """The refusal gives the command that an administrator runs, and its output serves as the config. No option names
    the port of sshd, which is not 22: the code has the port of the report."""
    options = ("--sshd", str(host.sshd_without_rights()), "--address", "127.0.0.1")
    report = _administrators_report(host, tmp_path, options)
    phone = Phone(tmp_path, "Pocket")
    with host.pair(*options, "--sshd-config", str(report)) as pairing:
        assert pairing.code()["p"] == str(host.port)
        asking = phone.asks(host, pairing.scan(tmp_path))
        pairing.shows("any other answer declines")
        pairing.type("y\n")
        pairing.shows("added Pocket")
        assert pairing.exit_code() == 0
    assert answers(asking)[1]["added"] is True
    login = host.run(phone.identity, "echo", "over ssh")
    assert (login.returncode, login.stdout) == (0, "over ssh\n"), login.stderr


@pytest.mark.covers("cli:phone pair")
@pytest.mark.since("0.46.0")
def test_a_report_with_a_value_that_lost_its_quotes_says_how_to_correct_it(host, tmp_path):
    """sshd prints a value with a space without its quotes, and then cannot read its own report."""
    host.config.write_text(host.config.read_text().replace("SetEnv ", 'SetEnv SPACED="b c" ', 1))
    options = ("--sshd", str(host.sshd_without_rights()), "--address", "127.0.0.1")
    report = _administrators_report(host, tmp_path, options)
    with host.pair(*options, "--sshd-config", str(report)) as pairing:
        shown = pairing.shows("in the line that sshd names, and run phone pair again")
        assert pairing.exit_code() == 1
    named = re.search(rf"{re.escape(str(report))} line (\d+): ", shown)
    assert named, shown
    assert f"if {report} is a report that sshd printed" in shown
    assert not host.keys.exists()

    lines = report.read_text().splitlines()
    keyword, value = lines[int(named[1]) - 1].split(" ", 1)
    assert value == "SPACED=b c"
    lines[int(named[1]) - 1] = f'{keyword} "{value}"'
    report.write_text("\n".join([*lines, ""]))
    with host.pair(*options, "--sshd-config", str(report)) as pairing:
        assert pairing.code()["p"] == str(host.port)
        pairing.interrupt()
        assert pairing.exit_code() == 130


@pytest.mark.parametrize(
    ("input", "error"),
    [
        pytest.param("{", 'expected {"key": ..., "name": ...} on stdin', id="no-json"),
        pytest.param(" " * 8193, "the request is over 8192 bytes", id="too-long"),
        pytest.param(json.dumps({"key": KEY, "name": "Pocket"}),
                     "this pairing code was already used or cancelled; show a new one", id="no-invite"),
    ],
)
@pytest.mark.since("0.46.0")
def test_redeem_refuses_a_request_that_no_code_gave(files, input, error):
    assert _outcome(files.phone("redeem", ID, input=input)) == (1, "", f"Error: {error}\n")
    assert not files.keys.exists()


test_list_shows_only_the_phones_that_ngterm_added_below_the_level = ported_ahead(
    test_list_shows_only_the_phones_that_ngterm_added
)
test_push_in_a_build_without_a_relay_says_that_alerts_are_not_available_below_the_level = ported_ahead(
    test_push_in_a_build_without_a_relay_says_that_alerts_are_not_available
)
test_remove_takes_one_line_and_keeps_every_other_byte_below_the_level = ported_ahead(
    test_remove_takes_one_line_and_keeps_every_other_byte
)
test_remove_says_when_the_key_stays_on_another_line_below_the_level = ported_ahead(
    test_remove_says_when_the_key_stays_on_another_line
)
test_remove_of_an_unknown_phone_changes_nothing_below_the_level = ported_ahead(
    test_remove_of_an_unknown_phone_changes_nothing
)
test_upgrade_gives_an_older_line_todays_options_below_the_level = ported_ahead(
    test_upgrade_gives_an_older_line_todays_options
)
test_pair_needs_a_terminal_below_the_level = ported_ahead(test_pair_needs_a_terminal)
test_pair_refuses_an_sshd_or_a_config_it_cannot_use_below_the_level = ported_ahead(
    test_pair_refuses_an_sshd_or_a_config_it_cannot_use
)
test_redeem_refuses_a_request_that_no_code_gave_below_the_level = ported_ahead(
    test_redeem_refuses_a_request_that_no_code_gave
)
test_a_phone_pairs_with_the_report_of_a_config_that_only_root_reads_below_the_level = ported_ahead(
    test_a_phone_pairs_with_the_report_of_a_config_that_only_root_reads
)
test_a_report_with_a_value_that_lost_its_quotes_says_how_to_correct_it_below_the_level = ported_ahead(
    test_a_report_with_a_value_that_lost_its_quotes_says_how_to_correct_it
)
test_a_confirmed_phone_logs_in_until_it_is_removed_below_the_level = ported_ahead(
    test_a_confirmed_phone_logs_in_until_it_is_removed
)
test_a_declined_phone_is_not_added_below_the_level = ported_ahead(test_a_declined_phone_is_not_added)
test_an_answer_typed_before_the_digits_show_does_not_count_below_the_level = ported_ahead(
    test_an_answer_typed_before_the_digits_show_does_not_count
)
test_ctrl_c_takes_the_code_back_below_the_level = ported_ahead(test_ctrl_c_takes_the_code_back)
test_no_code_shows_where_no_ssh_server_answers_below_the_level = ported_ahead(
    test_no_code_shows_where_no_ssh_server_answers
)
