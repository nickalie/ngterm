---
worth: maybe
where: crates/ngterm-core/src/remote/page_serve.rs:1076
added: 2026-12-31
---
# A page channel cannot carry a large batch of mail

`msg.read` returns up to 32 messages of up to 64 KiB each, but one frame of a page channel holds 256 KiB. For a larger
batch the page gets `answer too large for the channel`, and the mail stays in the mailbox. Each later read of that page
gets the same failure, until a reader on the control socket takes some of the mail.

It needs about four messages of full size for one pane, and a remote page that reads them. Possible fix: end the batch
for a page channel before the frame is full, and count the rest in `remaining`.

Found in the review of task #2703 (mail of a reader that is gone).
