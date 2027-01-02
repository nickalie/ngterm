//! A log whose writes never end, as on a dead disk.

use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

struct DeadLog;

impl Subscriber for DeadLog {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, _: &Event<'_>) {
        loop {
            std::thread::park();
        }
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// Every log write of this process waits for ever from here.
pub(super) fn install() {
    tracing::subscriber::set_global_default(DeadLog).unwrap();
}
