//! Upstream's `PresentationLinkTests`.

use serde_json::{Value, json};

use super::*;
use crate::remote::frames::{Body, PresentationFrame, decode, encode};
use crate::remote::peer::RemotePeer;

const PANE: &str = "6F9619FF-8B86-D011-B42D-00C04FC964FF";
const CLICK: &str = "0E984725-C51C-4BF4-9960-E1C80E27ABA0";

fn pane() -> Uuid {
    Uuid::parse_str(PANE).unwrap()
}

fn click_id() -> Uuid {
    Uuid::parse_str(CLICK).unwrap()
}

fn frame(rev: i64, body: Body) -> PresentationFrame {
    PresentationFrame {
        generation: 1,
        rev,
        body,
    }
}

fn booked(raw: &str, openers: &[&str], snapshot_only: Option<bool>) -> PresentationLinkClick {
    PresentationLinkClick {
        click: Some(click_id()),
        openers: Some(openers.iter().map(|text| (*text).to_owned()).collect()),
        snapshot_only,
        ..PresentationLinkClick::new(raw, pane(), LinkOpenMode::Overlay)
    }
}

/// Upstream's `linkFramesRoundTrip`.
#[test]
fn link_frames_round_trip() {
    for (rev, body) in [
        (1, Body::LinkClick(booked("src/a.md:3", &["*.md", "Makefile"], None))),
        (4, Body::LinkClick(booked("a.md", &["*.md"], Some(true)))),
        (
            2,
            Body::LinkRefused(PresentationLinkRefusal {
                reason: RemoteLinkRefusal::NotFound,
                click: Some(click_id()),
            }),
        ),
        (
            3,
            Body::LinkSnapshot(PresentationLinkSnapshot {
                click: click_id(),
                token: "tok".to_owned(),
                name: "a.md".to_owned(),
                size: 42,
            }),
        ),
    ] {
        let sent = frame(rev, body);
        assert_eq!(decode(&encode(&sent).unwrap()).unwrap(), sent);
    }
}

/// Upstream's `aClickAndARefusalWithoutAClickIDEncodeNoNewKeys`.
#[test]
fn a_click_and_a_refusal_without_a_click_id_encode_no_new_keys() {
    let click = Body::LinkClick(PresentationLinkClick::new("/a.md", pane(), LinkOpenMode::Overlay));
    let refusal = Body::LinkRefused(PresentationLinkRefusal {
        reason: RemoteLinkRefusal::NotFound,
        click: None,
    });
    for body in [click, refusal] {
        let line = String::from_utf8(encode(&frame(2, body)).unwrap()).unwrap();
        for key in [r#""click""#, r#""openers""#, r#""snapshotOnly""#] {
            assert!(!line.contains(key), "{line}");
        }
    }
}

/// Upstream's `anOlderClickDecodesWithNoClickIDOrRules`.
#[test]
fn an_older_click_decodes_with_no_click_id_or_rules() {
    let line =
        format!(r#"{{"kind":"link.click","gen":1,"rev":2,"link":{{"raw":"/a.md","pane":"{PANE}","mode":"overlay"}}}}"#);
    assert_eq!(
        decode(line.as_bytes()).unwrap().body,
        Body::LinkClick(PresentationLinkClick::new("/a.md", pane(), LinkOpenMode::Overlay))
    );
}

/// Upstream's `malformedNewFieldsDecodeAsAbsentWithoutFailingTheFrame`.
#[test]
fn malformed_new_fields_decode_as_absent_without_failing_the_frame() {
    let click = format!(
        r#"{{"kind":"link.click","gen":1,"rev":2,"link":{{"raw":"/a.md","pane":"{PANE}","mode":"overlay","click":"nope","openers":5,"snapshotOnly":"yes"}}}}"#
    );
    let mixed = format!(
        r#"{{"kind":"link.click","gen":1,"rev":2,"link":{{"raw":"/a.md","pane":"{PANE}","click":"{CLICK}","openers":["*.md",7]}}}}"#
    );
    let refusal = r#"{"kind":"link.refused","gen":1,"rev":3,"link":{"reason":"notFound","click":7}}"#;
    assert_eq!(
        decode(click.as_bytes()).unwrap().body,
        Body::LinkClick(PresentationLinkClick::new("/a.md", pane(), LinkOpenMode::Overlay))
    );
    let Body::LinkClick(mixed) = decode(mixed.as_bytes()).unwrap().body else {
        panic!("not a click")
    };
    assert_eq!((mixed.click, mixed.openers), (Some(click_id()), None));
    assert_eq!(
        decode(refusal.as_bytes()).unwrap().body,
        Body::LinkRefused(PresentationLinkRefusal {
            reason: RemoteLinkRefusal::NotFound,
            click: None,
        })
    );
}

/// Upstream's `aSnapshotTravelsAsItsOwnKind`, with its wire spelling.
#[test]
fn a_snapshot_travels_as_its_own_kind() {
    let snapshot = PresentationLinkSnapshot {
        click: click_id(),
        token: "tok".to_owned(),
        name: "a.md".to_owned(),
        size: 42,
    };
    let line = encode(&frame(2, Body::LinkSnapshot(snapshot))).unwrap();
    let value: Value = serde_json::from_slice(&line).unwrap();
    assert_eq!(value["kind"], "link.snapshot");
    assert_eq!(
        value["link"],
        json!({"click": CLICK, "token": "tok", "name": "a.md", "size": 42})
    );
    assert!(crate::remote::hub::SUPPORTED_KINDS.contains(&crate::remote::hub::LINK_SNAPSHOT_KIND));
}

/// Upstream's `aClicksSelectorsDropMalformedOnesAndNeedAClickID`.
#[test]
fn a_clicks_selectors_drop_malformed_ones_and_need_a_click_id() {
    let long = format!("{}.md", "a".repeat(256));
    let click = booked("a.md", &["*.md", "a/b", "*.[md]", &long, "Makefile"], None);
    let texts: Vec<String> = click.selectors().iter().map(OpenerSelector::text).collect();
    assert_eq!(texts, ["*.md", "Makefile"]);
    let unbooked = PresentationLinkClick {
        openers: Some(vec!["*.md".to_owned()]),
        ..PresentationLinkClick::new("a.md", pane(), LinkOpenMode::Overlay)
    };
    assert!(unbooked.selectors().is_empty());
    let names: Vec<String> = (0..40).map(|index| format!("f{index}.md")).collect();
    let many = booked("a.md", &names.iter().map(String::as_str).collect::<Vec<_>>(), None);
    assert_eq!(many.selectors().len(), MAX_SELECTORS);
}

/// Upstream's `anOfferIsAcceptableOnlyForAPlainNameWithinItsPagesCap`.
#[test]
fn an_offer_is_acceptable_only_for_a_plain_name_within_its_pages_cap() {
    let markdown = i64::try_from(crate::html::markdown_page::MAX_BYTES).unwrap();
    let image = i64::try_from(crate::html::image_page::MAX_BYTES).unwrap();
    for (name, size, acceptable) in [
        ("notes.md", 10, true),
        ("notes.md", markdown, true),
        ("notes.md", markdown + 1, false),
        ("shot.png", image, true),
        ("a.zip", 1, false),
        ("..", 1, false),
        ("a/b.md", 1, false),
        ("", 1, false),
        ("notes.md", -1, false),
    ] {
        let snapshot = PresentationLinkSnapshot {
            click: click_id(),
            token: "t".to_owned(),
            name: name.to_owned(),
            size,
        };
        assert_eq!(snapshot.is_acceptable(), acceptable, "{name} {size}");
    }
}

/// Upstream's `snapshotFailedIsWordedForTheViewer`.
#[test]
fn snapshot_failed_is_worded_for_the_viewer() {
    assert_eq!(
        RemoteLinkRefusal::SnapshotFailed.message("buildbox", RemotePeer::Ngterm),
        "the file from buildbox could not be copied here"
    );
    assert_eq!(
        RemoteLinkRefusal::from_raw("snapshotFailed"),
        Some(RemoteLinkRefusal::SnapshotFailed)
    );
}
