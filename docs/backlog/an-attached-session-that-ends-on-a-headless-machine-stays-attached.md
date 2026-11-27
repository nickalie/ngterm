---
worth: maybe
where: mobile/ios/Packages/NgtermFeatures/Sources/NgtermFeatures/Data/Connections.swift
added: 2026-11-28
---
# An attached session that ends on a headless machine can stay attached

The mobile apps let go of an attached session only when a listing no longer has its id. A headless machine's catalog
keeps a session that ended as a row with `ended` set, so its id stays in the listing, and the session stays in the
Attached group. The Android app (`Connections.kt`, `listed`) does the same.

Not verified: first find what the core does to that session's presentation stream when its catalog row ends (a `gone`
pane, or nothing). If the stream stays, let `listed` also detach an attached session whose row is ended or a page, in
both apps, and keep the open session's gone state as it is.
