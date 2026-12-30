//! The origin's look, its panes' progress, and the phone that the hello names.

use ngterm_core::model::progress::{PaneProgress, ProgressState};
use ngterm_core::remote::frames::PresentationAppearance;

use super::*;

fn looks(harness: &Harness) -> Vec<Option<HostLook>> {
    harness
        .take_events()
        .into_iter()
        .filter_map(|event| match event {
            MobileEvent::SessionLook { look, .. } => Some(look),
            _ => None,
        })
        .collect()
}

fn dark() -> PresentationAppearance {
    PresentationAppearance {
        foreground: Some("#FFffff".to_owned()),
        background: Some("#102030".to_owned()),
        cursor: Some("cell-foreground".to_owned()),
        palette: vec!["#000001".to_owned(), "red".to_owned()],
        cursor_style: Some("bar".to_owned()),
        cursor_blink: Some(false),
    }
}

fn snapshot(look: PresentationAppearance) -> PresentationSnapshot {
    PresentationSnapshot {
        appearance: Some(Box::new(look)),
        ..PresentationSnapshot::default()
    }
}

#[test]
fn the_origins_look_reaches_the_app_only_while_its_setting_takes_it() {
    local(async {
        let mut harness = Harness::attached(Some(1)).await;
        harness.connect(PresentationMode::Mirror, snapshot(dark())).await;
        assert!(looks(&harness).is_empty(), "the setting is off at first");

        let shown = HostLook {
            foreground: Some(0xFFFF_FFFF),
            background: Some(0xFF10_2030),
            cursor: None,
            palette: vec![Some(0xFF00_0001), None],
            cursor_style: Some("bar".to_owned()),
            cursor_blink: Some(false),
        };
        let made = harness.presentations.borrow_mut().use_look(true);
        harness.events.borrow_mut().extend(made);
        assert_eq!(looks(&harness), [Some(shown.clone())]);
        assert!(harness.presentations.borrow_mut().use_look(true).is_empty());

        harness.deliver(Body::Appearance(dark())).await;
        assert!(looks(&harness).is_empty(), "the same look");
        harness
            .deliver(Body::Appearance(PresentationAppearance::default()))
            .await;
        assert_eq!(looks(&harness), [None], "an origin that no longer shares its look");
        harness.deliver(Body::Appearance(dark())).await;
        assert_eq!(looks(&harness), [Some(shown)]);

        let made = harness.presentations.borrow_mut().use_look(false);
        harness.events.borrow_mut().extend(made);
        assert_eq!(looks(&harness), [None], "the app's own look again");
        harness
            .deliver(Body::Appearance(PresentationAppearance::default()))
            .await;
        assert!(looks(&harness).is_empty());
    });
}

#[test]
fn the_hello_names_the_phone() {
    local(async {
        let mut harness = Harness::new().await;
        harness.presentations.borrow_mut().set_device(PhoneDevice::Android);
        harness.attach(Some(1)).unwrap();
        harness.open().await;
        let received = harness.received().await;
        let Body::Hello(hello) = &received.bodies[0] else {
            panic!("a hello")
        };
        assert_eq!(hello.device.as_deref(), Some("android"));

        harness.presentations.borrow_mut().set_device(PhoneDevice::Iphone);
        harness.end(ChannelEnd::Lost("gone".to_owned())).await;
        harness.tick_after(Duration::from_secs(60)).await;
        harness.open().await;
        let received = harness.received().await;
        assert!(
            matches!(&received.bodies[0], Body::Hello(hello) if hello.device.as_deref() == Some("iphone")),
            "the next hello of a stream already attached"
        );
    });
}

fn report(state: Option<&str>, percent: Option<i64>, remaining: f64) -> PresentationProgress {
    PresentationProgress {
        pane: Uuid::parse_str(PANE).unwrap(),
        state: state.map(str::to_owned),
        percent,
        remaining,
    }
}

fn progress(harness: &Harness) -> Vec<Option<(String, Option<u32>)>> {
    harness
        .take_events()
        .into_iter()
        .filter_map(|event| match event {
            MobileEvent::PaneProgress { pane_id, progress, .. } => {
                assert_eq!(pane_id, PANE);
                Some(progress.map(|progress| (progress.state, progress.percent)))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_panes_progress_shows_until_it_is_cleared_runs_out_or_the_stream_goes() {
    local(async {
        let mut harness = Harness::attached(Some(1)).await;
        let first = PresentationSnapshot {
            progress: Some(vec![report(Some("set"), Some(40), 15.0)]),
            ..PresentationSnapshot::default()
        };
        harness.connect(PresentationMode::Mirror, first).await;
        assert_eq!(progress(&harness), [Some(("set".to_owned(), Some(40)))]);

        harness.deliver(Body::Progress(report(None, None, 0.0))).await;
        harness.deliver(Body::Progress(report(None, None, 0.0))).await;
        assert_eq!(
            progress(&harness),
            [None],
            "a clear of a pane that shows none says nothing"
        );

        harness.deliver(Body::Progress(report(Some("later"), None, 15.0))).await;
        harness.deliver(Body::Progress(report(Some("set"), None, -1.0))).await;
        assert!(progress(&harness).is_empty(), "a report this app cannot read");

        harness
            .deliver(Body::Progress(report(Some("error"), Some(900), 15.0)))
            .await;
        assert_eq!(progress(&harness), [Some(("error".to_owned(), Some(100)))]);
        harness.tick_after(Duration::from_secs(10)).await;
        assert!(progress(&harness).is_empty());
        harness.tick_after(Duration::from_secs(6)).await;
        assert_eq!(progress(&harness), [None], "its time ran out");

        harness
            .deliver(Body::Progress(report(Some("indeterminate"), None, 15.0)))
            .await;
        progress(&harness);
        harness.end(ChannelEnd::Lost("gone".to_owned())).await;
        assert_eq!(progress(&harness), [None]);
    });
}

#[test]
fn a_programs_own_progress_runs_out_after_15_seconds_with_no_new_report() {
    local(async {
        let mut harness = Harness::attached(Some(1)).await;
        harness
            .connect(PresentationMode::Mirror, PresentationSnapshot::default())
            .await;
        let pane = PaneRef {
            machine_id: MACHINE.to_owned(),
            session_id: SESSION.to_owned(),
            pane_id: PANE.to_owned(),
        };
        let reported = PaneProgress {
            state: ProgressState::Set,
            percent: Some(40),
        };
        let event = harness
            .presentations
            .borrow_mut()
            .program_progress(&pane, Some(reported), harness.now.get());
        harness.events.borrow_mut().extend(event);
        assert_eq!(progress(&harness), [Some(("set".to_owned(), Some(40)))]);

        harness.tick_after(Duration::from_secs(10)).await;
        assert!(progress(&harness).is_empty());
        harness.tick_after(Duration::from_secs(6)).await;
        assert_eq!(progress(&harness), [None]);
    });
}
