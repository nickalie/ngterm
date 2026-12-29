---
worth: maybe
where: crates/ngterm-term/src/bridge/framing.rs:105
added: 2026-12-29
---
# A clipboard reply behind a large paste comes too late from a Windows viewer

ssh in a console passes 1600 to 3500 characters each second (docs/development.md), so a paste of 200 KB from a viewer on
Windows takes about 53 s. If the program reads the clipboard in that time, the reply waits behind the paste. The origin
gives the request up after 30 s and denies it. `Framing::in_time` knows the length of the reply and the age of the request,
but not the input before the reply, because the console host of the viewer already took that input from the pane.

No text of the user gets lost: the program gets a refusal after 30 s and can ask again.

Not fixed in task 2650: the viewer cannot see how much input ssh still has. A correction makes the origin wait while the
input of the viewer still comes. For that, the attach client must tell the session server, which has a time limit of its
own, and the output of the program stops for that time. A faster way through ssh in a console makes this case rare.
