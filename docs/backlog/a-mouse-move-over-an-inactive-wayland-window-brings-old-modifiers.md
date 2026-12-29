---
worth: maybe
where: vendor/gpui-pre-linux/src/linux/wayland/client.rs:2279
added: 2026-12-27
---
# A mouse move over an inactive Wayland window brings old modifiers

When a window loses the keyboard on Wayland, GPUI keeps the modifiers of the last key event and puts them in each mouse
event. If a shortcut of the desktop takes the focus while Ctrl+Alt is down, the terminal goes back to the pointer shape
of the program. The next mouse move over the inactive window shows the crosshair again, although the keys are up. The
state ends when the window gets the keyboard again. X11 is not affected, because its mouse events carry the keys.

Not reproduced: found in the code.

Possible fix: clear `state.modifiers` on `wl_keyboard::Event::Leave`. All apps on GPUI expect the present behavior, so
examine a drag that continues after the window lost the keyboard: its block selection must stay a block.

Reported in the review of task #2509 (The pointer shape follows the modifiers), round 1.
