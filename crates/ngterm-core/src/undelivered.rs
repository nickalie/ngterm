//! What runs if an answer does not reach its client.

use std::fmt;

/// Goes with an answer on its way out, and runs its step when it is dropped before the answer was written in full.
#[derive(Default)]
pub struct Undelivered(Option<Box<dyn FnOnce() + Send>>);

impl Undelivered {
    /// Runs `step` on the thread that lets go of the answer.
    #[must_use]
    pub fn new(step: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(step)))
    }

    /// The answer was written in full.
    pub fn written(mut self) {
        self.0 = None;
    }
}

impl Drop for Undelivered {
    fn drop(&mut self) {
        if let Some(step) = self.0.take() {
            step();
        }
    }
}

impl fmt::Debug for Undelivered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Undelivered").field(&self.0.is_some()).finish()
    }
}
