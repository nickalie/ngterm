---
worth: yes
where: NOTICE:332
added: 2026-12-31
---
# NOTICE does not list the zmx code of the cursor shape

`server/snapshot/cursor.rs` of `ngterm-session` is a port of `writeCursorStyle` (`src/terminal.zig` of zmx at
`a35f00a2118b15a5e9d522a43035c8d7487df9b7`). The zmx entry in `NOTICE` names only functions of `src/util.zig` at
`8bab1f0`. Add the function, its file and its commit there.

The module docs of `server/snapshot.rs` also call `8bab1f0` upstream's `ZMX_REV`. It is the commit of the port, and
`ZMX_REV` is now `a35f00a`. Remove that claim.

The review of task 2599 deferred both, because they change only text. The MIT license of zmx is already in `NOTICE`.
