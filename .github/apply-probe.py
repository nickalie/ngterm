"""Adds the mutants and the log of the takers to the tree of the job."""
import pathlib

root = pathlib.Path("crates/ngterm-gpui/src/html_overlay/webview2")


def replace(name, old, new):
    path = root / name
    text = path.read_text(encoding="utf-8")
    assert text.count(old) == 1, (name, old, text.count(old))
    path.write_text(text.replace(old, new), encoding="utf-8", newline="\n")


anchor = """        .with_visible(false)
        .with_focused(false)
        .with_devtools(false)
        .with_incognito(private)"""
replace("native.rs", anchor, """        .with_visible(std::env::var("MUTANT").is_ok_and(|m| m == "visible"))
        .with_focused(std::env::var("MUTANT").is_ok_and(|m| m == "visible" || m == "focused"))
        .with_devtools(false)
        .with_incognito(private)""")
replace("native.rs", """    let made = (view.webview(), view.environment());
    let replaced""", """    if std::env::var("MUTANT").is_ok_and(|m| m == "host") {
        let host = std::ptr::with_exposed_provenance_mut(parent.cast_unsigned());
        unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(host) };
    }
    let made = (view.webview(), view.environment());
    let replaced""")
replace("native_tests.rs", "    let own = [0, std::process::id(), browser];\n", """    let own = [0, std::process::id(), browser];
    eprintln!("PROBE {suspect}: takers {takers:?} own {own:?} focus {focus:?} parent {parent:?}");
""")
