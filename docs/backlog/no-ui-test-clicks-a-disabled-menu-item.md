---
worth: no
where: conformance/tests/ui/test_sidebar_bulk_close_ui.py:77
added: 2026-12-18
---
# No UI test clicks a disabled menu item

The sidebar bulk close UI tests check that a disabled row menu item reads as disabled to accessibility. They do not
click it. Before task #2205 they clicked it, because the tree did not tell a disabled item. The pointer path of the
drivers refuses a disabled target, and a click at the item's point needs a settle time: the tree from before the
click still holds the open menu, so a check without one can pass when the click ran the item.

Not done on purpose: gpui-component's `MenuItemElement` drops the click of a disabled item, and ngterm does not change
that code. The sidebar unit tests cover which items are enabled. Worth reopening if ngterm handles menu clicks itself.
