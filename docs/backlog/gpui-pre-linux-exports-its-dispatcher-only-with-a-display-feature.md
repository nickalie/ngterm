---
worth: maybe
where: vendor/gpui-pre-linux/src/linux.rs:26
added: 2027-01-01
---
# `gpui-pre-linux` exports its dispatcher only if `wayland` or `x11` is on

Patch 0016 removed the export of the HTML clipboard call, but not the `#[cfg(any(feature = "wayland", feature = "x11"))]`
above it. That attribute now applies to the next line, `pub use dispatcher::*;`, which has no condition in the crate from
crates.io. `src/linux/platform.rs` uses the dispatcher without a condition. Thus a build without the two features fails.

No build of ngterm has this fault: `gpui-kit` always enables `wayland`. Nobody ran a build without the features.

To correct it, delete that one line. Then run `scripts/vendor-gpui.sh --diff`.

Not fixed in the review of task #2831: the fault has no effect on a copy or a paste, which was the limit of that review.
