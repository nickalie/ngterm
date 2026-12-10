"""What a build below 0.43.0 answers for the v0.43 to v0.45 commands and subcommands it registers ahead of their
features: the CLI lists each and its help, never a crash. These are the build's own interim answers, so the module skips on a build at that
level (the reference too), which the since-marked tests hold instead (test_v045_cli.py and, in tests/protocol,
test_v045_shapes.py). The task that builds a command removes its case here with its id in the ratchet; the task that
raises the build's level removes the module."""

import re

import pytest

LEVEL = "0.43.0"

LEAVES = [
    "session undo",
    "session overlay expand",
    "update check",
    "paste receive",
]


@pytest.fixture(autouse=True, scope="module")
def _below_the_level(adapter):
    if adapter.profile.at_level(LEVEL):
        level = adapter.profile.parity_level
        pytest.skip(f"{adapter.name} is at {level}: the since-marked v0.43 to v0.45 tests hold these commands")


def test_help_lists_the_v045_subcommands_and_options(cli):
    for leaf in LEAVES:
        *groups, name = leaf.split()
        listing = cli.local(*groups, "--help")
        assert (listing.returncode, listing.stderr) == (0, ""), leaf
        assert re.search(rf"^  {name}\s", listing.stdout, re.MULTILINE), listing.stdout
        own = cli.local(*groups, name, "--help")
        assert (own.returncode, own.stderr) == (0, ""), leaf
        assert f"USAGE: {own.program} {leaf}" in own.stdout, own.stdout
    root = cli.local("--help").stdout
    for group in ("update", "paste"):
        assert re.search(rf"^  {group}\s", root, re.MULTILINE), root
    for words, options in [
        (("session", "new"), ("--remote <remote>", "--origin-window <origin-window>")),
        (("session", "move"), ("--parent <parent>", "--index <index>", "--top-level")),
        (("session", "paste"), ("--stdin", "--pane-id <pane-id>")),
    ]:
        text = cli.local(*words, "--help").stdout
        for option in options:
            assert re.search(rf"^  {re.escape(option)}\s", text, re.MULTILINE), text
