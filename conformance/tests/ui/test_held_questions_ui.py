"""The first key in a pane that holds a question for a paired phone (upstream's #1179, `HeldQuestionKey.swift`): the
question goes back to its agent, and the key does not reach the agent. The next key does.

The host is a desktop whose screen is locked, as its login session says (`agterm_conformance.login_session`), so it
holds the question. The key comes before the host sees that the user is back. Its keys file is the test's own."""

import contextlib
import sys
import time
from concurrent.futures import ThreadPoolExecutor, wait

import pytest
from agterm_conformance.ghostty_config import configured
from agterm_conformance.match import assert_error, assert_ok, find_session, session_ids
from agterm_conformance.plugin import Ctl, launch_options
from agterm_conformance.ported_ahead import ported_ahead
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.remote_origin import RemoteOrigin, ssh_bound_request
from agterm_conformance.wait import wait_until

pytestmark = [
    pytest.mark.requires("phone-fixture", reason="upstream's release build reads the keys file of the account"),
]

PHONE = (
    b"restrict,pty ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El "
    b"ngterm-phone:0f2c7a4e-9b1d-4c3a-8e5f-1a2b3c4d5e6f:2026-12-01:Pocket\n"
)
BUTTONS = [{"id": "agent", "label": "In Claude"}, {"id": "send", "label": "Send"}]
LIVE = {"restoreMode": "live"}
# the app reads its login session every 2 seconds
AWAY = 20.0
REPEATS = 1.0


class Pane:
    """An agent's pane on a desktop that nobody uses: the program in it keeps each byte that it reads."""

    def __init__(self, ctl, ui) -> None:
        self.ctl, self.ui = ctl, ui
        self.program = RecordingProgram(ctl, ui)
        self.sid = assert_ok(ctl.request("session.new", command=self.program.command))["id"]
        ctl.wait_mounted(self.sid, "left")
        self.program.write("ready")
        (self.pane,) = [node["paneID"] for node in find_session(ctl.tree(), self.sid)["surfaces"]
                        if node["kind"] == "left"]

    def request(self, **changes):
        args = {"title": "Where?", "buttons": BUTTONS, "defaultButton": "send", "cancelButton": "agent",
                "paneID": self.pane, "timeout": 60, **changes}
        return self.ctl.request("ask.agent", self.sid, **args)

    def held(self) -> str:
        """The question, once the host knows that nobody uses it."""
        def held():
            reply = self.request()
            assert reply.ok, reply.raw
            return reply.result["id"]

        return wait_until(held, timeout=AWAY)

    def ask(self) -> str:
        question = self.held()
        # text to select, on a grid that the pointer can find
        self.program.show("held")
        assert self.state(question) == "pending"
        return question

    def state(self, question: str) -> str:
        return assert_ok(self.ctl.request("ask.result", question))["ask"]["result"]

    def wait_back(self, question: str) -> None:
        wait_until(lambda: self.state(question) == "cancelled")


@contextlib.contextmanager
def held_down(ui, key):
    """`key` goes down at the start of the block and up at its end."""
    from Xlib import X, XK, display
    from Xlib.ext import xtest

    keyboard = display.Display(ui.instance.ui.display)
    code = keyboard.keysym_to_keycode(XK.string_to_keysym(key))
    xtest.fake_input(keyboard, X.KeyPress, code)
    keyboard.sync()
    try:
        yield
    finally:
        xtest.fake_input(keyboard, X.KeyRelease, code)
        keyboard.sync()
        keyboard.close()


@pytest.fixture
def phones(tmp_path):
    """The directory whose keys file has the paired phone."""
    if not sys.platform.startswith("linux"):
        pytest.skip("the login session is logind's")
    keys = tmp_path / "phones" / ".ssh" / "authorized_keys"
    keys.parent.mkdir(parents=True, mode=0o700)
    keys.write_bytes(PHONE)
    return keys.parent.parent


@pytest.fixture
def desktop(launch, phones):
    """A desktop with a paired phone, whose screen is locked: `(ctl, login session)`."""
    from agterm_conformance.login_session import LoginSession

    # the phone list shows a session of a desktop only when it runs Live
    ctl = launch(ssh_home=phones, settings=LIVE)
    with LoginSession(ctl.instance, locked=True) as session:
        yield ctl, session


@pytest.fixture
def pane(desktop, ui_for):
    ctl, _ = desktop
    return Pane(ctl, ui_for(ctl))


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "behavior:pane.typing")
def test_the_first_key_gives_the_question_back_and_the_next_one_reaches_the_agent(pane):
    keys = {"a": b"a", "1": b"1", "escape": b"\x1b", "return": b"\r", "up": b"\x1b[A", "ctrl+c": b"\x03"}
    for key, sent in keys.items():
        question = pane.ask()
        before = len(pane.program.received())
        pane.ui.press(key)
        pane.wait_back(question)
        pane.ui.press(key)
        assert pane.program.received_before_key("x")[before:] == sent, key


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "behavior:pane.typing")
def test_a_first_key_that_stays_down_reaches_the_agent_only_after_its_release(pane):
    pane.program.write("\x1b[>3u")  # Kitty's flags for the releases, so that one that reaches the agent shows
    question = pane.ask()
    with held_down(pane.ui, "a"):
        pane.wait_back(question)
        # an X server repeats a key after 660 ms, each 40 ms
        time.sleep(REPEATS)
    assert pane.program.received_before_key("x") == b""
    before = len(pane.program.received())
    with held_down(pane.ui, "a"):
        time.sleep(REPEATS)
    pane.program.wait_received(rb"97;1:3u")
    assert pane.program.received()[before:].count(b"a") > 2, "this display repeats no key"


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "behavior:pane.typing")
def test_text_of_an_input_method_gives_the_question_back_and_reaches_the_agent_in_full(desktop, launch, ui_for):
    from agterm_conformance.x11_input_method import XMODIFIERS, InputMethod

    ctl, _ = desktop
    with InputMethod(ctl.instance.ui.display) as source:
        ctl.instance.env["XMODIFIERS"] = XMODIFIERS
        ctl = launch.relaunch(ctl)
        pane = Pane(ctl, ui_for(ctl))
        source.wait_connected()
        question = pane.ask()
        pane.ui.press("n")
        source.wait_composition("n")
        pane.wait_back(question)
        pane.ui.press("i", "space")
        assert pane.program.received_before_key("1") == "你".encode()
        # a key that the input method returns is a plain first key
        question = pane.ask()
        before = len(pane.program.received())
        pane.ui.press("2")
        pane.wait_back(question)
        assert pane.program.received_before_key("1")[before:] == b""


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "behavior:pane.typing")
def test_a_dead_key_gives_the_question_back_and_its_letter_reaches_the_agent_in_full(pane):
    from Xlib import XK, display

    XK.load_keysym_group("xkb")
    keyboard = display.Display(pane.ui.instance.ui.display)
    dead = XK.string_to_keysym("dead_acute")
    code = keyboard.keysym_to_keycode(XK.string_to_keysym("F9"))
    keyboard.change_keyboard_mapping(code, [(dead,) * 7])
    keyboard.sync()
    question = pane.ask()
    with held_down(pane.ui, "dead_acute"):
        pane.wait_back(question)
    pane.ui.press("e")
    assert pane.program.received_before_key("x") == "é".encode()
    keyboard.close()


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "session.new")
def test_a_chord_of_the_app_keeps_its_function_and_leaves_the_question(pane):
    question = pane.ask()
    sessions = len(session_ids(pane.ctl.tree()))
    pane.ui.press("ctrl+shift+t")
    pane.ctl.wait_tree(lambda tree: len(session_ids(tree)) == sessions + 1)
    assert pane.state(question) == "pending"


@pytest.mark.since("0.46.0")
@pytest.mark.clipboard
@pytest.mark.covers("ask.agent", "ask.result", "behavior:pane.mouse-selection", "behavior:pane.typing")
def test_a_copy_and_a_paste_work_and_leave_the_question(pane, clipboard):
    copied = clipboard(pane.ctl)
    copied.set_text("copied-before")
    question = pane.ask()
    pane.program.drag((0, 0), (len("held") - 1, 0))
    pane.ctl.wait_response("session.copy", pane.sid, lambda reply: assert_ok(reply) == {"text": "held"})
    pane.ui.press("ctrl+shift+c")
    copied.wait_text("held")
    assert pane.state(question) == "pending"
    pane.ui.press("ctrl+shift+v")
    pane.program.wait_received(b"held")
    assert pane.state(question) == "pending"
    pane.ui.press("a")
    pane.wait_back(question)
    assert pane.program.received_before_key("x") == b"held"


@pytest.mark.since("0.46.0")
@pytest.mark.clipboard
@pytest.mark.covers("ask.agent", "ask.result", "config.reload", "behavior:pane.binding-actions", "behavior:pane.typing")
def test_a_binding_that_stays_down_gives_the_question_back_at_its_first_repeat_with_input(pane, clipboard):
    copied = clipboard(pane.ctl)
    copied.set_text("copied-before")
    # the copy clears the selection, so the repeats of the key are input for the program
    with configured(pane.ctl, "keybind = performable:ctrl+l=copy_to_clipboard\nselection-clear-on-copy = true\n"):
        question = pane.ask()
        pane.program.drag((0, 0), (len("held") - 1, 0))
        pane.ctl.wait_response("session.copy", pane.sid, lambda reply: assert_ok(reply) == {"text": "held"})
        with held_down(pane.ui, "Control_L"), held_down(pane.ui, "l"):
            copied.wait_text("held")
            pane.wait_back(question)
            time.sleep(REPEATS)
        pane.ui.press("ctrl+l")
        assert pane.program.received_before_key("x") == b"\x0c"


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "config.reload", "behavior:pane.binding-actions", "behavior:pane.typing")
def test_a_key_sequence_gives_the_question_back_only_when_it_breaks_off(pane):
    with configured(pane.ctl, "keybind = ctrl+b>c=select_all\n"):
        question = pane.ask()
        pane.ui.press("ctrl+b", "c")
        pane.ctl.wait_response("session.copy", pane.sid, lambda reply: "held" in assert_ok(reply)["text"])
        assert pane.state(question) == "pending"
        pane.ui.press("ctrl+b", "1")
        pane.wait_back(question)
        pane.ui.press("ctrl+b", "1")
        assert pane.program.received_before_key("x") == b"\x021"


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "config.reload", "session.split", "behavior:pane.binding-actions")
def test_a_key_that_ends_the_sequence_of_another_pane_gives_the_question_of_that_pane_back(pane):
    def focus(chord, split):
        pane.ui.press(chord)
        pane.ctl.wait_tree(lambda tree: find_session(tree, pane.sid)["splitFocused"] is split)

    assert_ok(pane.ctl.request("session.split", pane.sid, mode="on"))
    pane.ctl.wait_own_lead(pane.sid, "right")
    with configured(pane.ctl, "keybind = ctrl+b>c=select_all\nkeybind = all:ctrl+g=end_key_sequence\n"):
        focus("ctrl+shift+left", False)
        question = pane.held()
        pane.ui.press("ctrl+b")
        focus("ctrl+shift+right", True)
        assert pane.state(question) == "pending"
        pane.ui.press("ctrl+g")
        pane.wait_back(question)
        focus("ctrl+shift+left", False)
        assert pane.program.received_before_key("x") == b""


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "question.answer", "behavior:pane.typing")
def test_a_key_at_the_moment_of_the_answer_reaches_the_agent_or_gives_the_question_back(pane):
    accepted = 0
    for step in range(100):
        question, before = pane.held(), len(pane.program.received())
        with ThreadPoolExecutor(1) as phone:
            answer = phone.submit(pane.ctl.request, "question.answer", paneID=pane.pane, question=question,
                                  button="send")
            wait([answer], timeout=step * 0.004)
            pane.ui.press("k")
            reply = answer.result()
        if not reply.ok:
            assert_error(reply, "question ended")
        # the key is never lost: it is the agent's, or it ended the question that the phone then missed
        assert pane.program.received_before_key("x")[before:] == (b"k" if reply.ok else b""), step
        accepted += reply.ok
        if accepted == 2:
            return
    pytest.fail(f"the phone's answer came before the key in {accepted} steps: a lost key cannot show")


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result")
def test_a_user_who_unlocks_the_screen_gets_the_question_back(desktop, pane):
    _, login = desktop
    question = pane.ask()
    login.locked = False
    wait_until(lambda: pane.state(question) == "cancelled", timeout=AWAY)
    assert_error(pane.request(), "not presented")


@pytest.mark.since("0.46.0")
@pytest.mark.covers("ask.agent", "ask.result", "session.split")
def test_a_key_in_one_pane_of_a_split_leaves_the_question_of_the_other_pane(pane):
    left = pane.ask()
    assert_ok(pane.ctl.request("session.split", pane.sid, mode="on"))
    # the new pane has the keyboard
    tree = pane.ctl.wait_tree(lambda tree: find_session(tree, pane.sid)["splitFocused"])
    pane.ctl.wait_own_lead(pane.sid, "right")
    (other,) = [node["paneID"] for node in find_session(tree, pane.sid)["surfaces"] if node["kind"] == "right"]
    right = assert_ok(pane.request(paneID=other))["id"]

    # the first key counts, also before the window draws a frame after the question
    pane.ui.press("k")
    pane.wait_back(right)
    assert pane.state(left) == "pending"
    assert pane.program.received() == b""


@pytest.mark.since("0.46.0")
@pytest.mark.requires("live-any-shell", reason="the origin's session must be Live in any login shell")
@pytest.mark.requires("desktop-origin", reason="the origin is the desktop app, whose screen is locked")
@pytest.mark.covers("ask.agent", "ask.result", "live.attach")
def test_the_first_key_on_another_machine_gives_the_question_back_at_its_origin(
    adapter, request, launch, ui_for, phones, tmp_path
):
    from agterm_conformance.login_session import LoginSession

    root = tmp_path / "origin"
    root.mkdir()
    origin = RemoteOrigin(adapter, root, launch_options={**launch_options(request), "ssh_home": phones})
    try:
        origin.start()
        viewer = launch(path_prefix=origin.viewer_path, settings=LIVE)
        with LoginSession(origin.instance, locked=True), LoginSession(viewer.instance, locked=True):
            ctl = Ctl(origin.instance)
            pane = Pane(ctl, ui_for(ctl))
            local = assert_ok(ssh_bound_request(viewer, "live.attach", pane.sid, host=origin.host))["id"]
            viewer.wait_tree(lambda tree: find_session(tree, local).get("realized"))
            viewer.wait_own_lead(local, "left")
            question = pane.held()
            # until the viewer has the list of held questions, a key goes to the agent; the context comes after the list
            assert_ok(ctl.request("session.context", pane.sid, mode="set", text="fence"))
            viewer.wait_tree(lambda tree: find_session(tree, local).get("context") == "fence")
            ui = ui_for(viewer)
            ui.press("k")
            pane.wait_back(question)
            ui.press("m")
            pane.program.wait_received(b"m")
            assert pane.program.received() == b"m"
    finally:
        origin.stop()


test_the_first_key_gives_the_question_back_and_the_next_one_reaches_the_agent_below_the_level = ported_ahead(
    test_the_first_key_gives_the_question_back_and_the_next_one_reaches_the_agent
)
test_a_first_key_that_stays_down_reaches_the_agent_only_after_its_release_below_the_level = ported_ahead(
    test_a_first_key_that_stays_down_reaches_the_agent_only_after_its_release
)
test_text_of_an_input_method_gives_the_question_back_and_reaches_the_agent_in_full_below_the_level = ported_ahead(
    test_text_of_an_input_method_gives_the_question_back_and_reaches_the_agent_in_full
)
test_a_chord_of_the_app_keeps_its_function_and_leaves_the_question_below_the_level = ported_ahead(
    test_a_chord_of_the_app_keeps_its_function_and_leaves_the_question
)
test_a_copy_and_a_paste_work_and_leave_the_question_below_the_level = ported_ahead(
    test_a_copy_and_a_paste_work_and_leave_the_question
)
test_a_binding_that_stays_down_gives_the_question_back_at_its_first_repeat_with_input_below_the_level = ported_ahead(
    test_a_binding_that_stays_down_gives_the_question_back_at_its_first_repeat_with_input
)
test_a_key_sequence_gives_the_question_back_only_when_it_breaks_off_below_the_level = ported_ahead(
    test_a_key_sequence_gives_the_question_back_only_when_it_breaks_off
)
test_a_key_that_ends_the_sequence_of_another_pane_gives_the_question_of_that_pane_back_below_the_level = ported_ahead(
    test_a_key_that_ends_the_sequence_of_another_pane_gives_the_question_of_that_pane_back
)
test_a_key_at_the_moment_of_the_answer_reaches_the_agent_or_gives_the_question_back_below_the_level = ported_ahead(
    test_a_key_at_the_moment_of_the_answer_reaches_the_agent_or_gives_the_question_back
)
test_a_user_who_unlocks_the_screen_gets_the_question_back_below_the_level = ported_ahead(
    test_a_user_who_unlocks_the_screen_gets_the_question_back
)
test_a_key_in_one_pane_of_a_split_leaves_the_question_of_the_other_pane_below_the_level = ported_ahead(
    test_a_key_in_one_pane_of_a_split_leaves_the_question_of_the_other_pane
)
test_the_first_key_on_another_machine_gives_the_question_back_at_its_origin_below_the_level = ported_ahead(
    test_the_first_key_on_another_machine_gives_the_question_back_at_its_origin
)
test_a_dead_key_gives_the_question_back_and_its_letter_reaches_the_agent_in_full_below_the_level = ported_ahead(
    test_a_dead_key_gives_the_question_back_and_its_letter_reaches_the_agent_in_full
)
