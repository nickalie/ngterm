---
worth: maybe
where: mobile/ios/Packages/NgtermFeatures/Sources/NgtermFeatures/App/AppAppearance.swift:32
added: 2026-12-30
---
# An iOS app that goes to the background can tell its panes the other side

`PanesTheme` gives the shown panes the theme at each change of `colorScheme`, also while the app is not in front.
Developers report that iOS changes the appearance of a window to the other side and back when the app goes to the
background, for the pictures of the app switcher. No person examined on a device if `colorScheme` follows this change.

If it does, a program in mode 2031 gets reports of the wrong side and then of the right side, and the attach asks for all
colors again. This occurs only for a pane that this phone leads, with the theme on System and no look of a machine.

First, examine on a device what `onChange` gets when the app goes to the background. If the change arrives, let
`PanesTheme` ignore it while `scenePhase` is not active, and give the current theme when the app is active again.
