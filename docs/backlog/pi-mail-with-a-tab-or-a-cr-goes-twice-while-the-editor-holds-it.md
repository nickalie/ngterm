---
worth: yes
where: resources/agent-status/pi/ngterm-status.ts:125
added: 2026-12-17
---
# Pi mail with a tab or a CR goes two times while the editor holds it

The Pi extension compares the raw mail text with the text of the editor (`holds`) and with the recorded user message
(`message_start`). pi-tui `Editor.setText` changes `\r\n` and `\r` to `\n` and each tab to four spaces. Thus
mail with a tab or a CR that Esc parks in the editor does not match. The extension gives it back and the waiter sends
it again while the user still holds the draft, so the agent gets it two times. The `message_start` match also fails
for such mail, so no ack occurs.

Normalize both sides as pi-tui does before the compare, for example
`const norm = (s: string) => s.replace(/\r\n?/g, "\n").replace(/\t/g, "    ")`, in `holds` and in `message_start`.
Found by the review of task 2103.
