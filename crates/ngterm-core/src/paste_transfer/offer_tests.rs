//! Upstream's `PasteOfferTests`, and the forms ngterm adds: a `text/uri-list` and a Windows shell's quoting.

use std::time::{Duration, UNIX_EPOCH};

use super::*;

const PNG: &[u8] = &[0x89, 0x50, 0x4E, 0x47];

fn file() -> PasteUrl {
    PasteUrl::File(PathBuf::from("/tmp/my report.png"))
}

fn web() -> PasteUrl {
    PasteUrl::Web("https://example.com/a?b=c".to_owned())
}

fn second() -> PasteUrl {
    PasteUrl::File(PathBuf::from("/Users/me/b.txt"))
}

fn offer(urls: Vec<PasteUrl>, text: Option<&str>, image: Option<&[u8]>) -> PasteOffer {
    PasteOffer::new(urls, text.map(str::to_owned), image.map(<[u8]>::to_vec))
}

#[test]
fn urls_win_over_text_and_text_over_an_image() {
    let (file, web) = (file(), web());
    for (offer, expected) in [
        (
            offer(vec![file.clone()], Some("/tmp/my report.png"), Some(PNG)),
            PasteAction::Urls(std::slice::from_ref(&file)),
        ),
        (
            offer(vec![web.clone()], Some("x"), None),
            PasteAction::Urls(std::slice::from_ref(&web)),
        ),
        (offer(vec![], Some("echo hi"), Some(PNG)), PasteAction::Text("echo hi")),
        (offer(vec![], Some(""), Some(PNG)), PasteAction::Image(PNG)),
        (offer(vec![], None, Some(PNG)), PasteAction::Image(PNG)),
    ] {
        assert_eq!(offer.action(), Some(expected));
    }
}

#[test]
fn an_offer_with_nothing_usable_has_no_action() {
    assert_eq!(offer(vec![], Some(""), Some(&[])).action(), None);
    assert_eq!(PasteOffer::default().action(), None);
    assert_eq!(offer(vec![PasteUrl::File(PathBuf::new())], None, None).action(), None);
}

#[test]
fn a_posix_shell_gets_a_file_path_and_a_web_address_escaped() {
    let both = offer(vec![file(), web()], Some("ignored"), None);
    assert_eq!(
        both.as_is_text(PathDialect::Posix).as_deref(),
        Some("/tmp/my\\ report.png https://example.com/a\\?b=c")
    );
    assert_eq!(PathDialect::Posix.escape("/plain/image.png"), "/plain/image.png");
    assert_eq!(PathDialect::Posix.escape("a\nb\\c"), "a\\\nb\\\\c");
}

#[test]
fn a_windows_shell_gets_a_path_in_quotes_only_when_it_needs_them() {
    let dialect = PathDialect::Windows;
    assert_eq!(dialect.escape(r"C:\Users\me\a.png"), r"C:\Users\me\a.png");
    assert_eq!(
        dialect.escape(r"C:\Users\me\my report.png"),
        r#""C:\Users\me\my report.png""#
    );
    assert_eq!(dialect.escape("C:\\a&b\r\n"), r#""C:\a&b""#);
}

#[test]
fn a_windows_path_powershell_would_expand_gets_its_literal_single_quotes() {
    let dialect = PathDialect::Windows;
    assert_eq!(dialect.escape(r"C:\d\report$(calc).txt"), r"'C:\d\report$(calc).txt'");
    assert_eq!(dialect.escape(r"C:\d\price $total.txt"), r"'C:\d\price $total.txt'");
    assert_eq!(dialect.escape("C:\\d\\a`b.txt"), "'C:\\d\\a`b.txt'");
    assert_eq!(
        dialect.escape("C:\\d\\it's $x\u{2019}.txt"),
        "'C:\\d\\it''s $x\u{2019}\u{2019}.txt'"
    );
    assert_eq!(
        dialect.escape("C:\\d\\\u{201c}q\u{201d}.txt"),
        "'C:\\d\\\u{201c}q\u{201d}.txt'"
    );
    assert_eq!(dialect.escape(r"C:\d\%PATH%.txt"), r#""C:\d\%PATH%.txt""#);
    assert_eq!(dialect.escape("C:\\d\\\u{2018}q.txt"), "\"C:\\d\\\u{2018}q.txt\"");
}

/// PowerShell splits a word at Unicode spaces too, such as the narrow no-break space in a macOS screenshot's time.
#[test]
fn a_windows_path_with_only_unicode_spaces_gets_double_quotes() {
    let dialect = PathDialect::Windows;
    assert_eq!(
        dialect.escape("C:\\d\\10.00\u{202f}AM.png"),
        "\"C:\\d\\10.00\u{202f}AM.png\""
    );
    assert_eq!(dialect.escape("C:\\d\\a\u{a0}b.txt"), "\"C:\\d\\a\u{a0}b.txt\"");
}

#[test]
fn as_is_text_joins_the_urls_or_keeps_the_text() {
    assert_eq!(
        offer(vec![], Some("echo $HOME"), None)
            .as_is_text(PathDialect::Posix)
            .as_deref(),
        Some("echo $HOME")
    );
    assert_eq!(offer(vec![], None, Some(PNG)).as_is_text(PathDialect::Posix), None);
}

#[test]
fn insert_text_replaces_each_file_in_order_and_keeps_web_addresses() {
    let offer = offer(vec![file(), web(), second()], None, None);
    assert_eq!(
        offer.files(),
        vec![Path::new("/tmp/my report.png"), Path::new("/Users/me/b.txt")]
    );
    let staged = ["/home/u/.cache/p/0/my report.png", "/home/u/.cache/p/1/b.txt"].map(str::to_owned);
    assert_eq!(
        offer.insert_text(&staged, PathDialect::Posix).as_deref(),
        Some("/home/u/.cache/p/0/my\\ report.png https://example.com/a\\?b=c /home/u/.cache/p/1/b.txt")
    );
}

#[test]
fn insert_text_refuses_a_staged_path_count_that_does_not_match_the_files() {
    let offer = offer(vec![file(), second()], None, None);
    for staged in [vec![], vec!["/a"], vec!["/a", "/b", "/c"]] {
        let staged: Vec<String> = staged.into_iter().map(str::to_owned).collect();
        assert_eq!(offer.insert_text(&staged, PathDialect::Posix), None, "{staged:?}");
    }
}

#[test]
fn only_files_and_images_the_program_cannot_open_are_copied() {
    for (offer, on_origin, expected) in [
        (offer(vec![file()], None, Some(PNG)), false, PasteRoute::AsIs),
        (offer(vec![file()], None, Some(PNG)), true, PasteRoute::SendToOrigin),
        (offer(vec![web(), file()], None, None), true, PasteRoute::SendToOrigin),
        (offer(vec![web()], None, Some(PNG)), true, PasteRoute::AsIs),
        (offer(vec![], Some("ls"), Some(PNG)), true, PasteRoute::AsIs),
        (offer(vec![], None, Some(PNG)), false, PasteRoute::StageHere),
        (offer(vec![], None, Some(PNG)), true, PasteRoute::SendToOrigin),
        (PasteOffer::default(), true, PasteRoute::AsIs),
    ] {
        assert_eq!(offer.route(on_origin), expected, "{offer:?} {on_origin}");
    }
}

#[test]
fn an_image_is_named_for_the_moment_it_was_pasted() {
    // 2026-03-07 09:05:02 UTC
    let at = UNIX_EPOCH + Duration::from_secs(1_772_874_302);
    assert_eq!(PasteOffer::image_name(at, 0), "clipboard-20260307-090502.png");
    assert_eq!(PasteOffer::image_name(at, -10 * 3600), "clipboard-20260306-230502.png");
    assert_eq!(PasteOffer::image_name(UNIX_EPOCH, 0), "clipboard-19700101-000000.png");
}

#[test]
fn a_uri_list_names_files_and_web_addresses_and_skips_comments() {
    let list = "# copied\r\nfile:///home/me/my%20report.png\r\nhttps://example.com/x\r\n\r\nnot a uri\r\n";
    let expected_file = if cfg!(windows) {
        // a file URI with no drive is no Windows path
        PasteUrl::Web("file:///home/me/my%20report.png".to_owned())
    } else {
        PasteUrl::File(PathBuf::from("/home/me/my report.png"))
    };
    assert_eq!(
        PasteUrl::from_uri_list(list),
        vec![expected_file, PasteUrl::Web("https://example.com/x".to_owned())]
    );
}

#[test]
fn an_accepting_page_takes_files_or_an_image_alone() {
    for (offer, taken) in [
        (offer(vec![web(), file()], None, None), true),
        (offer(vec![file()], Some("a.txt"), Some(PNG)), true),
        (offer(vec![], None, Some(PNG)), true),
        (offer(vec![web()], None, Some(PNG)), false),
        (offer(vec![], Some("ls"), Some(PNG)), false),
        (PasteOffer::default(), false),
    ] {
        assert_eq!(offer.holds_files(), taken, "{offer:?}");
    }
}
