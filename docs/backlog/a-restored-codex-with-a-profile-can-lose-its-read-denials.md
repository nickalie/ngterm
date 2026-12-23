---
worth: later
where: crates/ngterm-ctl/src/agent/options.rs
added: 2026-12-24
---
# A restored Codex with a profile can lose its read denials

When a Codex with `-p NAME` loses a limit, or asks for approvals again, its restore pin names `-s read-only`. The Codex
documents say that `--sandbox` turns `default_permissions` off. If those permissions deny reads of some files, the
restored Codex can read them. It cannot write more, and it asks before it leaves the sandbox.

Not fixed: it needs a profile, a permission profile with a read denial (a beta function), and one of the two causes
above. Without `-s`, a profile with `danger-full-access` gives all access back, which is the larger risk. To decide:
find if Codex has an option that limits the sandbox and keeps `default_permissions`.

Reported in the revmux review of task #2340, round 2.
