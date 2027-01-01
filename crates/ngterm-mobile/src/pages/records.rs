//! What the app sees of a page, tells of its web view, and is asked to do with it.

use ngterm_core::html::{HtmlLoadState, HtmlOverlayTheme, theme, viewer};

/// A page a machine opened, as the app shows it: over a pane, over a whole session, or as a page session.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a record for the apps: each is a fact of its own"
)]
pub struct RemotePage {
    /// What the page calls name it by. A page handed over again has another id.
    pub id: String,
    pub machine_id: String,
    /// The session the page covers, or the page session itself.
    pub session_id: String,
    /// The pane the page covers; `None` when it covers the whole session.
    pub pane_id: Option<String>,
    /// Whether it is a page session, which nothing can hide.
    pub is_session: bool,
    /// What the machine names the page by, never the page's own words.
    pub name: String,
    /// The page's own title.
    pub title: Option<String>,
    /// Whether the user can go back and forward, and where to now.
    pub navigation: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub load: PageLoad,
    /// Whether a load has finished once: what the page showed then stays while it loads again.
    pub content_shown: bool,
    pub hidden: bool,
    /// The page asks for files, which a phone cannot give it.
    pub wants_files: bool,
    /// Whether [`crate::MobileCore::search_page`] does something: the page shows a text file or a log.
    pub searchable: bool,
    /// The `#rrggbb` color behind the page.
    pub background: String,
}

/// How a page's load stands.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PageLoad {
    Loading,
    Loaded,
    Failed { reason: String },
}

impl PageLoad {
    pub(super) fn of(state: HtmlLoadState, error: Option<&str>) -> Self {
        match state {
            HtmlLoadState::Loading => Self::Loading,
            HtmlLoadState::Loaded => Self::Loaded,
            HtmlLoadState::Failed => Self::Failed {
                reason: match error {
                    // the page's machine hears upstream's words, which say nothing to a user
                    Some(viewer::PROCESS_ENDED) => "the page stopped unexpectedly",
                    Some(reason) => reason,
                    None => "the page could not be loaded",
                }
                .to_owned(),
            },
        }
    }
}

/// Why a page went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PageEnd {
    /// The app closed it ([`crate::MobileCore::close_page`]) or left its session.
    Closed,
    /// Its machine took it back or closed it.
    TakenBack,
    /// Its connection went. Its machine hands it over again if it still has it.
    Lost,
}

impl PageEnd {
    /// The end's name, for the log.
    #[must_use]
    pub fn class(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::TakenBack => "taken-back",
            Self::Lost => "lost",
        }
    }
}

/// How a page session stands ([`crate::MobileCore::open_page_session`]).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PageSessionState {
    Opening,
    Live,
    /// The machine or the page's connection went; the core tries again by itself.
    Reconnecting,
    /// The machine refused the page. Nothing tries again.
    Failed {
        reason: String,
    },
}

impl PageSessionState {
    /// The state's name, for the log.
    #[must_use]
    pub fn class(&self) -> &'static str {
        match self {
            Self::Opening => "opening",
            Self::Live => "live",
            Self::Reconnecting => "reconnecting",
            Self::Failed { .. } => "failed",
        }
    }
}

/// The colors a page is drawn in, each a `#rrggbb`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PageTheme {
    pub background: String,
    pub foreground: String,
    pub dark: bool,
    /// The sixteen colors of the terminal, or none.
    pub palette: Vec<String>,
}

impl PageTheme {
    /// These colors for a page with `background` of its own, on which the text must stay readable.
    pub(super) fn over(&self, background: Option<&str>) -> HtmlOverlayTheme {
        let Some((color, dark)) = background.and_then(|color| Some((color, dark(color)?))) else {
            return HtmlOverlayTheme::new(&self.background, &self.foreground, self.dark, &self.palette);
        };
        let foreground = match dark {
            _ if dark == self.dark => self.foreground.as_str(),
            true => "#ffffff",
            false => "#000000",
        };
        HtmlOverlayTheme::new(color, foreground, dark, &self.palette)
    }
}

impl Default for PageTheme {
    fn default() -> Self {
        Self {
            background: "#000000".to_owned(),
            foreground: "#ffffff".to_owned(),
            dark: true,
            palette: Vec::new(),
        }
    }
}

/// Whether the `#rrggbb` color reads as dark; `None` for any other text.
fn dark(color: &str) -> Option<bool> {
    let digits = color.strip_prefix('#').filter(|digits| digits.len() == 6)?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    let part = |shift: u32| f64::from((value >> shift) & 0xff) / 255.0;
    Some(theme::is_dark(part(16), part(8), part(0)))
}

/// What a page's web view is made with. It is complete: a web view must get nothing else.
///
/// Its browser store is always a new one that is kept nowhere, and it goes with the web view.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PageSetup {
    /// Whether the page's own JavaScript runs. The scripts below run either way.
    pub javascript: bool,
    /// The address scheme of the page's files, whose reads go to [`crate::MobileCore::page_resource`].
    pub scheme: String,
    /// Where the page's document is, when that is the text of an HTML file.
    pub text: Option<PageText>,
    pub handlers: Vec<PageHandler>,
    pub scripts: Vec<PageScript>,
    /// The world [`PageCommand::Run`] runs in.
    pub renderer_world: String,
    /// The content rules (a `WebKit` content rule list) that limit what the page reaches: nothing of the network for a
    /// document and a PDF, and no other port of its host for a page with a cookie. A web view that cannot take them
    /// must not load the page: it reports [`PageReport::Failed`], and tries them again at the next load.
    pub content_rules: Option<String>,
    /// The cookie to put into the page's store before its first load.
    pub cookie: Option<PageCookie>,
}

/// The text of an HTML file that is a page's document. The page can load it again by itself (a script, a refresh, a
/// link, a form), so each load of its address is a new read of [`crate::MobileCore::page_resource`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PageText {
    /// The one address of its scheme that the core answers this page, with any query.
    pub address: String,
    /// The Content-Security-Policy that each answer there must carry: it leaves the page no origin.
    pub policy: String,
}

/// A handler the page's scripts post to.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PageHandler {
    pub name: String,
    /// The one world that has it. The page's own scripts run in another.
    pub world: String,
    /// Whether the post waits for the answer of [`crate::MobileCore::page_request`]. A post to any other handler goes
    /// into a [`PageReport::Posted`].
    pub replies: bool,
}

/// A script to install in the page.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PageScript {
    pub source: String,
    /// The world it runs in; `None` for the page's own.
    pub world: Option<String>,
    /// At the document's end, not its start.
    pub at_end: bool,
    /// In every frame, not the main one alone.
    pub all_frames: bool,
}

/// A cookie for a page's own store. Its value is a secret: it goes into no log.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct PageCookie {
    pub host: String,
    pub name: String,
    pub value: String,
}

impl std::fmt::Debug for PageCookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PageCookie").finish_non_exhaustive()
    }
}

/// What a page's web view must do, in the order the commands come.
#[derive(Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PageCommand {
    Load {
        address: String,
    },
    /// Load this text as the page, at `about:blank`.
    Show {
        html: String,
    },
    /// Load again what the web view shows.
    Reload,
    Back,
    Forward,
    /// Run `script` in the renderer's world and give its string to [`PageReport::Answer`] with `call`, or `None` when
    /// it fails.
    Run {
        call: u64,
        script: String,
    },
    /// Take these scripts in place of the installed ones, for the next load.
    Install {
        scripts: Vec<PageScript>,
    },
    /// Ask the user whether the phone's browser may open `address`.
    Offer {
        address: String,
    },
}

/// A command's address, page text and script belong to the page: a log that prints one gets its name alone.
impl std::fmt::Debug for PageCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Load { .. } => "Load",
            Self::Show { .. } => "Show",
            Self::Reload => "Reload",
            Self::Back => "Back",
            Self::Forward => "Forward",
            Self::Run { .. } => "Run",
            Self::Install { .. } => "Install",
            Self::Offer { .. } => "Offer",
        })
    }
}

/// What a page's web view did. Only the main frame's loads are reported.
#[derive(Clone, PartialEq, uniffi::Enum)]
pub enum PageReport {
    Started,
    Committed,
    Finished,
    Failed {
        reason: String,
    },
    /// The next load took this one's place.
    Cancelled,
    /// `WebKit` ended the load for a policy's answer.
    Interrupted {
        reason: String,
    },
    /// The page's process ended.
    ProcessEnded,
    /// The main frame's response arrived. `shows` is false for a download, and for a type the web view cannot show,
    /// which the web view must refuse.
    Responded {
        shows: bool,
    },
    /// The web view's address, title or history changed.
    Shown {
        address: Option<String>,
        title: Option<String>,
        can_go_back: bool,
        can_go_forward: bool,
    },
    /// The string a [`PageCommand::Run`] gave.
    Answer {
        call: u64,
        value: Option<String>,
    },
    /// A handler that does not reply got `body`, as JSON, from the main frame.
    Posted {
        body: String,
    },
}

impl std::fmt::Debug for PageReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Started => "Started",
            Self::Committed => "Committed",
            Self::Finished => "Finished",
            Self::Failed { .. } => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Interrupted { .. } => "Interrupted",
            Self::ProcessEnded => "ProcessEnded",
            Self::Responded { .. } => "Responded",
            Self::Shown { .. } => "Shown",
            Self::Answer { .. } => "Answer",
            Self::Posted { .. } => "Posted",
        })
    }
}

/// Where a navigation of a page would land.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PageTarget {
    MainFrame,
    Subframe,
    NewWindow,
}

/// What a web view does with a navigation.
#[derive(Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PageNavigation {
    Allow,
    Refuse,
    /// Refuse it, and ask the user whether the phone's browser may open `address`.
    Offer {
        address: String,
    },
}

impl std::fmt::Debug for PageNavigation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Allow => "Allow",
            Self::Refuse => "Refuse",
            Self::Offer { .. } => "Offer",
        })
    }
}

/// A file a page read from its machine.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct PageFile {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for PageFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PageFile")
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// Why a page's read or request failed, in words for the page.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum PageError {
    #[error("{reason}")]
    Refused { reason: String },
}

impl From<String> for PageError {
    fn from(reason: String) -> Self {
        Self::Refused { reason }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_background_keeps_the_text_readable() {
        let theme = PageTheme {
            background: "#101010".to_owned(),
            foreground: "#eeeeee".to_owned(),
            dark: true,
            palette: Vec::new(),
        };
        let shown = |background| {
            let theme = theme.over(background);
            (theme.background, theme.foreground, theme.dark)
        };
        let colors = |background: &str, foreground: &str, dark| (background.to_owned(), foreground.to_owned(), dark);
        assert_eq!(shown(None), colors("#101010", "#eeeeee", true));
        assert_eq!(shown(Some("#202020")), colors("#202020", "#eeeeee", true));
        assert_eq!(shown(Some("#ffffff")), colors("#ffffff", "#000000", false));
        assert_eq!(shown(Some("red")), colors("#101010", "#eeeeee", true));
        let light = PageTheme {
            dark: false,
            ..theme.clone()
        };
        assert_eq!(light.over(Some("#000000")).foreground, "#ffffff");
    }

    #[test]
    fn a_printed_record_shows_nothing_of_the_page() {
        let secret = "s3cret";
        let owned = || secret.to_owned();
        let printed = [
            format!("{:?}", PageCommand::Load { address: owned() }),
            format!("{:?}", PageCommand::Show { html: owned() }),
            format!("{:?}", PageCommand::Offer { address: owned() }),
            format!("{:?}", PageCommand::Install { scripts: Vec::new() }),
            format!(
                "{:?}",
                PageCommand::Run {
                    call: 1,
                    script: owned()
                }
            ),
            format!("{:?}", PageReport::Posted { body: owned() }),
            format!("{:?}", PageReport::Failed { reason: owned() }),
            format!("{:?}", PageReport::Interrupted { reason: owned() }),
            format!(
                "{:?}",
                PageReport::Answer {
                    call: 1,
                    value: Some(owned())
                }
            ),
            format!(
                "{:?}",
                PageReport::Shown {
                    address: Some(owned()),
                    title: None,
                    can_go_back: false,
                    can_go_forward: false
                }
            ),
            format!("{:?}", PageNavigation::Offer { address: owned() }),
            format!(
                "{:?}",
                PageCookie {
                    host: owned(),
                    name: owned(),
                    value: owned()
                }
            ),
            format!(
                "{:?}",
                PageFile {
                    mime_type: owned(),
                    bytes: Vec::new()
                }
            ),
        ];
        for text in printed {
            assert!(!text.contains(secret), "{text}");
        }
        let plain = [PageCommand::Reload, PageCommand::Back, PageCommand::Forward];
        assert_eq!(format!("{plain:?}"), "[Reload, Back, Forward]");
        let plain = [
            PageReport::Started,
            PageReport::Committed,
            PageReport::Finished,
            PageReport::Cancelled,
            PageReport::ProcessEnded,
            PageReport::Responded { shows: true },
        ];
        assert_eq!(
            format!("{plain:?}"),
            "[Started, Committed, Finished, Cancelled, ProcessEnded, Responded]"
        );
        assert_eq!(
            format!("{:?}", [PageNavigation::Allow, PageNavigation::Refuse]),
            "[Allow, Refuse]"
        );
    }
}
