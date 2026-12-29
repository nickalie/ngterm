---
worth: maybe
where: crates/ngterm-gpui/src/deck.rs
added: 2026-12-29
---
# A press on an ask or a dashboard that just closed loses the keyboard

GPUI gives a pointer event to the listeners of the frame that it drew last. The deck guards its panes, covers and
overlays against that with `Inert::while_shown`, but not the ask of a session and not the layer of the dashboard
(`Deck::grid_layer`). When one of them closes and a press comes before the next frame, the old layer takes the keyboard
through `track_focus`. That focus is in no later frame, and `Deck::show` sees no change to correct. The keys then go
nowhere until the user clicks a pane or selects a session. No key goes to a hidden terminal.

Fix: wrap the two layers with `while_shown`: the ask while `page.ask` holds the same dialog, the grid while the deck has
one. Add a step for each to `deck/tests/last_frame.rs`.

Reported in the revmux review of task #2661, round 1.
