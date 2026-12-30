---
worth: maybe
where: crates/ngterm-mobile/src/pages/forward.rs:239
added: 2026-12-30
---
# A phone cuts a forwarded response that its page reads slowly

A page on the loopback of its machine loads through the forward of `ngterm-mobile`. If the web view stops the read of a
response while the machine still sends it, the bytes collect in the output task of the channel (`copy_output` in
`transport/russh.rs`). When more than 8 MiB wait (`OUTPUT_BUDGET`), the task closes the channel, and the response ends
too early. `ssh -L` on a desktop holds the server back instead.

Not fixed: russh 0.65.4 opens the window of a channel again when data arrives, and it cannot hold one channel. Thus a
fix must change russh. No real reader is known that stops: WebKit cancels the load of a video and starts it again. If a
large file or a video of such a page fails on a phone, start here.

Found in review round 1 of task #2178.
