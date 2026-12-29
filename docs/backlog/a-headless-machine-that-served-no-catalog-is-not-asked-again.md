---
worth: maybe
where: crates/ngterm-mobile/src/actor/catalogs.rs:107
added: 2026-12-29
---
# A headless machine that served no catalog is not asked again

When a headless machine answers `version` without a usable catalog, or refuses its stream for good, its mirror stays
refused. `listed` and `start_server` skip a refused mirror. After an update of `ngterm-headless` there, the phone keeps
the plain listing until the user disconnects the machine or the app starts again. Upstream asks again on each
connection and each refresh (`CatalogFeed.connected`). The desktops' windows already do so (`window_feeds.rs`).

Not fixed: this rule is older than the pairing and window feed of task #2175. The test
`a_headless_machine_without_a_catalog_is_refused_for_good_and_keeps_its_listing` expects it, and the listing stays
correct. A fix clears the refusal in `start_server`, and lets `listed` start an ended task again.

Found in the redesign after review round 2 of task #2175.
