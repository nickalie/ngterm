//! Upstream's `TextPageTests.swift`.

use super::*;

#[test]
fn the_text_stays_inert_and_the_policy_loads_nothing() {
    let source = "</pre><script>alert(1)</script> <img src=x onerror=y> <iframe src=a> & \"q\" 'a'";
    let html = html(source, Some("swift"), Some(3), "p{}", &PageState::default());
    assert!(!html.contains("<script>"));
    assert!(!html.contains("<img"));
    assert!(!html.contains("<iframe"));
    assert!(html.contains(
        "&lt;/pre&gt;&lt;script&gt;alert(1)&lt;/script&gt; &lt;img src=x onerror=y&gt; &lt;iframe src=a&gt; &amp; \
         &quot;q&quot; &#39;a&#39;"
    ));
    assert!(html.contains("content=\"default-src 'none'; style-src 'unsafe-inline'\""));
    assert!(!html.contains("img-src"));
    assert!(html.contains("<div id=\"ngterm-text\" hidden data-language=\"swift\" data-line=\"3\">"));
    assert!(html.contains("<style>p{}</style>"));
}

// regression (upstream): a quote or bracket fused with a combining mark is one Character and skipped escaping
#[test]
fn a_metacharacter_followed_by_a_combining_mark_is_still_escaped() {
    let html = html("<\u{301}b> \"\u{301}", None, None, "", &PageState::default());
    assert!(html.contains("&lt;\u{301}b&gt; &quot;\u{301}"));
}

#[test]
fn no_language_or_line_leaves_the_attributes_out() {
    assert!(html("x", None, None, "", &PageState::default()).contains("<div id=\"ngterm-text\" hidden>x</div>"));
}

// regression (upstream): a newline right after <pre> is dropped by the parser and shifted every line number
#[test]
fn a_leading_blank_line_survives_in_the_holder() {
    let html = html("\n\nfunc a()", None, None, "", &PageState::default());
    assert!(html.contains("<div id=\"ngterm-text\" hidden>\n\nfunc a()</div>"));
    assert!(!html.contains("<pre"));
}

#[test]
fn text_over_the_highlight_cap_renders_plain() {
    let at_cap = "a".repeat(MAX_HIGHLIGHT_BYTES);
    let over_cap = format!("{at_cap}é");
    assert!(html(&at_cap, Some("go"), None, "", &PageState::default()).contains("data-language=\"go\""));
    assert!(!html(&over_cap, Some("go"), None, "", &PageState::default()).contains("data-language"));
}

#[test]
fn mapped_files_get_their_language() {
    let cases = [
        ("a.swift", "swift"),
        ("a.go", "go"),
        ("a.py", "python"),
        ("a.rb", "ruby"),
        ("a.rs", "rust"),
        ("a.js", "javascript"),
        ("a.mjs", "javascript"),
        ("a.cjs", "javascript"),
        ("a.ts", "typescript"),
        ("a.c", "c"),
        ("a.h", "c"),
        ("a.cc", "cpp"),
        ("a.cpp", "cpp"),
        ("a.cxx", "cpp"),
        ("a.hpp", "cpp"),
        ("a.m", "objectivec"),
        ("a.mm", "objectivec"),
        ("a.java", "java"),
        ("a.kt", "kotlin"),
        ("a.kts", "kotlin"),
        ("a.cs", "csharp"),
        ("a.php", "php"),
        ("a.pl", "perl"),
        ("a.pm", "perl"),
        ("a.lua", "lua"),
        ("a.r", "r"),
        ("a.sql", "sql"),
        ("a.css", "css"),
        ("a.scss", "scss"),
        ("a.less", "less"),
        ("a.graphql", "graphql"),
        ("a.sh", "bash"),
        ("a.bash", "bash"),
        ("a.zsh", "bash"),
        ("a.json", "json"),
        ("a.jsonl", "jsonl"),
        ("/x/A.NDJSON", "jsonl"),
        ("a.yaml", "yaml"),
        ("a.yml", "yaml"),
        ("a.toml", "ini"),
        ("a.ini", "ini"),
        ("a.cfg", "ini"),
        ("a.conf", "ini"),
        ("a.xml", "xml"),
        ("a.plist", "xml"),
        ("a.diff", "diff"),
        ("a.patch", "diff"),
        ("a.mk", "makefile"),
        ("a.vb", "vbnet"),
        ("/x/Makefile", "makefile"),
        ("/x/GNUmakefile", "makefile"),
        ("/x/.bashrc", "bash"),
        ("/x/.zshrc", "bash"),
        ("/x/.profile", "bash"),
        ("/x/.bash_profile", "bash"),
        ("/x/.zprofile", "bash"),
        ("/x/.gitconfig", "ini"),
        ("/x/.editorconfig", "ini"),
        ("/x/MAIN.GO", "go"),
        ("/x/y/Lib.Swift", "swift"),
    ];
    for (path, expected) in cases {
        assert_eq!(language(path), Some(expected), "{path}");
        assert!(is_eligible(path), "{path}");
    }
}

#[test]
fn the_extensions_upstream_added_get_their_language() {
    let cases = [
        ("a.jsx", "javascript"),
        ("a.tsx", "typescript"),
        ("a.mts", "typescript"),
        ("a.cts", "typescript"),
        ("a.hh", "cpp"),
        ("a.hxx", "cpp"),
        ("a.c++", "cpp"),
        ("a.h++", "cpp"),
        ("a.gql", "graphql"),
        ("a.jsonc", "json"),
        ("a.mak", "makefile"),
        ("a.gemspec", "ruby"),
        ("a.podspec", "ruby"),
        ("a.pyi", "python"),
        ("a.pyw", "python"),
        ("a.wat", "wasm"),
    ];
    for (path, expected) in cases {
        assert_eq!(language(path), Some(expected), "{path}");
        assert!(is_eligible(path), "{path}");
    }
}

#[test]
fn plain_files_are_eligible_with_no_language() {
    for path in [
        "a.txt",
        "a.TEXT",
        "a.log",
        "a.out",
        "a.csv",
        "a.tsv",
        "a.env",
        "/x/Cargo.lock",
        "/x/Dockerfile",
        "/x/LICENSE",
        "/x/README",
        "/x/CHANGELOG",
        "/x/Procfile",
        "/x/.gitignore",
        "/x/.env",
        "a.dart",
        "a.scala",
        "a.sc",
        "a.groovy",
        "a.gradle",
        "a.ex",
        "a.exs",
        "a.erl",
        "a.hrl",
        "a.hs",
        "a.clj",
        "a.cljs",
        "a.edn",
        "a.zig",
        "a.nim",
        "a.jl",
        "a.ml",
        "a.mli",
        "a.fs",
        "a.fsx",
        "a.elm",
        "a.vue",
        "a.svelte",
        "a.astro",
        "a.sass",
        "a.fish",
        "a.ps1",
        "a.psm1",
        "a.bat",
        "a.cmd",
        "a.cmake",
        "a.nix",
        "a.tf",
        "a.tfvars",
        "a.hcl",
        "a.proto",
        "a.sol",
        "a.properties",
        "a.s",
        "a.asm",
        "a.tex",
    ] {
        assert_eq!(language(path), None, "{path}");
        assert!(is_eligible(path), "{path}");
    }
}

#[test]
fn other_files_are_not_text_pages() {
    for path in [
        "a.md",
        "a.markdown",
        "a.html",
        "a.htm",
        "a.svg",
        "a.png",
        "a.pdf",
        "a.app",
        "a.command",
        "a.zip",
        "a.wasm",
        "/x/makefile",
        "/x/license",
        "/x/noext",
        "/x/dir/",
        "",
    ] {
        assert!(!is_eligible(path), "{path}");
    }
}

#[test]
fn a_windows_path_is_named_by_its_last_component() {
    if cfg!(windows) {
        assert_eq!(language("C:\\src\\main.go"), Some("go"));
        assert!(is_eligible("C:\\src\\Makefile"));
    }
}

#[test]
fn validate_accepts_utf8_and_refuses_binaries() {
    assert_eq!(validate("héllo\n".as_bytes().to_vec()).as_deref(), Some("héllo\n"));
    assert_eq!(validate(Vec::new()).as_deref(), Some(""));
    assert!(validate(vec![0xEF, 0xBB, 0xBF, 0x61]).is_some());
    assert_eq!(validate(vec![0x61, 0x00, 0x62]), None);
    assert_eq!(validate(vec![0xFF, 0xFE, 0x61]), None);
    assert_eq!(validate(vec![0x61, 0xC3]), None);
}

/// Foundation's UTF-8 decoding, which upstream reads each file with, drops one mark at the start and no other.
#[test]
fn only_one_mark_at_the_start_of_the_file_goes() {
    for (file, text) in [
        ("\u{FEFF}a\n", "a\n"),
        ("a\n", "a\n"),
        ("\u{FEFF}", ""),
        ("\u{FEFF}\u{FEFF}a", "\u{FEFF}a"),
        ("a\u{FEFF}b\n\u{FEFF}c", "a\u{FEFF}b\n\u{FEFF}c"),
        ("\n\u{FEFF}a", "\n\u{FEFF}a"),
    ] {
        assert_eq!(decoded(file.into()).as_deref(), Some(text), "{file:?}");
        assert_eq!(validate(file.into()).as_deref(), Some(text), "{file:?}");
    }
    assert_eq!(decoded(vec![0xEF, 0xBB, 0xBF, 0xFF]), None);
}

#[test]
fn a_page_of_a_marked_file_is_the_page_of_the_file_without_the_mark() {
    let expanded = PageState {
        expand: true,
        ..PageState::default()
    };
    let patch = "--- a.rs\n+++ a.rs\n@@ -1 +1 @@\n-a\n+b\n";
    for (path, file, state, mark_of_line_one) in [
        ("a.txt", "one\ntwo\n", PageState::default(), ">one\n"),
        ("a.rs", "fn a() {}\n", PageState::default(), ">fn a()"),
        ("a.diff", patch, PageState::default(), "&quot;line&quot;:0"),
        ("a.jsonl", "{\"a\":1}\n{\"b\":2}\n", expanded, "data-records=\"0,3,6\""),
    ] {
        let page = |file: &str| html(&validate(file.into()).unwrap(), language(path), None, "", &state);
        let plain = page(file);
        assert!(plain.contains(mark_of_line_one), "{path}: {plain}");
        assert_eq!(page(&format!("\u{FEFF}{file}")), plain, "{path}");
    }
}

/// Upstream's `onlyLogAndOutFilesAreLogs`.
#[test]
fn only_log_and_out_files_are_logs() {
    for (path, log) in [
        ("a.log", true),
        ("/x/y/APP.LOG", true),
        ("a.out", true),
        ("a.txt", false),
        ("a.log.gz", false),
        ("/x/log", false),
        ("a.swift", false),
    ] {
        assert_eq!(is_log(path), log, "{path}");
    }
}

/// Upstream's `aLogPageCarriesItsStateInsteadOfALine`.
#[test]
fn a_log_page_carries_its_state_instead_of_a_line() {
    let log = TextLogState {
        following: true,
        report: TextLogReport {
            lines: 2,
            clipped: true,
            waiting: true,
            unreadable: true,
        },
    };
    let state = PageState {
        log: Some(&log),
        anchor: None,
        ..PageState::default()
    };
    let html = html("a\nb\n", None, Some(7), "", &state);
    assert!(html.contains(
        "<div id=\"ngterm-text\" hidden data-log data-following=\"true\" data-clipped data-waiting data-unreadable>"
    ));
    assert!(!html.contains("data-line"));
}

/// Upstream's `aPausedLogPageOmitsTheUnsetFlags`.
#[test]
fn a_paused_log_page_omits_the_unset_flags() {
    let log = TextLogState::new(TextLog {
        tail: 50,
        follow: false,
    });
    let state = PageState {
        log: Some(&log),
        anchor: None,
        ..PageState::default()
    };
    assert!(
        html("a", None, None, "", &state)
            .contains("<div id=\"ngterm-text\" hidden data-log data-following=\"false\">a</div>")
    );
}

/// Upstream's `aRebuiltPageCarriesOnlyAFiniteAnchor`, the anchor spelled as Swift's `Double` prints it.
#[test]
fn a_rebuilt_page_carries_only_a_finite_anchor() {
    let paused = TextLogState::default();
    let at = |log: Option<&TextLogState>, line: Option<i64>, anchor: Option<f64>| {
        html(
            "a",
            None,
            line,
            "",
            &PageState {
                log,
                anchor,
                ..PageState::default()
            },
        )
    };
    assert!(at(Some(&paused), None, Some(240.5)).contains("data-anchor=\"240.5\""));
    assert!(at(None, Some(3), Some(80.0)).contains("data-line=\"3\" data-anchor=\"80.0\""));
    assert!(!at(Some(&paused), None, Some(f64::INFINITY)).contains("data-anchor"));
    assert!(!at(Some(&paused), None, Some(f64::NAN)).contains("data-anchor"));
    assert!(!at(None, None, None).contains("data-anchor"));
}

/// The log constants are upstream's.
#[test]
fn the_log_limits_are_upstreams() {
    assert_eq!(
        (DEFAULT_TAIL, MAX_TAIL, MAX_TAIL_BYTES),
        (5_000, 100_000, 2 * 1024 * 1024)
    );
}

/// A built log document carries its build generation for the renderer's ready report to echo (a fix over upstream).
#[test]
fn a_built_log_page_carries_its_load() {
    let log = TextLogState::default();
    let state = PageState {
        log: Some(&log),
        anchor: Some(4.0),
        load: Some(7),
        ..PageState::default()
    };
    assert!(html("a", None, None, "", &state).contains(" data-anchor=\"4.0\" data-load=\"7\">a</div>"));
    assert!(!html("a", None, None, "", &PageState::default()).contains("data-load"));
}

/// Upstream's `aPageCarriesItsSearchWithTheQueryEscaped`.
#[test]
fn a_page_carries_its_search_with_the_query_escaped() {
    let search = SearchState {
        query: "\"><x>".to_owned(),
        revision: 4,
        current: 2,
    };
    let state = PageState {
        search: Some(&search),
        ..PageState::default()
    };
    assert!(html("a", None, None, "", &state).contains(
        "<div id=\"ngterm-text\" hidden data-revision=\"4\" data-query=\"&quot;&gt;&lt;x&gt;\" data-current=\"2\">"
    ));
}

/// Upstream's `aClosedSearchCarriesOnlyItsRevision`.
#[test]
fn a_closed_search_carries_only_its_revision() {
    let closed = SearchState {
        query: String::new(),
        revision: 5,
        current: 0,
    };
    let state = PageState {
        search: Some(&closed),
        ..PageState::default()
    };
    assert!(html("a", None, None, "", &state).contains("<div id=\"ngterm-text\" hidden data-revision=\"5\">"));
    assert!(!html("a", None, None, "", &PageState::default()).contains("data-revision"));
}

/// The renderer takes the holder away, so the search field's selection is on the element that stays.
#[test]
fn a_rebuilt_page_carries_the_selection_of_its_search_field() {
    let state = PageState {
        caret: Some(Caret { start: 1, end: 3 }),
        ..PageState::default()
    };
    assert!(html("a", None, None, "", &state).contains("<main id=\"ngterm-page\" data-caret=\"1,3\"></main>"));
    assert!(!html("a", None, None, "", &PageState::default()).contains("data-caret"));
}

fn with_change(change: usize) -> PageState<'static> {
    PageState {
        change: Some(change),
        ..PageState::default()
    }
}

/// Upstream's `aDiffIsMarkedPastTheHighlightCapWithTheChangeItReopensOn`.
#[test]
fn a_diff_is_marked_past_the_highlight_cap_with_the_change_it_reopens_on() {
    let over_cap = "a".repeat(MAX_HIGHLIGHT_BYTES + 1);
    let built = html(&over_cap, Some("diff"), None, "", &with_change(4));
    assert!(built.contains("hidden data-diff data-change=\"4\">"));
    assert!(!built.contains("data-language"));
    assert!(!html("x", Some("diff"), None, "", &with_change(0)).contains("data-change"));
}

/// Upstream's `onlyAPlainDiffPageIsMarked`.
#[test]
fn only_a_plain_diff_page_is_marked() {
    let log = TextLogState {
        following: true,
        ..TextLogState::default()
    };
    let state = PageState {
        log: Some(&log),
        ..with_change(2)
    };
    let built = html("x", Some("diff"), None, "", &state);
    assert!(!built.contains("data-diff"));
    assert!(!built.contains("data-change"));
    assert!(!html("x", Some("go"), None, "", &with_change(2)).contains("data-diff"));
}

/// Upstream's `isDiffFollowsTheExtension`.
#[test]
fn is_diff_follows_the_extension() {
    for (path, expected) in [
        ("a.diff", true),
        ("/x/b.PATCH", true),
        ("a.txt", false),
        ("a.go", false),
        ("diff", false),
    ] {
        assert_eq!(is_diff(path), expected, "{path}");
    }
}

fn languages(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(path, language)| ((*path).to_owned(), (*language).to_owned()))
        .collect()
}

/// Upstream's `aDiffMapsEachHeaderPathToItsLanguage`: up to a tab, a quoted path looked up bare, an unknown language
/// and `/dev/null` left out.
#[test]
fn a_diff_maps_each_header_path_to_its_language() {
    let text = "diff --git a/main.go b/main.go\n--- a/main.go\n+++ b/main.go\n--- /dev/null\n\
                +++ \"b/odd name.py\"\n--- old.sql\t2026-11-06 10:00:00\n+++ notes.unknown";
    assert_eq!(
        diff_languages(text),
        languages(&[
            ("a/main.go", "go"),
            ("b/main.go", "go"),
            ("\"b/odd name.py\"", "python"),
            ("old.sql", "sql"),
        ])
    );
}

/// Upstream's `aCRLFDiffMapsItsHeaderPaths`.
#[test]
fn a_crlf_diff_maps_its_header_paths() {
    assert_eq!(
        diff_languages("diff --git a/x.go b/x.go\r\n--- a/x.go\r\n+++ b/x.go\r\n"),
        languages(&[("a/x.go", "go"), ("b/x.go", "go")])
    );
}

/// Upstream's `aColoredDiffMapsItsHeaderPathsWithoutTheEscapes`.
#[test]
fn a_colored_diff_maps_its_header_paths_without_the_escapes() {
    let text = "\u{1b}[1mdiff --git a/x.go b/x.go\u{1b}[m\n\u{1b}[1m--- a/x.go\u{1b}[m\n\u{1b}[1m+++ b/x.go\u{1b}[m\n";
    assert_eq!(diff_languages(text), languages(&[("a/x.go", "go"), ("b/x.go", "go")]));
}

/// Upstream's `aDiffUnderTheHighlightCapCarriesItsFileLanguages`: sorted keys, escaped; not past the cap, on another
/// language or with no header.
#[test]
fn a_diff_under_the_highlight_cap_carries_its_file_languages() {
    let text = "--- a/x.go\n+++ b/x.go\n@@ -1 +1 @@\n-a\n+b\n";
    let over_cap = format!("{text}{}", " x\n".repeat(MAX_HIGHLIGHT_BYTES / 3 + 1));
    let none = PageState::default();
    assert!(
        html(text, Some("diff"), None, "", &none)
            .contains("data-files=\"{&quot;a/x.go&quot;:&quot;go&quot;,&quot;b/x.go&quot;:&quot;go&quot;}\"")
    );
    assert!(!html(&over_cap, Some("diff"), None, "", &none).contains("data-files"));
    assert!(!html(text, Some("go"), None, "", &none).contains("data-files"));
    assert!(!html("-a\n+b\n", Some("diff"), None, "", &none).contains("data-files"));
}

/// Upstream's `aWrappedPageIsMarkedAndAnUnwrappedOneIsNot`.
#[test]
fn a_wrapped_page_is_marked_and_an_unwrapped_one_is_not() {
    let log = TextLogState::new(TextLog { tail: 10, follow: true });
    let wrapped = PageState {
        wrap: true,
        ..PageState::default()
    };
    let wrapped_log = PageState {
        log: Some(&log),
        ..wrapped
    };

    assert!(html("x", None, None, "", &wrapped).contains("hidden data-wrap>"));
    assert!(html("x", None, None, "", &wrapped_log).contains("data-wrap"));
    assert!(!html("x", None, None, "", &PageState::default()).contains("data-wrap"));
}

/// Upstream's `String(query.prefix(TextSearch.maxQuery))`: the cut counts grapheme clusters, so a decomposed
/// character at the limit stays whole.
#[test]
fn a_query_is_cut_by_grapheme_clusters() {
    let query = format!("{}e\u{301}x", "a".repeat(MAX_QUERY - 1));
    assert_eq!(cut_query(&query), format!("{}e\u{301}", "a".repeat(MAX_QUERY - 1)));
    assert_eq!(cut_query("short"), "short");
}

/// One grapheme cluster has no length limit, so the cut also stops on the cluster that would pass the byte budget.
#[test]
fn a_query_is_cut_before_the_cluster_that_passes_the_byte_budget() {
    let long_cluster = format!("e{}", "\u{301}".repeat(MAX_QUERY_BYTES));
    assert_eq!(cut_query(&format!("ab{long_cluster}c")), "ab");
    let wide = "\u{1F600}".repeat(MAX_QUERY);
    assert_eq!(cut_query(&wide).len(), MAX_QUERY_BYTES);
}

fn sections(pairs: &[(&str, usize)]) -> Vec<DiffSection> {
    pairs
        .iter()
        .map(|(path, line)| DiffSection {
            line: *line,
            path: (*path).to_owned(),
        })
        .collect()
}

/// Upstream's `aGitDiffListsEveryFileSectionInPatchOrder`.
#[test]
fn a_git_diff_lists_every_file_section_in_patch_order() {
    let text = "diff --git a/main.go b/main.go\nindex 1..2 100644\n--- a/main.go\n+++ b/main.go\n@@ -1 +1 @@\n-a\n+b\n\
                diff --git a/new.py b/new.py\nnew file mode 100644\n--- /dev/null\n+++ b/new.py\n@@ -0,0 +1 @@\n+x\n\
                diff --git a/gone.sql b/gone.sql\ndeleted file mode 100644\n--- a/gone.sql\n+++ /dev/null\n\
                @@ -1 +0,0 @@\n-y\n\
                diff --git a/old.txt b/moved.txt\nsimilarity index 100%\nrename from old.txt\nrename to moved.txt\n\
                diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n\
                diff --git a/logo.png b/logo.png\nBinary files a/logo.png and b/logo.png differ";
    assert_eq!(
        diff_sections(text),
        sections(&[
            ("main.go", 0),
            ("new.py", 7),
            ("gone.sql", 13),
            ("moved.txt", 19),
            ("run.sh", 23),
            ("logo.png", 26)
        ])
    );
}

/// Upstream's `aChangedRowThatReadsLikeAHeaderIsNoSection`.
#[test]
fn a_changed_row_that_reads_like_a_header_is_no_section() {
    let text = "--- a/x.md\n+++ b/x.md\n@@ -1,2 +1,2 @@\n keep\n--- old rule\n+++ new rule\ndiff --git a/y b/y\n\
                --- a/y\n+++ b/y\n@@ -1 +1 @@\n-1\n+2";
    assert_eq!(diff_sections(text), sections(&[("b/x.md", 0), ("y", 6)]));
}

/// Upstream's `aPlainUnifiedDiffKeepsItsPathsAndDropsTheTimestamps`.
#[test]
fn a_plain_unified_diff_keeps_its_paths_and_drops_the_timestamps() {
    let text = "--- old/a.c\t2026-11-06 10:00:00\n+++ new/a.c\t2026-11-06 10:05:00\n@@ -1 +1 @@\n-a\n+b\n\
                --- old/b.c\t2026-11-06 10:00:00\n+++ new/b.c\t2026-11-06 10:05:00\n@@ -1 +1 @@\n-c\n+d";
    assert_eq!(diff_sections(text), sections(&[("new/a.c", 0), ("new/b.c", 5)]));
}

/// Upstream's `aDashedRowWithNoPlusRowAfterItOpensNoSection`.
#[test]
fn a_dashed_row_with_no_plus_row_after_it_opens_no_section() {
    assert!(diff_sections("subject\n--- \nnot a header\n").is_empty());
    assert!(diff_sections("--- a/x").is_empty());
}

/// Upstream's `aQuotedPathIsUnquoted`.
#[test]
fn a_quoted_path_is_unquoted() {
    let text = "diff --git \"a/odd name.py\" \"b/odd name.py\"\n--- \"a/odd name.py\"\n+++ \"b/odd name.py\"\n\
                diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"\n--- \"a/caf\\303\\251.txt\"\n\
                +++ \"b/caf\\303\\251.txt\"";
    assert_eq!(diff_sections(text), sections(&[("odd name.py", 0), ("café.txt", 3)]));
}

/// Git's named escapes decode, an escaped quote or backslash is itself, and a path missing its closing quote keeps
/// what it holds.
#[test]
fn a_quoted_path_decodes_named_escapes_and_survives_a_missing_quote() {
    assert_eq!(unquoted("\"a\\tb\\n\\\"c\\\\\" rest"), ("a\tb\n\"c\\".to_owned(), 13));
    assert_eq!(unquoted("\"x\\777y"), ("x7y".to_owned().replace('7', "777"), 7));
    assert_eq!(unquoted("\"open"), ("open".to_owned(), 5));
    assert_eq!(unquoted("\"end\\"), ("end\\".to_owned(), 5));
}

/// Upstream's `aNoPrefixGitDiffKeepsItsPaths`.
#[test]
fn a_no_prefix_git_diff_keeps_its_paths() {
    let text =
        "diff --git b/x.go b/x.go\n--- b/x.go\n+++ b/x.go\ndiff --git y.go y.go\nold mode 100644\nnew mode 100755\n";
    assert_eq!(diff_sections(text), sections(&[("b/x.go", 0), ("y.go", 3)]));
}

/// Upstream's `aCRLFOrColoredDiffListsItsSections`.
#[test]
fn a_crlf_or_colored_diff_lists_its_sections() {
    assert_eq!(
        diff_sections("diff --git a/x.go b/x.go\r\n--- a/x.go\r\n+++ b/x.go\r\n"),
        sections(&[("x.go", 0)])
    );
    let colored =
        "\u{1B}[1mdiff --git a/x.go b/x.go\u{1B}[m\n\u{1B}[1m--- a/x.go\u{1B}[m\n\u{1B}[1m+++ b/x.go\u{1B}[m\n";
    assert_eq!(diff_sections(colored), sections(&[("x.go", 0)]));
}

/// Upstream's `aLoneCarriageReturnStartsALineAsTheParsedPageDoes`: the page numbers lines after HTML turned every CR
/// into a line break.
#[test]
fn a_lone_carriage_return_starts_a_line_as_the_parsed_page_does() {
    let text = "--- a/x\n+++ b/x\n@@ -1,2 +1 @@\n-a\rb\n+c\ndiff --git a/y b/y\nold mode 100644\n";
    assert_eq!(diff_sections(text), sections(&[("b/x", 0), ("y", 6)]));
}

/// Upstream's `anUnrenamedPathHoldingASpacedBPrefixKeepsItsWholeName`.
#[test]
fn an_unrenamed_path_holding_a_spaced_b_prefix_keeps_its_whole_name() {
    let text = "diff --git a/docs b/run.sh b/docs b/run.sh\nold mode 100644\nnew mode 100755\n\
                diff --git a/x b/y.bin b/x b/y.bin\nBinary files a/x b/y.bin and b/x b/y.bin differ\n";
    assert_eq!(diff_sections(text), sections(&[("docs b/run.sh", 0), ("x b/y.bin", 3)]));
}

/// A renamed path with spaces splits at the last ` b/`, and a row with no space names one path twice.
#[test]
fn a_renamed_spaced_path_splits_at_the_last_b_prefix() {
    let text = "diff --git a/my old.txt b/my new.txt\nrename from my old.txt\nrename to my new.txt\n\
                diff --git lone\nold mode 100644\ndiff --git x.c y.c\nold mode 100644\n";
    assert_eq!(
        diff_sections(text),
        sections(&[("my new.txt", 0), ("lone", 3), ("y.c", 5)])
    );
}

/// Upstream's `aRenameWithOnlyItsDestinationQuotedIsUnquoted`.
#[test]
fn a_rename_with_only_its_destination_quoted_is_unquoted() {
    let text = "diff --git a/old.txt \"b/caf\\303\\251.txt\"\nsimilarity index 100%\nrename from old.txt\n\
                rename to \"caf\\303\\251.txt\"\n";
    assert_eq!(diff_sections(text), sections(&[("café.txt", 0)]));
}

/// A `diff` row of another tool closes the open git section, a hunk's `\ No newline` row is no line of it, and a hunk
/// header naming no counts covers one line each side.
#[test]
fn a_foreign_diff_row_closes_the_git_section_and_a_no_newline_row_is_skipped() {
    let text = "diff --git a/x b/x\ndiff -r a b\n--- a/z\n+++ b/z\n@@ -1 +1 @@\n-1\n\\ No newline at end of file\n+2\n\
                --- a/w\n+++ b/w\n@@ -1,99999999999999999999 +1 @@\n";
    assert_eq!(diff_sections(text), sections(&[("x", 0), ("b/z", 2), ("b/w", 8)]));
    assert_eq!(hunk_counts("@@ -1,0 +0,0 @@ fn"), Some((0, 0)));
    assert_eq!(hunk_counts("@@ -x +1 @@"), None);
    assert_eq!(hunk_counts("@@ -1, +1 @@"), None);
    assert_eq!(hunk_counts("@@ -1 +1"), None);
}

/// Upstream's `aDiffCarriesItsSectionsPastTheHighlightCap`, with ngterm's JSON, which leaves `/` unescaped.
#[test]
fn a_diff_carries_its_sections_past_the_highlight_cap() {
    let none = PageState::default();
    let text = "--- a/x.go\n+++ b/x.go\n@@ -1 +1 @@\n-a\n+b\n";
    let over_cap = format!("{text}{}", " x\n".repeat(MAX_HIGHLIGHT_BYTES / 3 + 1));
    let sections = "data-sections=\"[{&quot;line&quot;:0,&quot;path&quot;:&quot;b/x.go&quot;}]\"";
    assert!(html(text, Some("diff"), None, "", &none).contains(sections));
    assert!(html(&over_cap, Some("diff"), None, "", &none).contains(sections));
    assert!(!html(text, Some("go"), None, "", &none).contains("data-sections"));
    assert!(!html("-a\n+b\n", Some("diff"), None, "", &none).contains("data-sections"));
}

/// Upstream's `entered` and `file`: a rebuilt diff page keeps the step's origin and the file it showed.
#[test]
fn a_rebuilt_diff_page_carries_the_entered_change_and_the_kept_file() {
    let kept = PageState {
        change: Some(3),
        entered: true,
        file: Some(2),
        ..PageState::default()
    };
    assert!(
        html("x", Some("diff"), None, "", &kept).contains("data-diff data-change=\"3\" data-entered data-file=\"2\"")
    );
    let unset = PageState {
        file: Some(0),
        ..PageState::default()
    };
    let built = html("x", Some("diff"), None, "", &unset);
    assert!(!built.contains("data-entered") && !built.contains("data-file="));
    assert!(!html("x", Some("go"), None, "", &kept).contains("data-file"));
}

/// Upstream's `TextFiles.maxPath`: a path between machines is cut by characters.
#[test]
fn a_files_path_is_cut_to_its_bound_in_characters() {
    let files = |path: String| TextFiles {
        count: 1,
        current: 1,
        path,
    };
    let long = "é".repeat(TextFiles::MAX_PATH + 1);
    assert_eq!(files(long).bounded().path, "é".repeat(TextFiles::MAX_PATH));
    assert_eq!(files("a.go".to_owned()).bounded().path, "a.go");
}

/// Upstream's `grammarHighlightsJSONLinesAsJSON`.
#[test]
fn grammar_highlights_json_lines_as_json() {
    for (path, expected) in [
        ("a.jsonl", Some("json")),
        ("/x/A.NDJSON", Some("json")),
        ("a.json", Some("json")),
        ("a.swift", Some("swift")),
        ("a.txt", None),
    ] {
        assert_eq!(grammar(path), expected, "{path}");
    }
}

/// Upstream's `aJSONLinesPageShowsTheFileAsWritten`.
#[test]
fn a_json_lines_page_shows_the_file_as_written() {
    let html = html(
        "{\"a\":\"<b>\"}\nraw\n",
        Some("jsonl"),
        Some(2),
        "",
        &PageState::default(),
    );

    assert!(html.contains(r#"<div id="ngterm-text" hidden data-jsonl data-language="json" data-line="2">"#));
    assert!(html.contains("{&quot;a&quot;:&quot;&lt;b&gt;&quot;}\nraw\n</div>"));
    assert!(!html.contains("data-records"));
    assert!(!html.contains("data-expand"));
}

fn expanded() -> PageState<'static> {
    PageState {
        expand: true,
        ..PageState::default()
    }
}

/// Upstream's `anExpandedJSONLinesPageLaysItsRecordsOut`.
#[test]
fn an_expanded_json_lines_page_lays_its_records_out() {
    let html = html("{\"a\":\"<b>\"}\nraw\n", Some("jsonl"), Some(2), "", &expanded());

    assert!(html.contains(r#"hidden data-jsonl data-expand data-records="0,3,4" data-language="json" data-line="2">"#));
    assert!(html.contains("{\n  &quot;a&quot;: &quot;&lt;b&gt;&quot;\n}\nraw\n</div>"));
}

/// Upstream's `anExpandedPageMeasuresTheLaidOutTextForHighlighting`.
#[test]
fn an_expanded_page_measures_the_laid_out_text_for_highlighting() {
    let record = format!("{{\"k\":[{}]}}", vec!["1"; MAX_HIGHLIGHT_BYTES / 4].join(","));

    let raw = html(&record, Some("jsonl"), None, "", &PageState::default());
    let laid_out = html(&record, Some("jsonl"), None, "", &expanded());

    assert!(record.len() < MAX_HIGHLIGHT_BYTES);
    assert!(raw.contains(r#"data-language="json""#));
    assert!(laid_out.contains("data-records="));
    assert!(!laid_out.contains("data-language"));
    assert!(laid_out.contains("[\n    1,\n    1,"));
}

/// Upstream's `aRawPageOverTheHighlightLimitKeepsItsMarker`.
#[test]
fn a_raw_page_over_the_highlight_limit_keeps_its_marker() {
    let text = "{\"a\":1}\n".repeat(MAX_HIGHLIGHT_BYTES / 7);
    let html = html(&text, Some("jsonl"), None, "", &PageState::default());

    assert!(text.len() > MAX_HIGHLIGHT_BYTES);
    assert!(html.contains("hidden data-jsonl>"));
}

/// Upstream's `aJSONLinesLogPageStaysRawAndHighlightsAsJSON`.
#[test]
fn a_json_lines_log_page_stays_raw_and_highlights_as_json() {
    let log = TextLogState {
        following: true,
        report: TextLogReport {
            lines: 1,
            ..TextLogReport::default()
        },
    };
    let state = PageState {
        log: Some(&log),
        expand: true,
        top: Some(3),
        ..PageState::default()
    };
    let html = html("{\"a\":1}", Some("jsonl"), None, "", &state);

    assert!(!html.contains("data-jsonl"));
    assert!(!html.contains("data-records"));
    assert!(!html.contains("data-top"));
    assert!(html.contains(r#"data-language="json""#));
    assert!(html.contains("{&quot;a&quot;:1}</div>"));
}

/// Upstream's `aTopLineReplacesTheAnchorOnAJSONLinesPage`.
#[test]
fn a_top_line_replaces_the_anchor_on_a_json_lines_page() {
    let state = |top| PageState {
        anchor: Some(120.0),
        top,
        ..PageState::default()
    };
    let topped = html("{}", Some("jsonl"), None, "", &state(Some(7)));
    let anchored = html("{}", Some("jsonl"), None, "", &state(None));
    let other = html("x", Some("swift"), None, "", &state(Some(7)));

    assert!(topped.contains(r#"data-top="7""#));
    assert!(!topped.contains("data-anchor"));
    assert!(anchored.contains(r#"data-anchor="120.0""#));
    assert!(other.contains(r#"data-anchor="120.0""#));
    assert!(!other.contains("data-top"));
}

/// Upstream's `aDiffHighlightsAJSONLinesFileAsJSON`.
#[test]
fn a_diff_highlights_a_json_lines_file_as_json() {
    assert_eq!(
        diff_languages("--- a/x.jsonl\n+++ b/x.ndjson\n"),
        languages(&[("a/x.jsonl", "json"), ("b/x.ndjson", "json")])
    );
}
