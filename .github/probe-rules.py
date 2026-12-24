import sys

BASE = "crates/ngterm-gpui/src/html_overlay/webview2/page.rs"
RULES = {
    "no-hold": ("!navigation.reload\n            && self.same_document(url)", "self.same_document(url)"),
    "no-reload": ("            native.reload();\n        } else {\n            native.load_url(uri);",
                  "            native.load_url(uri);\n        } else {\n            native.load_url(uri);"),
}
if sys.argv[1] in RULES:
    old, new = RULES[sys.argv[1]]
    text = open(BASE, encoding="utf-8", newline="").read().replace("\r\n", "\n")
    assert text.count(old) == 1, (old, text.count(old))
    open(BASE, "w", encoding="utf-8", newline="").write(text.replace(old, new))
