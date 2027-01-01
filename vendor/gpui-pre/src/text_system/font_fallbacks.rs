use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The fallback fonts that can be configured for a given font.
/// Fallback fonts family names are stored here.
#[derive(Default, Clone, Eq, PartialEq, Hash, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct FontFallbacks(
    pub Arc<Vec<String>>,
    #[serde(skip)] Arc<Vec<String>>,
    #[serde(skip)] usize,
);

impl FontFallbacks {
    /// Get the fallback fonts family names
    pub fn fallback_list(&self) -> &[String] {
        self.0.as_slice()
    }

    /// Create a font fallback from a list of strings
    pub fn from_fonts(fonts: Vec<String>) -> Self {
        FontFallbacks(Arc::new(fonts), Arc::default(), 0)
    }

    /// Name the families that the user configured. The primary family can be one. A font that names none comes from the
    /// app, such as the one of the interface.
    pub fn with_configured_families(self, families: Vec<String>) -> Self {
        FontFallbacks(self.0, Arc::new(families), self.2)
    }

    /// The families that the user configured.
    pub fn configured_families(&self) -> &[String] {
        self.1.as_slice()
    }

    /// Let the first `count` fallbacks come before the primary family, except for ASCII. The text system for Linux
    /// alone reads this.
    pub fn with_before_primary(self, count: usize) -> Self {
        FontFallbacks(self.0, self.1, count)
    }

    /// The number of the first fallbacks that come before the primary family.
    pub fn before_primary(&self) -> usize {
        self.2.min(self.0.len())
    }
}
