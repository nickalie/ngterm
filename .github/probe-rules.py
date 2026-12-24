import sys

PAGE = "crates/ngterm-gpui/src/html_overlay/webview2/page.rs"
RULES = {
    "no-wait": ("cfg!(windows) && state.refused == Some(navigation)", "false && state.refused == Some(navigation)"),
    "no-hold": ("!navigation.reload\n            && self.same_document(url)", "self.same_document(url)"),
    "no-reload": ("Some(native) if reload => native.reload(),", "Some(native) if reload => native.load_url(uri),"),
    "no-fragment": ("same_file(&address, &shown)", "address == shown"),
    "keep-refusal": ("|| state.latest.as_ref().is_some_and(Latest::shows_refusal)", ""),
}
old, new = RULES[sys.argv[1]]
text = open(PAGE, encoding="utf-8", newline="").read().replace("\r\n", "\n")
assert text.count(old) == 1, (old, text.count(old))
open(PAGE, "w", encoding="utf-8", newline="").write(text.replace(old, new))
