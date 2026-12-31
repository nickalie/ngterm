---
worth: maybe
where: crates/ngterm-core/src/remote/replica_page.rs:1482
added: 2026-12-31
---
# A remote page that reloads during its mail read loses the mail

A page that another machine shows sends `msg.read` with `ack`, and the read waits on the origin for a listing of the live
sessions. If the page loads again in that time, the presenter ends the request of the old document, but it does not tell
the origin. The channel stays open, so the origin writes the answer in full and counts the mail as delivered. The
presenter then drops the answer.

The end of the web process of the page loses the mail in the same way. The read waits on the origin, the web process on
the viewer ends, and the presenter does not tell the origin. When the origin continues, it takes the mail, and nobody
gets it. QA 2791 lost the mail in 3 of 3 turns on a desktop origin and in 3 of 3 turns on a headless origin. Main has
this fault too. For a local page, the mail stays.

The page must load again, or lose its web process, during a stall of the session server (on a headless origin: of the
server itself), and no page that ships with ngterm reads mail. Possible fix: a frame of the page channel that ends one
bridge request, or that says that no document took its reply. That is a change of the protocol between two machines,
with a rule for an older peer.

Found in the review of task #2703 (mail of a reader that is gone). QA 2791 found the way through the web process.
