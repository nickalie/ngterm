//! The target a hovered terminal link shows at its pane's bottom-left (upstream's `LinkHover`), and the pane a link is
//! clicked or hovered in ([`PaneClick`]), which decides the session a session link selects.
//!
//! The link is terminal output drawn in app chrome, and the label exists to show where a link really goes, so the
//! characters that could reorder or hide part of it are replaced before display.

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory as _};
use unicode_segmentation::UnicodeSegmentation as _;
use uuid::Uuid;

use crate::Core;
use crate::link_policy::{self, ClickOrigin};
use crate::model::StatusPane;
use crate::remote::peer::RemotePeer;

/// The longest label, in grapheme clusters (upstream's Swift `Character`s); a longer one is cut in the middle.
pub const MAX_LENGTH: usize = 120;

/// The label of a hovered link: "Session: <name>" when `session` names the session the link selects, else the link
/// itself; on one line, and cut in the middle past [`MAX_LENGTH`].
#[must_use]
pub fn label(url: &str, session: Option<&str>) -> String {
    match session {
        Some(name) => truncated(&format!("Session: {}", neutralized(name))),
        None => truncated(&neutralized(url)),
    }
}

fn neutralized(text: &str) -> String {
    text.chars()
        .map(|c| if unsafe_char(c) { '\u{FFFD}' } else { c })
        .collect()
}

fn unsafe_char(c: char) -> bool {
    matches!(
        c.general_category(),
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
    )
}

fn truncated(text: &str) -> String {
    let clusters: Vec<&str> = text.graphemes(true).collect();
    if clusters.len() <= MAX_LENGTH {
        return text.to_owned();
    }
    let head = (MAX_LENGTH - 1) / 2;
    let tail = MAX_LENGTH - 1 - head;
    [&clusters[..head], &["…"], &clusters[clusters.len() - tail..]]
        .concat()
        .concat()
}

/// Whether `url` is a session link in a form some pane may print ([`PaneClick::session_link`]), whose session only
/// the model can name.
#[must_use]
pub fn is_session_link(url: &str) -> bool {
    [RemotePeer::Ngterm, RemotePeer::Agterm]
        .into_iter()
        .any(|peer| link_policy::session_link(url, peer).is_some())
}

/// The pane a link is clicked or hovered in, as the session link and path resolution see it (upstream's
/// `linkClickOrigin` and `linkClickPane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneClick {
    pub origin: ClickOrigin,
    /// The clicked pane's identity: the origin's for a scratch running on its row's server or origin.
    pub pane: Option<Uuid>,
    /// The pane is the session's scratch.
    pub scratch: bool,
    /// The program runs on another machine, which resolves its paths and loopback links.
    pub runs_remotely: bool,
    /// The peer whose session links the pane may also print: an agterm origin's, in a pane attached from one.
    peer: Option<RemotePeer>,
}

impl PaneClick {
    /// The session a session link selects: ngterm's form, or the form of the origin the pane is attached from.
    #[must_use]
    pub fn session_link(&self, raw: &str) -> Option<Uuid> {
        link_policy::session_link(raw, RemotePeer::Ngterm)
            .or_else(|| self.peer.and_then(|peer| link_policy::session_link(raw, peer)))
    }
}

impl Core {
    /// The pane carrying `token` of `session`, for a link clicked or hovered in it; `None` when no such pane is left.
    #[must_use]
    pub fn pane_click(&self, session: Uuid, token: &str) -> Option<PaneClick> {
        let found = self.library().store_for_session(session)?.session(session)?;
        let role = found.pane_role_for_token(token)?;
        let scratch = role == StatusPane::Scratch;
        // a scratch running on its server or its origin is named by that host's identity
        let origin_scratch = found.catalog_scratch.filter(|_| scratch).map(|mark| mark.identity);
        let remote = found.remote_host_for(role).is_some();
        let origin = if scratch && origin_scratch.is_none() {
            ClickOrigin::Scratch(session)
        } else if remote {
            ClickOrigin::RemotePane(session)
        } else {
            ClickOrigin::Pane(session)
        };
        let pane = match role {
            StatusPane::Left => Some(found.pane_identity),
            StatusPane::Right => found.split_pane_identity,
            StatusPane::Scratch => origin_scratch,
        };
        let peer = found
            .remote_presentation()
            .filter(|remote| {
                (scratch && remote.binding.catalog_owned)
                    || pane
                        .is_some_and(|pane| remote.binding.remote_pane(pane).is_some() || Some(pane) == origin_scratch)
            })
            .and_then(|_| found.remote_peer());
        Some(PaneClick {
            origin,
            pane,
            scratch,
            runs_remotely: if scratch { origin_scratch.is_some() } else { remote },
            peer,
        })
    }

    /// The name of the session a session link hovered in the pane carrying `token` of `session` would select; `None`
    /// for any other link, or one that would select no session.
    #[must_use]
    pub fn session_link_name(&self, raw: &str, session: Uuid, token: &str) -> Option<String> {
        let click = self.pane_click(session, token)?;
        let id = click.session_link(raw)?;
        let (window, target) = self.library().session_link_target(id, click.origin, click.pane)?;
        Some(self.library().store(window)?.session(target)?.display_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_link_is_shown_as_is() {
        assert_eq!(label("https://example.com/a?b=1", None), "https://example.com/a?b=1");
    }

    #[test]
    fn a_session_link_names_the_session_it_selects() {
        let link = format!("ngterm://session/{}", Uuid::new_v4());

        assert_eq!(label(&link, Some("build")), "Session: build");
        assert_eq!(label(&link, None), link);
    }

    #[test]
    fn a_session_link_of_either_peer_is_one() {
        let id = Uuid::new_v4();
        for peer in [RemotePeer::Ngterm, RemotePeer::Agterm] {
            let prefix = crate::remote::peer::session_link_prefix(peer);
            assert!(is_session_link(&format!("{prefix}{id}")), "{peer:?}");
            assert!(!is_session_link(&format!("{prefix}{id}x")), "{peer:?}");
        }
        assert!(!is_session_link("https://example.com"));
    }

    #[test]
    fn a_control_or_format_scalar_is_replaced() {
        for scalar in [
            "\u{0007}", "\u{001B}", "\n", "\u{0085}", "\u{2028}", "\u{2029}", "\u{061C}", "\u{200E}", "\u{200F}",
            "\u{202A}", "\u{202B}", "\u{202C}", "\u{202D}", "\u{202E}", "\u{2066}", "\u{2067}", "\u{2068}", "\u{2069}",
            "\u{200B}", "\u{00AD}", "\u{2060}", "\u{FEFF}",
        ] {
            assert_eq!(
                label(&format!("https://a{scalar}b.com"), None),
                "https://a\u{FFFD}b.com",
                "{scalar:?}"
            );
        }
    }

    #[test]
    fn a_session_name_is_neutralized_too() {
        let link = format!("ngterm://session/{}", Uuid::new_v4());

        assert_eq!(label(&link, Some("a\u{202E}b\nc")), "Session: a\u{FFFD}b\u{FFFD}c");
    }

    #[test]
    fn a_long_link_is_cut_in_the_middle() {
        let link = format!("https://example.com/{}/end", "x".repeat(200));

        let cut = label(&link, None);

        assert_eq!(cut.graphemes(true).count(), MAX_LENGTH);
        assert!(cut.starts_with("https://example.com/"), "{cut}");
        assert!(cut.ends_with("/end"), "{cut}");
        assert!(cut.contains('…'), "{cut}");
        assert_eq!(label(&"y".repeat(MAX_LENGTH), None).chars().count(), MAX_LENGTH);
        assert_eq!(label(&"é".repeat(MAX_LENGTH + 1), None).chars().count(), MAX_LENGTH);
    }

    #[test]
    fn a_label_counts_and_cuts_whole_grapheme_clusters() {
        for cluster in ["e\u{0301}", "\u{1F44D}\u{1F3FD}", "\u{1F1FA}\u{1F1F8}"] {
            assert_eq!(
                label(&cluster.repeat(MAX_LENGTH), None),
                cluster.repeat(MAX_LENGTH),
                "{cluster:?}"
            );

            let cut = label(&cluster.repeat(MAX_LENGTH + 1), None);

            let (head, tail) = cut.split_once('…').expect("cut in the middle");
            assert_eq!(cut.graphemes(true).count(), MAX_LENGTH, "{cluster:?}");
            assert_eq!(head, cluster.repeat((MAX_LENGTH - 1) / 2), "{cluster:?}");
            assert_eq!(
                tail,
                cluster.repeat(MAX_LENGTH - 1 - (MAX_LENGTH - 1) / 2),
                "{cluster:?}"
            );
        }
    }
}
