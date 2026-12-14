---
worth: yes
where: crates/ngterm-session/src/server/mod.rs
added: 2026-12-14
---
# The session server's logs go to no sink

The `ngterm-session` binary installs no tracing subscriber, and a server that runs as a launchd job, a spawned
server and a handoff replacement all have their stdio on `/dev/null`. Thus the server's `tracing` events and its
`eprintln!` lines are lost outside an in-process subscriber (tests). Examples: `remove_job` when the bootout of the
server's own launchd job fails, and `reap_dead_jobs` when `launchctl list` cannot be read or a bootout of a dead job
fails.

Give the server a sink that a person can read, for example a subscriber in `server::command` that writes to a log
file in the state dir, with a size limit. Found by the review of task 2009.
