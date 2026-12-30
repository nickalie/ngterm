//! Pages on the phone: a page a machine opened over an attached session or one of its panes, and a page session. The
//! machine hands a page over as it does to a desktop; the core decides everything about it, and the app draws one web
//! view for each page.
//!
//! - **The app's part.** [`crate::MobileCore::show_pages`] declares pages before a session is attached; a machine
//!   hands an app that does not no page. [`MobileEvent::PageOpened`](crate::MobileEvent::PageOpened) carries the
//!   page and the whole [`PageSetup`] of its web view: the app adds nothing to it. The web view does the
//!   [`PageCommand`]s in order and reports each load, address and answer as a [`PageReport`]. It asks
//!   [`crate::MobileCore::page_navigation`] before each navigation, [`crate::MobileCore::page_resource`] for each read
//!   of the page's own scheme and [`crate::MobileCore::page_request`] for each request the bridge posts.
//! - **What a page gets.** What it gets on a desktop, and no more: with no `--js` its own JavaScript is off; the bridge
//!   is only in its own world of the main frame of a file page; which commands it may send, and to which target, its
//!   machine checks; a document and a PDF reach no network. The app must refuse what no rule here decides: downloads,
//!   new windows, dialogs, file choosers, and the camera and microphone. A page that calls `window.close()` goes as
//!   with the Close of its bar.
//! - **The content.** An HTML page loads through its own scheme, file by file, over the page's channel (`ngtermctl
//!   session overlay page-serve`). Markdown, an image, a clicked HTML file, a PDF and a text file or log are read
//!   whole and built here ([`ngterm_core::html::renderer`]). A URL page loads its address.
//! - **A page on the machine's own loopback** loads through a port on the phone's loopback (the `forward` module), which takes
//!   only the connections with the page's own cookie. When the machine's options for the phone's key forbid the
//!   forward, the core renews them (`ngtermctl phone upgrade --key`) and tries once more. A page session on the
//!   machine's loopback is refused, as a desktop refuses it.
//! - **How a page goes.** The app closes it, the machine takes it back or closes it, or its channel or forward ends: the
//!   page's machine hears which. A page that goes with its whole stream (the connection, the session or the app went)
//!   sends no notice, as the end of the stream tells it (`page::notice`). A page session keeps its page while its
//!   connection is down and goes on with it; a reload asked for meanwhile waits for the connection.
//!
//! No page's content, address or request goes into the log ([`crate::applog`]).

pub(crate) mod forward;
pub(crate) mod page;
mod records;
mod setup;
mod text;

pub use self::records::{
    PageCommand, PageCookie, PageEnd, PageError, PageFile, PageHandler, PageLoad, PageNavigation, PageReport,
    PageScript, PageSessionState, PageSetup, PageTarget, PageTheme, RemotePage,
};
