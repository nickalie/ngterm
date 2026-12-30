//! Which app a machine runs, as the apps see it: another ngterm, or upstream agterm, whose sessions the core lists,
//! attaches and presents too, with fewer features ([`ngterm_core::remote::peer`]). The core learns it from each listing
//! ([`crate::sessions`]) and forms every later command for it, and refuses the chat calls on agterm, which has no agent
//! chat view. It reports the app on each [`RemoteSession::peer`](crate::sessions::RemoteSession) and what it lacks
//! through [`peer_capabilities`], for the apps to show: the Android and iOS apps badge such a machine and its sessions
//! with the app's name and note, and turn their chat view off.

use ngterm_core::remote::peer::{self, Capabilities, RemotePeer};

/// The app on a machine's far side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PeerKind {
    Ngterm,
    Agterm,
}

impl From<RemotePeer> for PeerKind {
    fn from(peer: RemotePeer) -> Self {
        match peer {
            RemotePeer::Ngterm => Self::Ngterm,
            RemotePeer::Agterm => Self::Agterm,
        }
    }
}

impl From<PeerKind> for RemotePeer {
    fn from(peer: PeerKind) -> Self {
        match peer {
            PeerKind::Ngterm => Self::Ngterm,
            PeerKind::Agterm => Self::Agterm,
        }
    }
}

/// What a peer offers beyond the protocol both apps speak, and the line an app shows about it.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is one feature a peer offers or lacks, independent of the others"
)]
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeerCapabilities {
    /// The agent chat view, its slash commands and uploads; the core refuses those calls without it.
    pub agent_chat: bool,
    /// The Kitty clipboard's paste bridge on a pane's attach.
    pub clipboard_bridge: bool,
    /// Renames made on the machine follow onto its sessions here.
    pub follows_renames: bool,
    /// Pages the machine opens as companions later are handed over.
    pub page_companions: bool,
    /// What the user misses, as one sentence; `None` for ngterm.
    pub note: Option<String>,
}

/// What `peer` offers; `None` reads as ngterm. The note is per machine and reads no presentation stream, so it never
/// names what only an older agterm lacks, as desktop's note before a hello answer ([`peer::stream_limits_note`]).
#[uniffi::export]
#[must_use]
pub fn peer_capabilities(peer: Option<PeerKind>) -> PeerCapabilities {
    let peer: RemotePeer = peer.map_or(RemotePeer::Ngterm, RemotePeer::from);
    let offered = Capabilities::of(peer);
    PeerCapabilities {
        agent_chat: offered.agent_chat,
        clipboard_bridge: offered.clipboard_bridge,
        follows_renames: offered.follows_renames,
        page_companions: offered.page_companions,
        note: peer::limits_note(peer),
    }
}

/// Why no phone pairs by a code that agterm shows.
pub const AGTERM_CODE: &str = "This is a pairing code of agterm, not of ngterm. Add the machine by its address.";

/// What an app says about a scanned `text` that is a pairing code of agterm; `None` for any other text.
#[uniffi::export]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "UniFFI passes the foreign side's arguments owned"
)]
pub fn agterm_code_note(text: String) -> Option<String> {
    ngterm_core::phones::is_agterm_code(&text).then(|| AGTERM_CODE.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pairing_code_of_agterm_is_named_and_no_other_text_is() {
        let fields = "h=box&u=me&fp=SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        assert_eq!(
            agterm_code_note(format!("agterm://host?{fields}")).as_deref(),
            Some(AGTERM_CODE)
        );
        for text in [
            format!("ngterm://host?{fields}"),
            "agterm://host?h=box".to_owned(),
            "hello".to_owned(),
        ] {
            assert_eq!(agterm_code_note(text), None);
        }
    }

    #[test]
    fn an_agterm_machine_offers_renames_and_page_companions_but_no_chat_and_says_what_it_lacks() {
        let agterm = peer_capabilities(Some(PeerKind::Agterm));
        assert!(!agterm.agent_chat && !agterm.clipboard_bridge && agterm.follows_renames && agterm.page_companions);
        assert_eq!(
            agterm.note.as_deref(),
            Some("Attached from agterm: the agent chat view and Kitty clipboard paste are not available")
        );
        let ngterm = peer_capabilities(Some(PeerKind::Ngterm));
        assert!(ngterm.agent_chat && ngterm.note.is_none());
        assert_eq!(peer_capabilities(None), ngterm);
        assert_eq!(RemotePeer::from(PeerKind::from(RemotePeer::Agterm)), RemotePeer::Agterm);
    }
}
