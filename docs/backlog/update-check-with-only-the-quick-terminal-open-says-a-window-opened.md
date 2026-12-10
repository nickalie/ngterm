---
worth: yes
where: crates/ngterm-gpui/src/updater/control.rs:1
added: 2026-12-10
---
# An update check with only the quick terminal open says that a window opened

The app continues to run when only the quick terminal is open. The quick terminal draws no alerts, so
`control::present` finds no window for the update's alert and shows nothing. But the control check of a waiting
update still answers `Focused`: `ngtermctl update check` prints "update window opened on HOST". A control check that
finds a release has the same gap when its download ends. The behavior was the same before the update check came:
the alert then went into the queue of the quick terminal, which does not draw it.

Possible fix: let `present` tell whether it showed the status. When no main window is open, open one for the alert,
or answer with a result that is not `Focused`. Upstream's behavior decides which.

Reported in the revmux review of task #1357 (update check and the title-bar element), round 2.
