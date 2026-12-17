---
worth: yes
where: resources/agent-status/pi/ngterm-status.ts:147
added: 2026-12-17
---
# Pi mail goes two times when the prompt preflight is slow

Pi stays idle while it runs the input handlers and checks the auth of a prompt. The Pi extension covers this
preflight only with a fixed time: the first check after its own send waits `SENT_MS` (10 s). Two cases fail:

- A preflight longer than 10 s (an input handler that opens a dialog, a slow token refresh). The check gives the mail
  back and sends it again, so Pi records it two times.
- The user sends the steer that Esc parked in the editor. pi-tui clears the editor before `onSubmit`, so a 3 s check
  (`CHECK_MS`) during the preflight sees an idle Pi and an empty editor and gives the mail back.

Use an event as proof that the delivery is in progress: for example, an `input` handler that marks the delivery in
flight when `event.text` contains it, held until `agent_start` or `message_start`. Keep the time window only for a
delivery that got no `input` event.
Found by the review of task 2103.
