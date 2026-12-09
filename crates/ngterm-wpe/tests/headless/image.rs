//! An image page (`ngterm_core::html::image_page::html_at`): an `about:blank` document whose picture its page scheme
//! serves, under a policy that loads images from that scheme's origin alone (upstream's `ImagePageSource`, bab9fa43).

use std::time::{Duration, Instant};

use ngterm_wpe::{Event, Load, SchemeResponse, Settings};

use crate::cases::Context;
use crate::support::{Harness, Outcome, SCHEME, ensure};

/// A 3x2 red PNG.
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 3, 0, 0, 0, 2, 8, 6, 0, 0, 0, 157, 116, 102,
    26, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240, 31, 134, 25, 144, 57, 0, 155, 126, 11, 245, 114,
    176, 185, 60, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

/// The document `image_page::html_at` builds for a picture at `src`, served from `origin`.
fn document(origin: &str, src: &str) -> Load {
    Load::Html {
        html: format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" \
             content=\"default-src 'none'; img-src {origin}; style-src 'unsafe-inline'\"><style>\
             html,body{{margin:0;height:100%;background:transparent;overflow:hidden}}\
             img{{display:block;width:100%;height:100%;object-fit:contain}}\
             </style></head><body><img alt=\"\" decoding=\"sync\" src=\"{src}\"></body></html>"
        ),
        base_uri: None,
    }
}

/// The page's picture loads from its scheme address with no file access or script of the page's own: the scheme is
/// asked for it once and the picture decodes at its size.
pub fn served_picture(h: &Harness, _: &Context) -> Outcome {
    let origin = format!("{SCHEME}://0c6f");
    let src = format!("{origin}/image/1");
    let view = h.view(h.ephemeral(), Settings::overlay(false));
    h.host.load(view, document(&origin, &src));
    let read = h.scheme_request(|request| request.uri == src)?;
    ensure(read.view == Some(view), || format!("the read names its page: {read:?}"))?;
    h.host.finish_scheme_request(
        read.token,
        SchemeResponse::Bytes {
            data: PNG.to_vec(),
            mime: "image/png".to_owned(),
        },
    );
    h.finished(view)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut size = None;
    while size.as_deref() != Some("\"3x2\"") && Instant::now() < deadline {
        size = h.evaluate(
            view,
            "(i => i.complete ? `${i.naturalWidth}x${i.naturalHeight}` : '')(document.images[0])",
            None,
        )?;
    }
    ensure(size.as_deref() == Some("\"3x2\""), || {
        format!("the decoded picture: {size:?}")
    })?;
    h.idle(Duration::from_millis(300), |event| match event {
        Event::SchemeRequest(request) if request.uri == src => Some(format!("asked again: {request:?}")),
        _ => None,
    })?;
    h.host.close_view(view);
    h.forget(view);
    Ok(())
}
