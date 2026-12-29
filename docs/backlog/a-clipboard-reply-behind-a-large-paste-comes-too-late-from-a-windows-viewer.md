---
worth: maybe
where: crates/ngterm-term/src/bridge/framing.rs:155
added: 2026-12-29
---
# A clipboard reply behind a large paste comes too late from a Windows viewer

ssh in a console passes only some thousand characters each second (docs/development.md). A paste of 200 KB of source code
from a viewer on Windows takes about 9 s, but one of random base64 takes about 25 s, and a larger one takes longer.
If the program reads the clipboard in that time, the reply waits behind the paste. The origin
gives the request up after 30 s and denies it. `Framing::in_time` knows the length of the reply and the age of the request,
but not the input before the reply, because the console host of the viewer already took that input from the pane.

No text of the user gets lost: the program gets a refusal after 30 s and can ask again.

Not fixed in task 2650: the viewer cannot see how much input ssh still has. A correction makes the origin wait while the
input of the viewer still comes. For that, the attach client must tell the session server, which has a time limit of its
own, and the output of the program stops for that time. The compressed form of task 2672 makes this case rare.
