//! What a page's web view is made with: which scripts run, in which world, and what the page can reach. The rules are
//! the desktop's; this is the one place that puts them together for a phone.

use ngterm_core::html::bridge::{GUARD_SCRIPT, HANDLER_NAME, RELAY_SCRIPT, WORLD, adapter_script, helper_script};
use ngterm_core::html::text_address::{shows_html_text, text_uri};
use ngterm_core::html::{HtmlOverlay, HtmlOverlayTheme, HtmlPageKind, REPLICA_SCHEME, renderer, text_bridge};
use ngterm_core::remote::page_tunnel::TunnelPlan;
use ngterm_core::remote::peer::RemotePeer;
use serde_json::json;

use super::records::{PageCookie, PageHandler, PageScript, PageSetup, PageText};

const THEME_WORLD: &str = "ngterm-theme";

/// The rules of a page that must not reach the network, as the desktop's `WebKit` blocks it.
const NO_NETWORK: &str = r#"[{"trigger":{"url-filter":"^https?://"},"action":{"type":"block"}},{"trigger":{"url-filter":"^wss?://"},"action":{"type":"block"}},{"trigger":{"url-filter":"^ftps?://"},"action":{"type":"block"}}]"#;

/// What leaves a page's text no origin, and thus no store and no cookies, as on the desktop. The scripts of the app and
/// a page's own refresh stop without `allow-scripts`, and the others are how the app hears of a form, a link to a new
/// window and a download.
const NO_ORIGIN: &str = "sandbox allow-downloads allow-forms allow-popups allow-scripts";

/// The rules of a page that loads through its forward at `plan`: it reaches no other port of that host. A cookie knows
/// no port, so whatever listens there would get the page's secret. `WebKit` matches the whole address, with the user
/// info that can come before the host.
fn own_port_alone(plan: &TunnelPlan) -> String {
    let literal = |text: &str| text.replace('.', r"\.");
    let host = literal(plan.local_url.host_str().unwrap_or_default());
    let own = literal(&plan.local_url.origin().ascii_serialization());
    let own = own.trim_start_matches("http://");
    let user = "([^/?#]*@)?";
    let rule = |filter: String, action| json!({"trigger": {"url-filter": filter}, "action": {"type": action}});
    json!([
        rule(format!("^[^:]+://{user}{host}[:/]"), "block"),
        rule(format!("^http://{user}{own}/"), "ignore-previous-rules"),
        rule(format!("^ws://{user}{own}/"), "ignore-previous-rules"),
    ])
    .to_string()
}

/// Keeps files that the user drags over a page out of it. A canceled dragover would accept the drop, so the page is
/// only kept from the event.
const DROP_GUARD: &str = r"(() => {
  const carriesFiles = (event) => !!event.dataTransfer && Array.from(event.dataTransfer.types || []).includes('Files');
  for (const type of ['dragenter', 'dragover', 'drop']) {
    window.addEventListener(type, (event) => {
      if (!carriesFiles(event)) return;
      if (type === 'drop') event.preventDefault();
      event.stopImmediatePropagation();
    }, true);
  }
})();";

/// Gives a page that was not written for a phone the phone's width.
const VIEWPORT: &str = r#"(() => {
  if (document.querySelector('meta[name="viewport"]')) return;
  const meta = document.createElement('meta');
  meta.name = 'viewport';
  meta.content = 'width=device-width, initial-scale=1';
  (document.head || document.documentElement).appendChild(meta);
})();"#;

/// The scripts whose names a page uses, in the names of the app that opened it.
struct Named {
    relay: &'static str,
    helper: String,
    adapter: String,
    theme: String,
}

/// The one place that takes the app of a page: every app's page gets ngterm's names.
fn named(_app: RemotePeer, overlay: &HtmlOverlay, theme: &HtmlOverlayTheme) -> Named {
    Named {
        relay: RELAY_SCRIPT,
        helper: helper_script(RemotePeer::Ngterm),
        adapter: adapter_script(RemotePeer::Ngterm),
        theme: theme.script(overlay.themed(), RemotePeer::Ngterm),
    }
}

fn script(source: impl Into<String>, world: Option<&str>) -> PageScript {
    PageScript {
        source: source.into(),
        world: world.map(str::to_owned),
        at_end: false,
        all_frames: false,
    }
}

fn at_end(script: PageScript) -> PageScript {
    PageScript { at_end: true, ..script }
}

/// The scripts of page `overlay`, which `app` opened.
pub(super) fn scripts(overlay: &HtmlOverlay, app: RemotePeer, theme: &HtmlOverlayTheme) -> Vec<PageScript> {
    let kind = overlay.source.kind();
    let javascript = overlay.flags.javascript;
    // where the page's own scripts run, the guard must replace what they call
    let guarded = (!javascript).then_some(WORLD);
    let mut scripts: Vec<PageScript> = [GUARD_SCRIPT, DROP_GUARD]
        .into_iter()
        .map(|guard| PageScript {
            all_frames: true,
            ..script(guard, guarded)
        })
        .collect();
    let named = named(app, overlay, theme);
    if !matches!(kind, HtmlPageKind::Image | HtmlPageKind::Pdf) {
        scripts.push(script(named.theme, Some(THEME_WORLD)));
    }
    if matches!(
        kind,
        HtmlPageKind::File | HtmlPageKind::Document | HtmlPageKind::Markdown | HtmlPageKind::Text
    ) {
        scripts.push(at_end(script(VIEWPORT, Some(THEME_WORLD))));
    }
    if let Some(renderer) = renderer::renderer(&overlay.source) {
        scripts.push(at_end(script(renderer, Some(renderer::WORLD))));
        return scripts;
    }
    if overlay.bridged() {
        if javascript {
            scripts.push(script(named.relay, Some(WORLD)));
            scripts.push(script(named.helper, None));
        }
        scripts.push(at_end(script(named.adapter, Some(WORLD))));
    }
    scripts
}

/// What the web view of page `overlay`, which `app` opened, is made with; `forward` is the way of a page on the
/// loopback of its machine.
pub(super) fn setup(
    overlay: &HtmlOverlay,
    app: RemotePeer,
    theme: &HtmlOverlayTheme,
    forward: Option<(&TunnelPlan, PageCookie)>,
) -> PageSetup {
    let mut handlers = Vec::new();
    if overlay.bridged() {
        handlers.push(PageHandler {
            name: HANDLER_NAME.to_owned(),
            world: WORLD.to_owned(),
            replies: true,
        });
    }
    if overlay.source.kind().is_viewer() {
        handlers.push(PageHandler {
            name: text_bridge::HANDLER.to_owned(),
            world: renderer::WORLD.to_owned(),
            replies: false,
        });
    }
    let (plan, cookie) = forward.unzip();
    let off_network = overlay.blocks_network().then(|| NO_NETWORK.to_owned());
    PageSetup {
        javascript: overlay.flags.javascript,
        scheme: REPLICA_SCHEME.to_owned(),
        text: shows_html_text(&overlay.source).then(|| PageText {
            address: text_uri(overlay.id),
            policy: NO_ORIGIN.to_owned(),
        }),
        handlers,
        scripts: scripts(overlay, app, theme),
        renderer_world: renderer::WORLD.to_owned(),
        content_rules: off_network.or_else(|| plan.map(own_port_alone)),
        cookie,
    }
}

#[cfg(test)]
mod tests {
    use ngterm_core::html::{HtmlPageFlags, HtmlSource, ReplicaContent};

    use super::*;

    fn replica(content: ReplicaContent, javascript: bool) -> HtmlOverlay {
        let source = HtmlSource::Replica {
            path: "/srv/page".to_owned(),
            content,
        };
        page(source, javascript)
    }

    fn page(source: HtmlSource, javascript: bool) -> HtmlOverlay {
        HtmlOverlay::new(
            source,
            HtmlPageFlags {
                javascript,
                ..HtmlPageFlags::default()
            },
        )
    }

    fn made(overlay: &HtmlOverlay) -> PageSetup {
        let theme = HtmlOverlayTheme::new("#000000", "#ffffff", true, &[]);
        setup(overlay, RemotePeer::Ngterm, &theme, None)
    }

    fn adapter() -> String {
        adapter_script(RemotePeer::Ngterm)
    }

    fn helper() -> String {
        helper_script(RemotePeer::Ngterm)
    }

    fn has(setup: &PageSetup, source: &str) -> bool {
        setup.scripts.iter().any(|script| script.source == source)
    }

    #[test]
    fn a_page_without_js_keeps_its_own_world_empty() {
        let setup = made(&replica(ReplicaContent::Html, false));
        assert!(!setup.javascript);
        assert!(setup.scripts.iter().all(|script| script.world.is_some()));
        assert!(has(&setup, &adapter()) && !has(&setup, &helper()));
    }

    #[test]
    fn the_bridge_handler_is_only_in_the_bridges_own_world_and_main_frame() {
        let setup = made(&replica(ReplicaContent::Html, true));
        assert!(setup.javascript);
        assert_eq!(setup.handlers.len(), 1);
        let handler = &setup.handlers[0];
        assert_eq!((handler.world.as_str(), handler.replies), (WORLD, true));
        let own: Vec<&PageScript> = setup.scripts.iter().filter(|script| script.world.is_none()).collect();
        assert!(own.iter().all(|script| !script.source.contains("messageHandlers")));
        for source in [RELAY_SCRIPT, &helper(), &adapter()] {
            let script = setup.scripts.iter().find(|script| script.source == source).unwrap();
            assert!(!script.all_frames);
        }
    }

    #[test]
    fn a_page_of_another_machine_kind_gets_no_bridge() {
        let url = HtmlSource::Url("https://example.com/".parse().unwrap());
        for overlay in [
            page(url, true),
            replica(ReplicaContent::Document, false),
            replica(ReplicaContent::Markdown, false),
            replica(ReplicaContent::Pdf, false),
            replica(ReplicaContent::Text { line: None }, false),
        ] {
            let setup = made(&overlay);
            assert!(setup.handlers.iter().all(|handler| !handler.replies));
            assert!(!has(&setup, &adapter()) && !has(&setup, RELAY_SCRIPT));
        }
    }

    #[test]
    fn a_renderer_runs_apart_from_the_page() {
        for content in [ReplicaContent::Markdown, ReplicaContent::Text { line: None }] {
            let setup = made(&replica(content, false));
            assert_eq!(setup.renderer_world, renderer::WORLD);
            assert_eq!(setup.handlers[0].name, text_bridge::HANDLER);
            assert_eq!(setup.handlers[0].world, renderer::WORLD);
            let rendered = setup.scripts.last().unwrap();
            assert_eq!(rendered.world.as_deref(), Some(renderer::WORLD));
            assert!(rendered.at_end);
        }
    }

    #[test]
    fn a_page_wears_the_theme_and_a_page_of_text_the_phones_width() {
        for (content, themed, sized) in [
            (ReplicaContent::Html, true, true),
            (ReplicaContent::Document, true, true),
            (ReplicaContent::Markdown, true, true),
            (ReplicaContent::Text { line: None }, true, true),
            (ReplicaContent::Image { width: 1, height: 1 }, false, false),
            (ReplicaContent::Pdf, false, false),
        ] {
            let setup = made(&replica(content, false));
            assert_eq!(has(&setup, VIEWPORT), sized, "{content:?}");
            let theme = |script: &PageScript| script.source != VIEWPORT && script.world.as_deref() == Some(THEME_WORLD);
            assert_eq!(setup.scripts.iter().any(theme), themed, "{content:?}");
        }
    }

    #[test]
    fn the_file_guards_run_in_every_frame_of_every_page() {
        for javascript in [false, true] {
            let setup = made(&replica(ReplicaContent::Html, javascript));
            for guard in [GUARD_SCRIPT, DROP_GUARD] {
                let script = setup.scripts.iter().find(|script| script.source == guard).unwrap();
                assert!(script.all_frames && !script.at_end);
                assert_eq!(script.world.is_none(), javascript);
            }
        }
    }

    #[test]
    fn a_forwarded_page_reaches_no_other_port_of_its_host() {
        let filters = |address, local| {
            let plan = TunnelPlan::new(address, local).unwrap();
            let cookie = PageCookie {
                host: "h".to_owned(),
                name: "n".to_owned(),
                value: "v".to_owned(),
            };
            let theme = HtmlOverlayTheme::new("#000000", "#ffffff", true, &[]);
            let overlay = page(HtmlSource::Url(plan.local_url.clone()), true);
            let made = setup(&overlay, RemotePeer::Ngterm, &theme, Some((&plan, cookie)));
            let rules: Vec<serde_json::Value> = serde_json::from_str(&made.content_rules.unwrap()).unwrap();
            let of = |action: &str| -> Vec<String> {
                let own = rules.iter().filter(|rule| rule["action"]["type"] == action);
                own.map(|rule| rule["trigger"]["url-filter"].as_str().unwrap().to_owned())
                    .collect()
            };
            assert_eq!(rules[0]["action"]["type"], "block", "a later rule lifts an earlier one");
            (of("block"), of("ignore-previous-rules"))
        };
        let (blocked, open) = filters("http://127.0.0.1:3000/a", 41000);
        // each filter also takes an address with user info before its host
        assert_eq!(blocked, [r"^[^:]+://([^/?#]*@)?127\.0\.0\.1[:/]"]);
        assert_eq!(
            open,
            [
                r"^http://([^/?#]*@)?127\.0\.0\.1:41000/",
                r"^ws://([^/?#]*@)?127\.0\.0\.1:41000/"
            ]
        );
        assert_eq!(filters("http://user:key@127.0.0.1:3000/a", 41000), (blocked, open));
        let (_, open) = filters("http://app.localhost/", 80);
        assert_eq!(
            open,
            [
                r"^http://([^/?#]*@)?app\.localhost/",
                r"^ws://([^/?#]*@)?app\.localhost/"
            ]
        );
    }

    #[test]
    fn only_a_page_of_an_html_files_text_has_an_address_for_it_with_no_origin() {
        let document = replica(ReplicaContent::Document, false);
        let text = made(&document).text.unwrap();
        assert_eq!(text.address, format!("ngterm-text://{}/", document.id));
        let mut policy = text.policy.split(' ');
        assert_eq!(policy.next(), Some("sandbox"));
        assert!(policy.all(|token| token != "allow-same-origin"));
        for content in [
            ReplicaContent::Html,
            ReplicaContent::Markdown,
            ReplicaContent::Text { line: None },
            ReplicaContent::Image { width: 1, height: 1 },
            ReplicaContent::Pdf,
        ] {
            assert_eq!(made(&replica(content, true)).text, None, "{content:?}");
        }
    }

    #[test]
    fn a_document_and_a_pdf_stay_off_the_network() {
        for (content, blocked) in [
            (ReplicaContent::Document, true),
            (ReplicaContent::Pdf, true),
            (ReplicaContent::Html, false),
        ] {
            let rules = made(&replica(content, false)).content_rules;
            assert_eq!(rules.is_some(), blocked);
            if let Some(rules) = rules {
                let rules: serde_json::Value = serde_json::from_str(&rules).unwrap();
                assert_eq!(rules.as_array().map(Vec::len), Some(3));
            }
        }
    }
}
