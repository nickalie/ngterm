---
worth: maybe
where: crates/ngterm-mobile/src/actor/pairings.rs:87
added: 2026-12-30
---
# A pairing longer than the background grace says that its code was used

An iPhone keeps a pairing for 20 s in the background. Then the core suspends and stops the pairing, and the resume starts
it again from its first login (`pairings::resume`). If the machine used the code but did not confirm the digits yet, that
login fails. The app then says "doesn't take this code", while the machine can still show the digits. A yes there
installs the key of a device that says "Not paired". Android has no grace for a pairing, so it stops at once.

Not fixed: the user must leave the app for more than 20 s between the scan and the yes. The screen stays on while the
digits show, and a new code pairs the device. A fix is in the core: a resumed pairing continues from the redeemed code.

Found in review round 1 of task #2177.
