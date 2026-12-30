"""ngterm runs on macOS, Linux and Windows, so its own texts name a machine or a computer, not a Mac."""

import re
from pathlib import Path

from agterm_conformance.rust_test_code import LITERAL, find_test_code, tokens

REPO = Path(__file__).resolve().parents[2]
MAC = re.compile(r"\bMacs?\b")
# A string's line continuation, which joins the words on both sides.
CONTINUED = re.compile(r"\\\n\s*")

# The texts that keep the Mac, each with the reason.
PERMITTED = {
    "a page on this Mac's loopback cannot be shown on another Mac": "a viewer compares the words of an agterm origin",
    "a text or document page cannot be shown on another Mac": "a viewer compares the words of an agterm origin",
    "a markdown, text or document page cannot be shown on another Mac": "a viewer compares the words of an older ngterm",
    "pages are not shown on this Mac": "a viewer sends it to an agterm origin, in upstream's words",
    "A Mac running upstream agterm": "the agterm app runs on macOS only",
    "me@mini.lan           Mac mini": "the name of a product, in the sample of remotes.conf",
}


def mac_texts(source: str) -> list[tuple[int, str]]:
    """The line and the text of each literal in `source` that names a Mac outside of a permitted text."""
    found = []
    for token in tokens(source):
        if token.kind != LITERAL:
            continue
        text = rest = CONTINUED.sub("", token.text)
        for permitted in PERMITTED:
            rest = rest.replace(permitted, "")
        if MAC.search(rest):
            found.append((token.line, text))
    return found


def test_a_text_that_names_a_mac_is_found():
    source = (
        '// this Mac\nconst A: &str = "shown on another Mac";\nconst B: &str = "take it on that \\\n    Mac";\n'
        'const C: &str = "on macOS";\nconst D: &str = "pages are not shown on this Mac";\n'
    )
    assert mac_texts(source) == [(2, '"shown on another Mac"'), (3, '"take it on that Mac"')]


def test_no_text_of_the_crates_names_a_mac():
    sources = sorted((REPO / "crates").glob("*/src/**/*.rs"))
    test_code = find_test_code(sources)
    texts = [
        f"{path.relative_to(REPO)}:{line}: {text[:200]}"
        for path in sources
        if "Mac" in (source := path.read_text())
        for line, text in mac_texts(source)
        if not test_code.covers(path, line)
    ]
    assert not texts, "say machine or computer, or add the text to PERMITTED with its reason:\n" + "\n".join(texts)


def test_each_permitted_text_is_in_the_crates():
    sources = [CONTINUED.sub("", path.read_text()) for path in (REPO / "crates").glob("*/src/**/*.rs")]
    assert [text for text in PERMITTED if not any(text in source for source in sources)] == []
