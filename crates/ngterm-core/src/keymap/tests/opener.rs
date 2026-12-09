//! Upstream's `KeymapTests` and `ControlKeymapTests` `open` cases.

use super::*;
use crate::hud::HudPosition;

fn openers(text: &str) -> (Vec<FileOpener>, Vec<KeymapDiagnostic>) {
    let (keymap, diagnostics) = parse(text);
    (keymap.openers().to_vec(), diagnostics)
}

fn rule<'a>(keymap: &'a Keymap, name: &str) -> Option<&'a str> {
    keymap
        .opener_for_file(name)
        .map(|opener| opener.command.command.as_str())
}

#[test]
fn an_open_line_parses_its_selector() {
    for (line, selector) in [
        ("open *.md view", OpenerSelector::Extension("md".into())),
        ("open *.MD view", OpenerSelector::Extension("md".into())),
        ("open Makefile view", OpenerSelector::Basename("Makefile".into())),
        ("open .env view", OpenerSelector::Basename(".env".into())),
    ] {
        let (openers, diagnostics) = openers(line);
        assert!(diagnostics.is_empty(), "{line}: {diagnostics:?}");
        assert_eq!(openers[0].selectors, [selector], "{line}");
    }
}

/// A file name never holds this OS's path separator, so a selector with one could never match.
#[test]
fn an_open_selector_with_a_backslash_is_refused_where_it_separates_paths() {
    let (openers, diagnostics) = openers(r"open docs\a.md view");
    if cfg!(windows) {
        assert!(openers.is_empty());
        let message = r"open selector 'docs\a.md' is neither *.ext nor a file name; line skipped";
        assert_eq!(diagnostics, [KeymapDiagnostic::new(1, message)]);
    } else {
        assert_eq!(openers.len(), 1);
        assert!(diagnostics.is_empty());
    }
}

#[test]
fn a_bad_open_line_is_diagnosed_and_skipped() {
    for (line, message) in [
        ("open", "open needs selectors and a shell line"),
        ("open *.md", "open '*.md' has no shell line"),
        (
            "open *.tar.gz view",
            "open selector '*.tar.gz' is neither *.ext nor a file name; line skipped",
        ),
        (
            "open md* view",
            "open selector 'md*' is neither *.ext nor a file name; line skipped",
        ),
        (
            "open docs/a.md view",
            "open selector 'docs/a.md' is neither *.ext nor a file name; line skipped",
        ),
        ("open *.md, view", "open '*.md,' has an empty selector; line skipped"),
        ("open *.md --repeat view", "open '*.md' takes no --repeat; line skipped"),
        ("open *.md cmd+e view", "open '*.md' takes no shortcut; line skipped"),
        (
            "open *.md --error-hud cmd+e view",
            "open '*.md' takes no shortcut; line skipped",
        ),
        (
            "open *.md --error-pane left view",
            "open '*.md' requires --error-hud for error placement options",
        ),
        (
            "open *.md --error-bogus view",
            "open '*.md' has unknown option '--error-bogus'",
        ),
        (
            "open *.md view {AGT_SESSION_PWD}",
            "open '*.md' shell text is run as written, so {AGT_...} is not expanded; use \"$AGT_PATH\" and $AGT_*; \
             line skipped",
        ),
    ] {
        let (openers, diagnostics) = openers(line);
        assert!(openers.is_empty(), "{line}");
        assert_eq!(diagnostics, [KeymapDiagnostic::new(1, message)], "{line}");
    }
}

#[test]
fn a_shell_expansion_of_an_agt_variable_is_kept() {
    for line in [
        r#"open *.md view "${AGT_PATH}""#,
        "open *.md view ${AGT_PANE} $AGT_PATH",
    ] {
        let (openers, diagnostics) = openers(line);
        assert!(diagnostics.is_empty(), "{line}: {diagnostics:?}");
        assert_eq!(openers[0].command.command, line["open *.md ".len()..]);
    }
}

#[test]
fn a_later_open_line_takes_a_repeated_selector_and_the_earlier_line_is_diagnosed() {
    let (keymap, diagnostics) = parse("open *.md,*.txt first\nopen *.md second\nopen *.txt third\n");
    let lines: Vec<usize> = keymap.openers().iter().map(|opener| opener.line).collect();
    assert_eq!(lines, [2, 3]);
    assert_eq!(rule(&keymap, "a.md"), Some("second"));
    assert_eq!(rule(&keymap, "a.txt"), Some("third"));
    assert_eq!(
        diagnostics,
        [
            KeymapDiagnostic::new(1, "open selector '*.md' is taken by line 2; selector dropped"),
            KeymapDiagnostic::new(1, "open selector '*.txt' is taken by line 3; selector dropped"),
        ]
    );
}

#[test]
fn a_partly_taken_line_keeps_its_other_selectors() {
    let (keymap, diagnostics) = parse("open *.md,*.txt first\nopen *.md second\n");
    assert_eq!(rule(&keymap, "a.txt"), Some("first"));
    assert_eq!(rule(&keymap, "a.md"), Some("second"));
    assert_eq!(diagnostics.len(), 1);
}

#[test]
fn an_opener_matches_a_basename_before_an_extension() {
    let (keymap, _) = parse("open README.md exact\nopen *.md byext\n");
    assert_eq!(rule(&keymap, "README.md"), Some("exact"));
    assert_eq!(rule(&keymap, "readme.md"), Some("byext"));
    assert_eq!(rule(&keymap, "NOTES.MD"), Some("byext"));
    assert_eq!(rule(&keymap, "Makefile"), None);
    assert_eq!(rule(&keymap, "a.txt"), None);
    assert_eq!(rule(&keymap, ".md"), None);
}

#[test]
fn an_open_line_carries_failure_options_and_keeps_its_shell_text_verbatim() {
    let (keymap, diagnostics) = parse(r#"open *.md --error-hud --error-position top-right view "$AGT_PATH" # note"#);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let opener = &keymap.openers()[0];
    assert_eq!(opener.command.name, "*.md");
    assert_eq!(opener.command.command, r#"view "$AGT_PATH""#);
    assert!(opener.command.error_hud);
    assert_eq!(opener.command.error_position, HudPosition::TopRight);
    assert!(keymap.commands().is_empty());
}

#[test]
fn the_listing_carries_open_rules_and_omits_the_key_without_them() {
    let (keymap, _) = parse("open *.md,README mdview \"$AGT_PATH\"\n");
    let payload = project(&keymap, &[], "/tmp/keymap.conf", None);
    assert_eq!(
        serde_json::to_value(&payload.openers).unwrap(),
        serde_json::json!([{"selectors": ["*.md", "README"], "command": "mdview \"$AGT_PATH\"", "line": 1}])
    );
    let (paneled, _) =
        parse("open *.md --error-hud mdview\nopen *.txt --error-position top --error-pane left --error-hud tv\n");
    let payload = project(&paneled, &[], "/tmp/k", None);
    assert_eq!(
        serde_json::to_value(&payload.openers).unwrap(),
        serde_json::json!([
            {"selectors": ["*.md"], "command": "mdview", "line": 1, "errorHud": true, "errorPosition": "center"},
            {"selectors": ["*.txt"], "command": "tv", "line": 2, "errorHud": true, "errorPosition": "top-center",
             "errorPane": "left"},
        ])
    );
    let none = project(&Keymap::empty(&ShippedDefaults::upstream()), &[], "/tmp/k", None);
    assert!(!serde_json::to_string(&none).unwrap().contains("openers"));
}
