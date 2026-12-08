---
worth: yes
where: conformance/tests/ui/test_plain_session_links_ui.py:47
added: 2026-12-04
---
# UI tests copy their XTest click helpers

`_post` (XTest key and button input) is in four UI test modules: `test_plain_session_links_ui.py`,
`test_remote_link_clicks_ui.py`, `test_json_lines_pages_ui.py` and `test_link_mouse_capture.py`. The first three also
have the same `_xtest_host` fixture, the same `_shot` helper and the same calculation of the pane's left edge from the
sidebar rows. `test_json_lines_pages_ui.py` also copies `_fill`, `_click_point`, `_row_shows_text`, `_ctrl_click` and
their constants from `test_plain_session_links_ui.py`.

Move these helpers into one shared place (the atspi driver or a helper module beside `conftest.py`) and use it from
all four modules. A change to the XTest input then occurs in one place only.
