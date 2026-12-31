---
worth: maybe
where: crates/ngterm-session/src/server/snapshot/history.rs:100
added: 2026-12-31
---
# A resize during an attach can lose or double a part of the line at the top of the screen

A line that starts in the history and ends on the visible screen is written whole, and line feeds then move its rows into
the scrollback (`History::border`). Their number comes from the grid that the client reported. If the width of the client
changes before the snapshot arrives, that line has another number of rows there. A part of it is then lost under the
visible rows, or is in the history and on the screen.

It needs a change of the columns inside one round trip of an attach or a resync, for example while the user drags the
window edge over a slow link. It harms that one line. A resize in this time already put the visible rows in the wrong
place before.

A correction must hold the grid of the client during an attach, or put the grid into the snapshot message. Both change
the protocol, which costs more than the fault.
