use uuid::Uuid;

use super::super::fixture::{self, companion, page_row, pane, session, session_with, snapshot, workspace};
use super::*;

fn round_trip(frame: &CatalogFrame) -> CatalogFrame {
    let line = encode(frame).unwrap();
    assert_eq!(line.last(), Some(&b'\n'));
    decode(&line[..line.len() - 1]).unwrap()
}

/// Upstream's `anOversizedSnapshotGoesAsChunksAppliedOnlyAtTheirCommit`.
#[test]
fn an_oversized_snapshot_goes_as_chunks_applied_only_at_their_commit() {
    let sessions = (0..1500)
        .map(|index| session(&format!("session {index} {}", "x".repeat(100))))
        .collect();
    let big = snapshot(vec![workspace(Uuid::new_v4(), "w", sessions)]);
    let frames = snapshot_frames(&big).unwrap();
    let mut chunks = CatalogChunks::default();
    let mut assembled = None;
    for frame in &frames {
        match round_trip(frame) {
            CatalogFrame::Chunk { index, data } => chunks.add(index, &data).unwrap(),
            CatalogFrame::Commit {
                epoch,
                rev,
                chunks: count,
            } => {
                assembled = Some(chunks.commit(&epoch, rev, count).unwrap());
            }
            other => panic!("unexpected frame {other:?}"),
        }
    }
    assert!(frames.len() > 2);
    assert_eq!(assembled, Some(big));
}

/// Upstream's `aSmallSnapshotGoesWhole`.
#[test]
fn a_small_snapshot_goes_whole() {
    let small = snapshot(vec![workspace(Uuid::new_v4(), "w", vec![session("s")])]);
    assert_eq!(snapshot_frames(&small).unwrap(), [CatalogFrame::Snapshot(small)]);
}

/// Upstream's `chunksOutOfOrderOrShortOfTheirCommitAreRefused`.
#[test]
fn chunks_out_of_order_or_short_of_their_commit_are_refused() {
    let mut skipped = CatalogChunks::default();
    assert_eq!(skipped.add(1, "AA=="), Err(ChunkError::OutOfOrder(1)));
    let mut bad = CatalogChunks::default();
    assert_eq!(bad.add(0, "not base64!"), Err(ChunkError::OutOfOrder(0)));
    let mut short = CatalogChunks::default();
    short
        .add(0, &base64::engine::general_purpose::STANDARD.encode("{}"))
        .unwrap();
    assert_eq!(
        short.commit("e1", 0, 2),
        Err(ChunkError::Incomplete { expected: 2, got: 1 })
    );
    let mut garbage = CatalogChunks::default();
    garbage
        .add(0, &base64::engine::general_purpose::STANDARD.encode("{}"))
        .unwrap();
    assert!(matches!(garbage.commit("e1", 0, 1), Err(ChunkError::Malformed(_))));
}

/// Upstream's `aCommitForAnotherRevisionIsRefused`.
#[test]
fn a_commit_for_another_revision_is_refused() {
    let data = serde_json::to_vec(&snapshot(vec![])).unwrap();
    let mut chunks = CatalogChunks::default();
    chunks
        .add(0, &base64::engine::general_purpose::STANDARD.encode(data))
        .unwrap();
    assert_eq!(chunks.commit("e1", 7, 1), Err(ChunkError::Mismatched));
}

/// Upstream's `everyFrameRoundTrips`.
#[test]
fn every_frame_round_trips() {
    let frames = [
        CatalogFrame::Hello(CatalogHello {
            version: 1,
            epoch: Some("e1".to_owned()),
            versions: Some(fixture::versions()),
            ..CatalogHello::default()
        }),
        CatalogFrame::Ping,
        CatalogFrame::Ack,
        CatalogFrame::Chunk {
            index: 2,
            data: "AA==".to_owned(),
        },
        CatalogFrame::Commit {
            epoch: "e1".to_owned(),
            rev: 4,
            chunks: 3,
        },
        CatalogFrame::Snapshot(CatalogSnapshot {
            rev: 3,
            ..snapshot(vec![])
        }),
        CatalogFrame::Hello(CatalogHello {
            version: 1,
            page_rows: Some(true),
            ..CatalogHello::default()
        }),
        CatalogFrame::Unknown {
            kind: SKIP_KIND.to_owned(),
            epoch: Some("e1".to_owned()),
            rev: Some(14),
        },
    ];
    for frame in frames {
        assert_eq!(round_trip(&frame), frame);
    }
}

/// Upstream's `everyFrameRoundTrips`, its deltas.
#[test]
fn every_delta_round_trips() {
    let id = Uuid::new_v4;
    let delta = |rev, change| CatalogFrame::Delta {
        epoch: "e1".to_owned(),
        rev,
        change,
    };
    let frames = [
        delta(
            1,
            CatalogChange::WorkspaceAdded {
                workspace: workspace(id(), "w", vec![session("s")]),
                index: 0,
            },
        ),
        delta(
            2,
            CatalogChange::WorkspaceChanged {
                id: id(),
                name: "dev".to_owned(),
                tint: None,
                tint_on: None,
            },
        ),
        delta(3, CatalogChange::WorkspaceRemoved(id())),
        delta(4, CatalogChange::WorkspaceOrder(vec![id(), id()])),
        delta(
            5,
            CatalogChange::SessionAdded {
                session: session_with(id(), "s", vec![pane(), pane()]),
                workspace: id(),
                index: 1,
            },
        ),
        delta(6, CatalogChange::SessionChanged(companion("c", id()).fields)),
        delta(7, CatalogChange::SessionRemoved(id())),
        delta(
            8,
            CatalogChange::SessionMoved {
                id: id(),
                workspace: id(),
                index: 2,
            },
        ),
        delta(
            9,
            CatalogChange::SessionOrder {
                ids: vec![id()],
                workspace: id(),
            },
        ),
        delta(
            10,
            CatalogChange::PaneAdded {
                pane: pane(),
                session: id(),
            },
        ),
    ];
    for frame in frames {
        assert_eq!(round_trip(&frame), frame);
    }
}

#[test]
fn every_late_delta_round_trips() {
    let id = Uuid::new_v4;
    let delta = |rev, change| CatalogFrame::Delta {
        epoch: "e1".to_owned(),
        rev,
        change,
    };
    let frames = [
        delta(
            11,
            CatalogChange::PaneChanged {
                pane: pane(),
                session: id(),
            },
        ),
        delta(
            12,
            CatalogChange::PaneRemoved {
                identity: id(),
                session: id(),
            },
        ),
        delta(
            13,
            CatalogChange::SessionAdded {
                session: page_row(),
                workspace: id(),
                index: 0,
            },
        ),
        delta(
            14,
            CatalogChange::RecentChanged(vec![ngterm_proto::ControlRecentItem {
                id: "r1".to_owned(),
                kind: "session".to_owned(),
                title: "a".to_owned(),
                subtitle: None,
                closed_at: 1.0,
                workspace_id: "w".to_owned(),
                session_ids: vec!["s".to_owned()],
                host: None,
            }]),
        ),
    ];
    for frame in frames {
        assert_eq!(round_trip(&frame), frame);
    }
}

#[test]
fn ids_travel_as_foundation_spells_them() {
    let id = Uuid::from_u128(0xabcd_ef01_2345_4678_9abc_def0_1234_5678);
    let line = encode(&CatalogFrame::Delta {
        epoch: "e1".to_owned(),
        rev: 1,
        change: CatalogChange::SessionRemoved(id),
    })
    .unwrap();
    let text = String::from_utf8(line).unwrap();
    assert_eq!(
        text,
        "{\"kind\":\"session.removed\",\"epoch\":\"e1\",\"rev\":1,\"id\":\"ABCDEF01-2345-4678-9ABC-DEF012345678\"}\n"
    );
}

/// Upstream's `anUnknownKindDecodesAsUnknown`.
#[test]
fn an_unknown_kind_decodes_as_unknown() {
    let line = br#"{"kind":"session.teleported","epoch":"e1","rev":3,"id":"x"}"#;
    assert_eq!(
        decode(line),
        Ok(CatalogFrame::Unknown {
            kind: "session.teleported".to_owned(),
            epoch: Some("e1".to_owned()),
            rev: Some(3),
        })
    );
    assert_eq!(
        decode(br#"{"kind":"later"}"#),
        Ok(CatalogFrame::Unknown {
            kind: "later".to_owned(),
            epoch: None,
            rev: None,
        })
    );
}

#[test]
fn a_line_that_is_no_frame_is_refused() {
    for line in [
        &b"[]"[..],
        b"{}",
        b"not json",
        br#"{"kind":"session.removed","epoch":"e1","rev":1}"#,
    ] {
        assert!(matches!(decode(line), Err(FrameError::Malformed(_))), "{line:?}");
    }
    let long = vec![b' '; MAX_FRAME_BYTES + 1];
    assert_eq!(decode(&long), Err(FrameError::Oversize(MAX_FRAME_BYTES + 1)));
    let huge = CatalogFrame::Chunk {
        index: 0,
        data: "x".repeat(MAX_FRAME_BYTES),
    };
    assert!(matches!(encode(&huge), Err(FrameError::Oversize(_))));
}

/// Upstream's `aHelloAndASessionWithoutPageFieldsDecodeAsBefore`.
#[test]
fn a_hello_and_a_session_without_page_fields_decode_as_before() {
    assert_eq!(
        decode(br#"{"kind":"hello","hello":{"version":1}}"#),
        Ok(CatalogFrame::Hello(CatalogHello {
            version: 1,
            ..CatalogHello::default()
        }))
    );
    let encoded = serde_json::to_string(&session("s").fields).unwrap();
    assert!(!encoded.contains("page"), "{encoded}");
    let decoded: CatalogSessionFields = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded.page, None);
}

/// Upstream's `anEmptyCustomNameTravelsAsEmptyAndAnOlderServerOmitsIt`.
#[test]
fn an_empty_custom_name_travels_as_empty_and_an_older_server_omits_it() {
    let mut unnamed = session("s").fields;
    unnamed.custom_name = Some(String::new());
    let decoded: CatalogSessionFields = serde_json::from_str(&serde_json::to_string(&unnamed).unwrap()).unwrap();
    assert_eq!(decoded.custom_name.as_deref(), Some(""));
    let legacy = serde_json::to_string(&session("s").fields).unwrap();
    assert!(!legacy.contains("customName"), "{legacy}");
    let decoded: CatalogSessionFields = serde_json::from_str(&legacy).unwrap();
    assert_eq!(decoded.custom_name, None);
}

/// Upstream's `versionsTravelWithTheProtocolKeyword`.
#[test]
fn versions_travel_with_the_protocol_keyword() {
    let json = serde_json::to_string(&fixture::versions()).unwrap();
    assert!(json.contains(r#""protocol":1"#), "{json}");
}

#[test]
fn a_session_decodes_with_its_primary_pane_first() {
    let (left, right) = (pane(), pane());
    let mut wire = serde_json::to_value(session_with(Uuid::new_v4(), "s", vec![left.clone(), right.clone()])).unwrap();
    wire["primary"] = serde_json::Value::String(crate::pane_env::uuid_string(right.identity));
    let decoded: CatalogSession = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded.panes, [right, left]);
}

/// Upstream's `flagAndTintRoundTripWithAnExplicitNoneAndAnOlderServerSendsNone`.
#[test]
fn flag_and_tint_round_trip_with_an_explicit_none_and_an_older_server_sends_none() {
    let round = |fields: &CatalogSessionFields| -> CatalogSessionFields {
        serde_json::from_str(&serde_json::to_string(fields).unwrap()).unwrap()
    };
    let mut fields = session("s").fields;
    fields.flagged = Some(false);
    fields.tint = Some(String::new());
    let none = round(&fields);
    assert_eq!((none.flagged, none.tint.as_deref()), (Some(false), Some("")));
    fields.flagged = Some(true);
    fields.tint = Some("#ff8800".to_owned());
    fields.tint_on = Some(vec!["icon".to_owned(), "name".to_owned()]);
    assert_eq!(round(&fields), fields);
    let wire = serde_json::to_value(&fields).unwrap();
    assert_eq!(wire["tintOn"], serde_json::json!(["icon", "name"]));
    let older = round(&session("s").fields);
    assert_eq!((older.flagged, older.tint, older.tint_on), (None, None, None));
    let workspace: CatalogWorkspace =
        serde_json::from_str(r#"{"id":"6F9619FF-8B86-D011-B42D-00C04FC964FF","name":"w","sessions":[]}"#).unwrap();
    assert_eq!(workspace.tint, None);
    let delta = CatalogFrame::Delta {
        epoch: "e1".to_owned(),
        rev: 2,
        change: CatalogChange::WorkspaceChanged {
            id: Uuid::new_v4(),
            name: "dev".to_owned(),
            tint: Some("red".to_owned()),
            tint_on: Some(vec!["name".to_owned()]),
        },
    };
    assert_eq!(round_trip(&delta), delta);
}

/// Upstream's `aCatalogTintReadsBackAsARowsTint`.
#[test]
fn a_catalog_tint_reads_back_as_a_rows_tint() {
    use crate::model::{TintColor, TintParts, TintValue};
    let parts = |raw: &[&str]| raw.iter().map(|part| (*part).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        sidebar_tint(Some("#FF8800"), Some(&parts(&["name", "bogus"]))),
        Some(SidebarTint::new(TintValue::parse("#ff8800").unwrap(), TintParts::NAME))
    );
    assert_eq!(
        sidebar_tint(Some("red"), None),
        Some(SidebarTint::on_icon(TintColor::Red))
    );
    assert_eq!(sidebar_tint(Some(""), None), None);
    assert_eq!(sidebar_tint(Some("mauve-ish"), Some(&parts(&["icon"]))), None);
    assert_eq!(sidebar_tint(None, None), None);
    assert_eq!(catalog_tint(None), (Some(String::new()), None));
    assert_eq!(
        catalog_tint(Some(SidebarTint::new(TintColor::Red, TintParts::BOTH))),
        (Some("red".to_owned()), Some(parts(&["icon", "name"])))
    );
}

/// Upstream's `aHeldPaneIsMarkedAndARunningOneCarriesNoMark`.
#[test]
fn a_held_pane_is_marked_and_a_running_one_carries_no_mark() {
    let mut held = pane();
    let running = serde_json::to_string(&held).unwrap();
    held.held = Some(true);
    assert!(!running.contains("held"), "{running}");
    assert_eq!(serde_json::from_str::<CatalogPane>(&running).unwrap().held, None);
    let encoded = serde_json::to_string(&held).unwrap();
    assert_eq!(serde_json::from_str::<CatalogPane>(&encoded).unwrap().held, Some(true));
}

/// Upstream's `aMacsLiveFlagTravelsAndAServersVersionsCarryNone`.
#[test]
fn a_desktops_live_flag_travels_and_a_servers_versions_carry_none() {
    let desktop = CatalogVersions {
        live: Some(false),
        ..fixture::versions()
    };
    let decoded: CatalogVersions = serde_json::from_str(&serde_json::to_string(&desktop).unwrap()).unwrap();
    assert_eq!(decoded.live, Some(false));
    assert!(!serde_json::to_string(&fixture::versions()).unwrap().contains("live"));
}

/// Upstream's `aHelloNamesTheOriginWindowAndAnOlderHelloHasNone`.
#[test]
fn a_hello_names_the_origin_window_and_an_older_hello_has_none() {
    let hello = CatalogHello {
        version: 1,
        page_rows: Some(true),
        window: Some("W1".into()),
        ..CatalogHello::default()
    };
    let decoded = round_trip(&CatalogFrame::Hello(hello));
    let CatalogFrame::Hello(decoded) = decoded else {
        panic!("{decoded:?}")
    };
    assert_eq!(decoded.window.as_deref(), Some("W1"));
    let older = round_trip(&CatalogFrame::Hello(CatalogHello {
        version: 1,
        ..CatalogHello::default()
    }));
    let CatalogFrame::Hello(older) = older else {
        panic!("{older:?}")
    };
    assert_eq!(older.window, None);
}

/// Upstream's `aRefusalTravelsWithItsReasonAndFinality`.
#[test]
fn a_refusal_travels_with_its_reason_and_finality() {
    for frame in [
        CatalogFrame::Refused {
            reason: "window closed on box".into(),
            r#final: false,
        },
        CatalogFrame::Refused {
            reason: "no Live sessions".into(),
            r#final: true,
        },
    ] {
        assert_eq!(round_trip(&frame), frame);
    }
}

/// Upstream's `aRefusalReachesAnOlderDecoderAsAnUnknownKind`.
#[test]
fn a_refusal_carries_its_kind_and_no_position() {
    let line = encode(&CatalogFrame::Refused {
        reason: "gone".into(),
        r#final: true,
    })
    .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&line[..line.len() - 1]).unwrap();
    assert_eq!(json["kind"], "refused");
    assert!(json.get("epoch").is_none() && json.get("rev").is_none(), "{json}");
}

fn asked(message: usize, context: Option<&str>) -> CatalogSession {
    let ask = serde_json::json!({
        "id": "q", "title": "Pick", "message": "m".repeat(message), "style": "terminal", "align": "left",
        "buttons": [{"id": "send", "label": "Send"}], "owner": 0,
    });
    let mut row = session("s");
    row.fields.question = Some(CatalogQuestion {
        ask: serde_json::from_value(ask).unwrap(),
        pane: row.fields.primary,
        expires: Some(1_700_000_000.5),
        context: context.map(str::to_owned),
    });
    row
}

/// Upstream's `activityFieldsCrossTheWireAndAnOlderServersFieldsDecodeWithoutThem`.
#[test]
fn activity_fields_cross_the_wire_and_an_older_servers_fields_decode_without_them() {
    let older: CatalogSessionFields =
        serde_json::from_str(&serde_json::to_string(&session("s").fields).unwrap()).unwrap();
    assert_eq!(
        (older.context, older.status, older.status_since, older.question),
        (None, None, None, None)
    );
    let mut row = asked(1, Some("why"));
    row.fields.context = Some("refactor".to_owned());
    row.fields.status_since = Some(1_700_000_000.25);
    row.fields.status = Some(CatalogStatus {
        state: AgentStatus::Blocked,
        pane: PresentationPane::Scratch,
        color: Some("#102030".to_owned()),
        // a shape a later origin adds
        shape: Some("hexagram".to_owned()),
        blink: Some(true),
    });
    let frame = CatalogFrame::Delta {
        epoch: "e1.activity".to_owned(),
        rev: 1,
        change: CatalogChange::SessionChanged(row.fields.clone()),
    };
    assert_eq!(round_trip(&frame), frame);
    let value = serde_json::to_value(&row.fields).unwrap();
    assert_eq!(
        value["status"],
        serde_json::json!({"state": "blocked", "pane": "scratch", "color": "#102030", "shape": "hexagram", "blink": true})
    );
    assert_eq!(value["statusSince"], serde_json::json!(1_700_000_000.25));
}

/// The all-windows frames of upstream's `everyFrameRoundTrips`, under upstream's names on the wire.
#[test]
fn all_windows_frames_round_trip() {
    let window = Uuid::new_v4();
    let hello = CatalogFrame::Hello(CatalogHello {
        version: 1,
        activity: Some(true),
        windows: Some(true),
        ..CatalogHello::default()
    });
    let list = CatalogFrame::Windows(vec![CatalogWindowEntry {
        id: window,
        name: "main".to_owned(),
    }]);
    let wrapped = CatalogFrame::Window {
        window,
        frame: Box::new(CatalogFrame::Delta {
            epoch: "e1".to_owned(),
            rev: 4,
            change: CatalogChange::SessionRemoved(window),
        }),
    };
    for frame in [&hello, &list, &wrapped] {
        assert_eq!(round_trip(frame), *frame);
    }
    let id = window.to_string().to_uppercase();
    let value = |frame: &CatalogFrame| -> Value { serde_json::from_slice(&encode(frame).unwrap()).unwrap() };
    assert_eq!(
        value(&list),
        serde_json::json!({"kind": "catalog.windows", "windows": [{"id": id, "name": "main"}]})
    );
    assert_eq!(
        value(&wrapped),
        serde_json::json!({"kind": "catalog.window", "window": id,
                           "frame": {"kind": "session.removed", "epoch": "e1", "rev": 4, "id": id}})
    );
    let bare = format!(r#"{{"kind":"catalog.window","window":"{id}"}}"#);
    assert_eq!(decode(bare.as_bytes()), Err(malformed("no frame")));
}

/// Upstream's `statusTimesAreAdvertisedOnlyWhenSetAndOlderVersionsDecodeWithout` and
/// `everyWindowsFlagIsAdvertisedOnlyWhenSetAndOlderVersionsDecodeWithout`.
#[test]
fn status_times_and_all_windows_are_advertised_only_when_set() {
    let older = serde_json::to_string(&fixture::versions()).unwrap();
    assert!(!older.contains("statusSince") && !older.contains("windows"), "{older}");
    let served = CatalogVersions {
        status_since: Some(true),
        windows: Some(true),
        ..fixture::versions()
    };
    let value = serde_json::to_value(&served).unwrap();
    assert_eq!((&value["statusSince"], &value["windows"]), (&true.into(), &true.into()));
    assert_eq!(serde_json::from_value::<CatalogVersions>(value).unwrap(), served);
}

/// Upstream's `aQuestionTooBigForOneFrameLosesItsContextThenItself`.
#[test]
fn a_question_too_large_for_one_frame_loses_its_context_then_itself() {
    let wrapped_len = |row: CatalogSession| {
        let added = CatalogFrame::Delta {
            epoch: format!("{}.activity", Uuid::nil()),
            rev: i64::MAX,
            change: CatalogChange::SessionAdded {
                session: row,
                workspace: Uuid::nil(),
                index: i64::MAX,
            },
        };
        let wrapped = CatalogFrame::Window {
            window: Uuid::nil(),
            frame: Box::new(added),
        };
        encode(&wrapped).map(|line| line.len())
    };
    let room = MAX_FRAME_BYTES - wrapped_len(asked(0, None)).unwrap();
    let context = "c".repeat(4096);

    let small = asked(0, Some(&context));
    assert_eq!(small.clone().fitted(), small);
    let tight = asked(room - 1000, Some(&context)).fitted();
    let question = tight.fields.question.clone().expect("the question stays");
    assert_eq!(question.context, None);
    assert!(wrapped_len(tight).is_ok());
    let whole = asked(room, None);
    assert_eq!(whole.clone().fitted(), whole);
    let gone = asked(room + 1, Some(&context)).fitted();
    assert_eq!(gone.fields.question, None);
    assert_eq!(gone.fields.name, "s");
}
