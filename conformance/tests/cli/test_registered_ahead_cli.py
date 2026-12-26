"""What a build below 0.46.0 answers for the v0.46 and v0.47 commands and subcommands it registers ahead of their
features: the CLI lists each, a run with valid arguments prints the app's refusal, a local subcommand says that the
build lacks it, and nothing changes. These are the build's own interim answers, so the module skips on a build at that
level (the reference too), which the since-marked tests hold instead (test_v047_cli.py and, in tests/protocol,
test_v047_shapes.py). What `ngterm-headless` never serves is a permanent answer, in test_live_sessions.py. The task
that builds a command removes its case here with its ids in the ratchet; the task that raises the build's level removes
the module."""

import re

import pytest

LEVEL = "0.46.0"

LEAVES = [
    "session progress",
    "sidebar workspace-weight",
    "keymap check",
    "remote list",
    "phone pair",
    "phone list",
    "phone remove",
    "phone push",
]
HIDDEN = ["question answer", "question presence"]


@pytest.fixture(autouse=True, scope="module")
def _below_the_level(adapter):
    if adapter.profile.at_level(LEVEL):
        level = adapter.profile.parity_level
        pytest.skip(f"{adapter.name} is at {level}: the since-marked v0.46 and v0.47 tests hold these commands")


def _own_help(cli, leaf):
    own = cli.local(*leaf.split(), "--help")
    assert (own.returncode, own.stderr) == (0, ""), leaf
    assert f"USAGE: {own.program} {leaf}" in own.stdout, own.stdout
    return own.stdout


def test_help_lists_the_v047_subcommands_and_options(cli):
    for leaf in LEAVES:
        group, name = leaf.split()
        listing = cli.local(group, "--help")
        assert (listing.returncode, listing.stderr) == (0, ""), leaf
        assert re.search(rf"^  {name}\s", listing.stdout, re.MULTILINE), listing.stdout
        _own_help(cli, leaf)
    for leaf in HIDDEN:
        _own_help(cli, leaf)
    root = cli.local("--help").stdout
    for group in ("phone", "remote"):
        assert re.search(rf"^  {group}\s", root, re.MULTILINE), root
    assert not re.search(r"^  question\s", root, re.MULTILINE), root
    for words, options in [
        (("session", "close"), ("--expect-companions <expect-companions>",)),
        (("ask", "open"), ("--agent-question", "--agent-token <agent-token>")),
    ]:
        text = cli.local(*words, "--help").stdout
        for option in options:
            assert re.search(rf"^  {re.escape(option)}\s", text, re.MULTILINE), text


@pytest.mark.parametrize(
    "argv", [pytest.param(["phone", "push", "--key", "ssh-ed25519 AAAA"], id="phone-push")]
)
def test_a_local_subcommand_without_its_feature_says_that_the_build_lacks_it(cli, argv):
    """Local-only: nothing is connected to."""
    result = cli.local(*argv, input="")
    error = f"Error: {argv[0]} {argv[1]} is not supported by this build\n"
    assert (result.returncode, result.stdout, result.stderr) == (1, "", error), result.argv
