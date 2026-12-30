---
worth: yes
where: mobile/android/app/src/main/kotlin/com/nickalie/ngterm/android/ui/terminal/CursorBlink.kt:34
added: 2026-12-30
---
# The Android cursor blink draws the terminal again while no cursor shows

`rememberCursorOn` looks at `cursor.blinking` but not at `cursor.shown`. With a machine's cursor that blinks, a program
that hides it, or a scroll away from it, the view draws the same picture each 600 ms. Nothing wrong shows. It costs
battery. iOS has the condition (`CursorBlink.isWanted`). The correction is the same condition here, with a test.
