---
worth: no
where: crates/ngterm-core/src/model/page_snapshot.rs:116
added: 2026-12-27
---
# A restart with two pages on a phone can change their order

A pane page is open over a page for the full session, and a phone holds both. If the app restarts then, the page for
the full session can hide the pane page. On a headless origin, the next viewer can get the two pages in the opposite
order.

Cause: `viewer_page_snapshot` always writes `holds_cover: false`. A page that comes home is written without `viewer`,
so a restore opens it in its slot here, where only `holds_cover` keeps the order.

No page is lost, and a close of the upper page shows the other one. The case needs two pages in one session and a
restart while both are away, thus task #2174 did not correct it.

Fix: write `holds_cover: true` for a pane page that comes home, when the page for the full session is before it in
`remote_overlays.slots()`. Add a test that restores the two pages.

Reported in the revmux review of task #2174, round 2.
