use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The fallback fonts that can be configured for a given font.
/// Fallback fonts family names are stored here.
#[derive(Default, Clone, Eq, PartialEq, Hash, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct FontFallbacks(pub Arc<Vec<String>>, #[serde(skip)] Arc<Vec<String>>);

impl FontFallbacks {
    /// Get the fallback fonts family names
    pub fn fallback_list(&self) -> &[String] {
        self.0.as_slice()
    }

    /// Create a font fallback from a list of strings
    pub fn from_fonts(fonts: Vec<String>) -> Self {
        FontFallbacks(Arc::new(fonts), Arc::default())
    }

    /// Name the families that the app adds itself and the user did not configure. The primary family can be one.
    pub fn with_app_families(self, families: Vec<String>) -> Self {
        FontFallbacks(self.0, Arc::new(families))
    }

    /// The families that the app adds itself.
    pub fn app_families(&self) -> &[String] {
        self.1.as_slice()
    }
}
