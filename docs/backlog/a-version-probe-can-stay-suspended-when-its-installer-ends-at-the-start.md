---
worth: no
where: crates/ngterm-pty/src/windows/callers_tree.rs:44
added: 2027-01-01
---
# On Windows, a version probe can stay suspended when its installer ends at the start of it

`spawn_callers_tree` starts the child suspended and then puts it into the job. If the caller ends between these two
calls, the job is empty. The suspended `cmd.exe` then stays until something else ends it.

The gap is a few instructions long, and the result is one idle process with no work lost. Thus it is not a real risk.

Possible fix: start the child in the job with `PROC_THREAD_ATTRIBUTE_JOB_LIST`. That needs a `CreateProcessW` of our
own with pipes, or an interface of `std::process::Command` that gives attributes and is stable. First read why the start
of a pane does not use job lists (`crates/ngterm-pty/src/windows/mod.rs`, the comment of `spawn_with`).

Found in the revmux review of task 2434, round 1, finding I1.
