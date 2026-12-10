---
worth: maybe
where: crates/ngterm-core/src/remote/viewer.rs
added: 2026-12-10
---
# A click from an origin scratch that only this machine leads is dropped

A mirror that leads the origin's scratch forwards a `link.click` from it (`link_click.rs`). But `Core::origin_leads`
reports only the primary and split panes, not the scratch. Thus a mirror that leads the scratch and no pane (another
machine leads the panes) reports an empty lead set. The origin's hub (`takes_work_frame`) then drops the click, and
the viewer shows nothing. Upstream has the same gap (`originLeads` and the PresentationHub `.linkClick` guard).

To fix: let `origin_leads` also claim the origin's scratch when `origin_scratch_client` leads here. First examine how
the origin routes asks and picks to a lead claimant, because a scratch claim also changes that routing. Or record a
named reference-only divergence from upstream.
