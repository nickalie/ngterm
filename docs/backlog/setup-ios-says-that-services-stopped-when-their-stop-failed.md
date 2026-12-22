---
worth: later
where: scripts/setup-ios.sh (quiet_simulator)
added: 2026-12-22
---
# setup-ios.sh says that services stopped when their stop failed

`quiet_simulator` adds each service that runs to its last log line before it tries `launchctl disable` and `bootout`,
and drops their status. When a stop fails, the line still says that the service was stopped. Only the log is wrong: the
run goes on in both cases, as it should.

Fix: note each `bootout` that succeeds, then print the stopped services and warn about the others.
Each change to this script needs a full iOS run, so do it with the next change to it.
