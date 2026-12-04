---
worth: yes
where: conformance/tools/gen_catalog.py:79
added: 2026-12-04
---
# The live.attach exemption is stale

The catalog exempts `live.attach` because the suite cannot attach over ssh. This reason is not true now: the suite
attaches over its loopback sshd (`agterm_conformance.remote_origin`), and many tests declare `live.attach` in
`covers`. The exemption comes from `AUTO_EXEMPTIONS` in the catalog generator, and its selftests
(`conformance/selftests/test_gen_catalog.py`) assert that entry. Other exemptions in the same block give the same
false reason (for example `field:tree.session.remoteHost`, `field:tree.session.presentation`,
`behavior:live.present.respawn-reattach`).

Fix: remove `live.attach` from `AUTO_EXEMPTIONS` and from the catalog, update the selftests, and examine each
exemption that names "live.attach over ssh" against the loopback-ssh tests.

Reported in the revmux review of task #1332, round 1.
