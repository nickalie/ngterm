//! Pasting and dropping files, folders and images (upstream's #1035): one precedence for every paste and drop
//! ([`offer`]), the bundle that carries files to the host running a pane's program ([`bundle`]), the private folder
//! that host stages them in ([`staging`]), and the ssh run of its `ngtermctl paste receive` ([`send`]).

pub mod bundle;
pub mod offer;
pub mod send;
pub mod staging;

pub use offer::{PasteAction, PasteOffer, PasteRoute, PasteUrl, PathDialect};

/// Why a paste copied nothing, worded for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PasteError {
    #[error("too large to paste (limit {} MB)", .0 / 1024 / 1024)]
    TooLarge(u64),
    #[error("too many files to paste (limit {0})")]
    TooManyEntries(usize),
    #[error("nothing to paste")]
    Empty,
    #[error("{0} is not a regular file or folder")]
    Unsupported(String),
    #[error("unsafe path in paste: {0}")]
    BadPath(String),
    #[error("duplicate entry in paste: {0}")]
    Duplicate(String),
    #[error("unsupported paste format")]
    UnsupportedVersion,
    #[error("paste entry header too long")]
    HeaderTooLong,
    #[error("malformed paste entry header")]
    MalformedHeader,
    #[error("paste data ended early")]
    Truncated,
    #[error("cannot read {0}")]
    Unreadable(String),
    #[error("paste folder {0} is not a private directory")]
    UnsafeRoot(String),
    #[error("{0} appears twice in the paste")]
    Exists(String),
    #[error("{0}")]
    System(String),
}

impl From<std::io::Error> for PasteError {
    fn from(error: std::io::Error) -> Self {
        Self::System(crate::hooks::read_error_reason(&error))
    }
}

/// How a paste that copies files or an image goes, for the panel over its pane's row ([`crate::dispatch::Core::paste_notice`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteNotice {
    /// The files or the image are on their way to `host`.
    Copying { host: String },
    /// The paste was inserted.
    Done,
    /// Nothing was inserted, for this reason.
    Failed(String),
}

/// What `ngtermctl paste receive` prints: the staged paths, or why nothing was staged.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
}

impl Reply {
    #[must_use]
    pub fn paths(paths: Vec<String>) -> Self {
        Self {
            paths: Some(paths),
            error: None,
        }
    }

    #[must_use]
    pub fn error(error: impl Into<String>) -> Self {
        Self {
            paths: None,
            error: Some(error.into()),
        }
    }

    /// The reply line, keys sorted and slashes unescaped as upstream prints it.
    #[must_use]
    pub fn line(&self) -> String {
        // a record of strings: to_string cannot fail
        serde_json::to_string(self).unwrap_or_default()
    }
}
