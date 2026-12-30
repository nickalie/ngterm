---
worth: no
where: crates/ngterm-session/src/job/mod.rs:150
added: 2026-12-30
---
# A later process group with a reused id and no leader passes for the old job

`still_running` takes each process in the process group of a job as a part of the job. If another process has the id of
the group, the group is a later one, and the function takes nothing of it. It cannot see a later group whose leader
ended before its members: no process in the table has the id then.

A wrong signal needs all of this between the read of the job and the last signal, which is some seconds: the old group
ends, the system gives out all other process ids and comes back to this one, the new process leads a group, and it
ends before a member of that group. Linux has 4194304 ids by default on a 64-bit system, and macOS has 99999. Both give
them out in turn.

Possible fix: record the session of each process also, and compare it. That needs one more field in `ProcessRecord` and
on the wire of the session server, and one more system call for each process on macOS.

Found in the review of task 2282 (background jobs outlive a pane).
