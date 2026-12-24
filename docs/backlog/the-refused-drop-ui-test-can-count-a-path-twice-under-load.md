---
worth: yes
where: conformance/tests/ui/test_paste_files_ui.py:192
added: 2026-12-24
---
# The refused drop ui test can count a path twice under load

`test_a_drop_whose_source_refuses_its_list_does_not_insert_the_files_of_the_drop_before` expects the path of the first
drop one time in the pane. It does not wait for the first prompt of the shell. If the drop comes before the prompt, the
tty echoes the path, and bash as `/bin/sh` prints it again after the prompt. The count is then 2, and the test fails
with no fault in the app. The margin is usually good, because the drag source must first start a Python process.

Not reproduced in the test: the review saw the double echo in a separate PTY.

Possible fix: wait for the prompt before the first drop, for example `ctl.wait_text(sid, r"\$")` after `_shell(ctl)`.

Reported in the revmux review of task #2376 (GPUI ignores a file drop after a key press), round 4.
