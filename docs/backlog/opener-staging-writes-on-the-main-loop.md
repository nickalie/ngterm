---
worth: yes
where: crates/ngterm-core/src/remote/opener_clicks.rs (run_staged_opener)
added: 2026-12-10
---
# A remote file for an `open` rule is staged on the main loop

`run_staged_opener` calls `OpenerStaging::stage` on the main loop: it prepares the staging root, sweeps expired
copies and writes the file body (up to the image page cap, 64 MiB). Upstream runs `staging.stage` in
`Task.detached`. A large copy can cause a short hitch on this rare path.

`ngterm-core` has no seam that runs blocking file work off the main loop and posts the result back. Add one, run the
stage there, then retire the click and call `launch_opener` or `fail_opener` on the main loop. The async-race
guards in `run_staged_opener` then become reachable, so keep them.
