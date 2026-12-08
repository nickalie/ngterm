---
worth: yes
where: crates/ngterm-wpe/src/engine/spares.rs:1
added: 2026-12-09
---
# A busy web process that a page swapped away from runs until the engine stops

On a cross-site navigation, a page can swap to a new web process. The old process then has no page. The engine keeps
no process cache, so `WebKit` sends it `ShutDown` and closes its connection, but does not kill it. If a script keeps
the main thread of that process busy, the process does not see the disconnect. It then uses a full CPU until
`spares::end` kills it when the engine stops. This applies to a URL page that browses to another site, or to a reused
page that loads a different site. A closed page is not affected: its own web process ends with the page.

Not reproduced: the review found it in the `WebKit` source (`AuxiliaryProcessProxy.cpp` at `wpewebkit-2.54.1`).

Possible fix: when a page commits a navigation that swapped processes, find the web processes under this process that
no page uses and end them, as `spares::end` does. Do not touch a process that a page still uses.

Reported in the revmux review of task #1773 (a closed page leaves its busy WPE web process running), round 2.
