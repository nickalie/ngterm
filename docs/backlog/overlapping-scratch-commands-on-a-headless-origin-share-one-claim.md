---
worth: maybe
where: crates/ngterm-core/src/remote/origin_scratch.rs:93
added: 2026-12-23
---
# Overlapping scratch commands on a headless origin share one claim

Two `session scratch on --command` requests can overlap on one attached row of an `ngterm-headless` origin. The
attach of the first scratch removes the claims of both requests. The second scratch replaces the first and attaches
with no claim, thus its program does not start. It starts when the user takes the lead, or after at most 30 seconds
(`ATTACH_HOLD`).

This is from the code, and no test shows it. The gap is older than task #2157, which changes only `session restart`.

Not fixed there: the reply of the origin does not name the scratch, and the layout can come before or after the reply.
Thus this machine cannot tell which request an attach belongs to. Flags for each request made the code larger and still
left one order of events open. To close the gap, let the reply name its scratch, and keep the claim by that identity.

Found in round 3 of the review of task #2157.
