use gpui_kit::TestAppContext;
use ngterm_core::persist::AppSettings;

use super::*;
use crate::settings::keyboard::tests::press;
use crate::settings::phones::tests::{Host, pass, phones};
use crate::settings::tests::{bounds, click};

fn code() -> PairingCode {
    PairingCode {
        host: "box.tail.net".to_owned(),
        port: 22,
        user: "me".to_owned(),
        fingerprints: vec!["SHA256:abc".to_owned()],
        invite_seed: None,
        confirm: false,
    }
}

#[test]
fn a_code_draws_whole_device_pixels_with_a_quiet_zone() {
    for (scale, least) in [
        (1.0, SQUARE),
        (1.25, SQUARE),
        (1.5, SQUARE),
        (2.0, SQUARE),
        (1.0, LOW_SQUARE),
    ] {
        let picture = Picture::of(&code(), least, scale).unwrap();
        let device = f32::from(picture.module) * scale;
        assert!((device - device.round()).abs() < 1e-3, "{scale}: {device}");
        assert!(f32::from(picture.side()) >= least, "{scale}");
        let dark: i32 = picture.runs().iter().map(|(_, _, length)| length).sum();
        let expected = (0..picture.code.size())
            .flat_map(|y| (0..picture.code.size()).map(move |x| (x, y)))
            .filter(|&(x, y)| picture.code.get_module(x, y))
            .count();
        assert_eq!(
            usize::try_from(dark).unwrap(),
            expected,
            "each dark module is in one run"
        );
    }
}

#[gpui_kit::test]
fn the_dialog_fits_the_popup_and_copies_the_code_concealed(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    let dialog = bounds(cx, "settings-phones-dialog");
    for id in ["settings-phones-qr", "settings-phones-address", "settings-phones-copy"] {
        let part = bounds(cx, id);
        assert!(
            dialog.contains(&part.origin) && dialog.contains(&part.bottom_right()),
            "{id}"
        );
    }

    click(cx, "settings-phones-copy");
    let Step::Issued(code, _) = phones(&h, cx).read_with(cx, |phones, _| phones.adding().unwrap().step.clone()) else {
        panic!("no code");
    };
    let copied = crate::terminal::copied_mimes();
    assert_eq!(copied[0], ("text/plain".to_owned(), code.url().into_bytes()));
    assert!(copied.len() > 1, "a mark tells clipboard managers to keep no copy");
}

#[gpui_kit::test]
fn every_window_shows_the_code_its_deadline_and_the_buttons_together(cx: &mut TestAppContext) {
    let host = Host::new();
    let (_h, cx) = host.page(cx, AppSettings::default());
    click(cx, "settings-phones-add");
    for height in [400., 520., LOW, 900.] {
        cx.simulate_resize(gpui_kit::size(px(640.), px(height)));
        cx.run_until_parked();
        let content = bounds(cx, "settings-phones-content");
        for id in [
            "settings-phones-qr",
            "settings-phones-address",
            "settings-phones-deadline",
        ] {
            let part = bounds(cx, id);
            assert!(
                part.top() >= content.top() && part.bottom() <= content.bottom(),
                "{id} at {height}: {part:?} in {content:?}"
            );
        }
        let (dialog, copy) = (bounds(cx, "settings-phones-dialog"), bounds(cx, "settings-phones-copy"));
        assert!(
            content.bottom() <= copy.top() && copy.bottom() <= dialog.bottom(),
            "{height}"
        );
        assert!(dialog.bottom() <= px(height), "{height}: {dialog:?}");
    }
}

#[gpui_kit::test]
fn return_closes_the_dialog_once_the_phone_is_added(cx: &mut TestAppContext) {
    let host = Host::new();
    let (h, cx) = host.page(cx, AppSettings::default());
    click(cx, "settings-phones-add");
    cx.run_until_parked();
    press(cx, "enter");
    assert!(phones(&h, cx).read_with(cx, |phones, _| phones.adding().is_some()));

    host.scan("A phone with a very long name that takes more than one line of the dialog");
    pass(cx, std::time::Duration::from_secs(1));
    bounds(cx, "settings-phones-added");
    press(cx, "enter");
    assert!(phones(&h, cx).read_with(cx, |phones, _| phones.adding().is_none()));
}
