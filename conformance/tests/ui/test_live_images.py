"""The images that a program drew in a Live pane before a client attached, in the window of that client: after a
relaunch of the app, and in a viewer that attaches while the first window still shows the session. The same rows, the
same cursor and the same pixels are there again, in the history and under a full-screen program too. An image that is
gone stays away. The attach gives the program no input.

Windows' pseudoconsole drops the Kitty graphics escapes of a program. There the output goes into the session through
`ngterm-session print`, as that of `ngtermctl clipboard set` does."""

import base64
import io
import os
import random
import shlex
import sys

import pytest
from agterm_conformance.drivers.pixels import Picture
from agterm_conformance.live_client import print_output
from agterm_conformance.match import assert_ok, find_session, session_ids
from agterm_conformance.painted_pane import KEYS, PAINT_TIMEOUT
from agterm_conformance.plugin import Ctl
from agterm_conformance.recording_program import RecordingProgram
from agterm_conformance.remote_origin import ssh_bound_request
from agterm_conformance.wait import wait_until
from PIL import Image, ImageChops

WINDOWS = sys.platform == "win32"
PAST, PRESENT, LATER = KEYS
# The border of an image, by which a test knows that the picture of the window has all of it.
EDGE = (255, 170, 0)
# At most the pixels of a border on the screen.
EDGE_PIXELS = 8
# an attach over ssh, with room for a loaded host
SLOW = 30.0
# the bytes of each part in which `kitten icat` sends an image
PART = 4096
# The rows of an image of `_image`.
IMAGE_ROWS = 4
# More rows than the photo has on the screen.
PHOTO_ROWS = 12
# The prompt of sh, bash, zsh and fish, as a user and as root.
SHELL_PROMPT = r"[$#%>❯]\s*\Z"

pytestmark = [
    pytest.mark.requires("live-any-shell", reason="an attach of agterm's replays the text of a session, not its images"),
    pytest.mark.skipif(
        sys.platform == "darwin",
        reason="the images are found by their pixels; a macOS runner's screenshot needs a grant",
    ),
]
RELAUNCH = pytest.mark.covers("behavior:restore.live-session-survives-relaunch")


@pytest.fixture
def ui_for(ui_for):
    def in_front(ctl):
        ui = ui_for(ctl)
        if WINDOWS:
            # the console of a runner covers the window
            ui.move(ui.window())
        return ui

    return in_front


def _parts(keys, data):
    """The commands of one image, as many as its data needs."""
    payload = base64.b64encode(data).decode()
    pieces = [payload[at : at + PART] for at in range(0, len(payload), PART)]
    return [
        f"\x1b_G{keys + ',' if index == 0 else ''}m={int(index < len(pieces) - 1)};{piece}\x1b\\"
        for index, piece in enumerate(pieces)
    ]


def _edged(pixels, side):
    """`pixels` with a border of `EDGE` above and below."""
    border = bytes(EDGE) * side * (side // 10)
    return border + pixels[len(border) : -len(border)] + border


def _image(color, number, side=20, pixels=None):
    """An image of one color, with a border, over 20 columns and 4 rows; the cursor goes to the row below it."""
    data = _edged(pixels or bytes(color) * side**2, side)
    return "".join(_parts(f"a=T,q=2,i={number},f=24,s={side},v={side},c=20,r={IMAGE_ROWS}", data)) + "\r\n"


def _noise(color, side):
    """Pixels that the window still shows as `color` (`drivers.pixels.TOLERANCE`), but that compress only to a half."""
    source, data = random.Random(0), bytearray(3 * side**2)
    for channel, level in enumerate(color):
        near = bytes(level + (value % 16 if level < 128 else -(value % 16)) for value in range(256))
        data[channel::3] = source.randbytes(side**2).translate(near)
    return bytes(data)


def _photo():
    """A PNG that is different in each pixel, with a border of one color by which the window finds it."""
    photo = Image.new("RGB", (240, 160), PAST)
    photo.paste(Image.merge("RGB", [
        Image.linear_gradient("L").resize((224, 144)),
        Image.linear_gradient("L").rotate(90).resize((224, 144)),
        Image.radial_gradient("L").resize((224, 144)),
    ]), (8, 8))
    return photo


class _PrintedProgram(RecordingProgram):
    """A program whose output comes through `ngterm-session print`; it reads its input itself."""

    def __init__(self, ctl):
        super().__init__(ctl, None)
        self._ctl, self._sid, self._print = ctl, None, None

    def print_from_now_on(self, sid):
        ctl = self._ctl
        # what the pseudoconsole draws at its start must not come after the first print
        self.write("started")
        ctl.wait_text(sid, "started")
        self._sid = sid
        endpoint, daemon = _daemon(ctl, sid)
        self._print = lambda data: print_output(ctl.instance, endpoint, daemon, data.encode())
        self.write("\x1b[H\x1b[2J")

    def write(self, data):
        (self._print or super().write)(data)

    def write_below(self, image, text):
        """The pseudoconsole draws `text` again when the pane gets another size, which takes printed text away."""
        super().write("\x1b[H\x1b[2J" + "\r\n" * IMAGE_ROWS + text)
        self._ctl.wait_text(self._sid, rf"{text}\s*\Z")
        self._print(f"\x1b7\x1b[H{image}\x1b8")


def _start(launch):
    ctl = launch(settings={"restoreMode": "live"})
    program = _PrintedProgram(ctl) if WINDOWS else RecordingProgram(ctl, None)
    sid = assert_ok(ctl.request("session.new", command=program.command))["id"]
    _wait_live(ctl, sid)
    if WINDOWS:
        program.print_from_now_on(sid)
    return ctl, program, sid


def _daemon(ctl, sid):
    """Where the session server is, and its name for the left pane of `sid`."""
    vocabulary = ctl.vocabulary
    endpoint = assert_ok(ctl.request(vocabulary.command("live.tree")))["remote"]["endpoint"]
    rows = assert_ok(ctl.request(vocabulary.command("live.list")))[vocabulary.result_key]["entries"]
    (daemon,) = [row["daemon"] for row in rows if row.get("sessionID") == sid and row["pane"] == "left"]
    return endpoint, daemon


def _wait_lead(ctl, sid, role):
    def reported():
        (left,) = [surface for surface in find_session(ctl.tree(), sid)["surfaces"] if surface["kind"] == "left"]
        assert left.get("lead") == role, left
        return True

    wait_until(reported, SLOW)


def _wait_live(ctl, sid):
    ctl.wait_mounted(sid, "left")
    ctl.wait_tree(lambda tree: find_session(tree, sid).get(ctl.vocabulary.backed_key) is True)


def _relaunch(launch, ctl, sid):
    ctl = launch.relaunch(ctl, user_quit=True)
    _wait_live(ctl, sid)
    return ctl


def _text(ui):
    """The rows of the window's pane and its cursor."""
    text = ui.terminal_text()
    return [line.rstrip() for line in text.lines], text.caret


def _look(ui):
    """The rows of the window's pane, its cursor, and where each image is. An image that the picture has only a part of
    is an error: on a Windows runner, a large image that is new can show in parts for a moment."""
    rows, caret = _text(ui)
    picture = Picture.of_window(ui)
    images = {KEYS.index(color): box for color in KEYS if (box := picture.solid(color))}
    for left, top, right, bottom in images.values():
        for edge in ((left, top - EDGE_PIXELS, right, top), (left, bottom, right, bottom + EDGE_PIXELS)):
            assert picture.bounds(EDGE, edge), f"an image is not whole: {images}"
    return rows, caret, images


def _wait_images(ui, last, *colors, line_break=False):
    """The look of a pane whose last row of text is `last`, with the cursor after it or after its `line_break`, and
    which shows the images of `colors` alone. UI Automation reads the cursor before the text, so the two can be of
    different frames."""
    expected = {KEYS.index(color) for color in colors}

    def shown():
        rows, caret, images = look = _look(ui)
        end = max((index for index, row in enumerate(rows) if row), default=0)
        after = (end + 1, 0) if line_break else (end, len(last))
        assert rows[end] == last and caret == after and images.keys() == expected, f"the window shows {look}"
        return look

    return wait_until(shown, PAINT_TIMEOUT)


def _wait_top(ui, first, color):
    """The look of a pane that a person scrolled to its first row `first`: the cursor is below the rows that show, which
    the accessible text gives as its end."""

    def shown():
        rows, caret, images = look = _look(ui)
        end = len(rows) - 1, len(rows[-1])
        assert rows[0] == first and caret == end and images.keys() == {KEYS.index(color)}, f"the window shows {look}"
        return look

    return wait_until(shown, PAINT_TIMEOUT)


def _wait_look(ui, expected):
    def same():
        look = _look(ui)
        assert look == expected, f"the window shows {look}, not {expected}"
        return True

    wait_until(same, PAINT_TIMEOUT)


def _assert_heard_nothing(program, ui):
    program.ui = ui
    assert program.received_before_key() == b"", "the attach gave the program input"


def _icat(ctl, sid, file, image):
    """The line that clears the screen of a shell and shows `image` above its next prompt."""
    if not WINDOWS:
        file.write_text(f"\x1b7\x1b[?r\x1b8\r{image}\r\n", encoding="ascii")
        return f"clear; cat {shlex.quote(os.fspath(file))}\n"
    # the cursor goes back to where the pseudoconsole has it, below the rows that the shell left for the image
    file.write_text(f"\x1b7\x1b[H{image}\x1b8", encoding="ascii")
    script = file.with_suffix(".cmd")
    script.write_text(
        f'@"{_daemon(ctl, sid)[0]["executable"]}" print "%NGTERM_LIVE_SESSION%" < "{file}"\n', encoding="utf-8"
    )
    return f"Clear-Host; 1..{PHOTO_ROWS} | % {{ '' }}; & '{script}'\n"


@RELAUNCH
def test_a_photo_at_a_prompt_shows_again_after_a_relaunch(launch, ui_for, tmp_path):
    photo, png = _photo(), io.BytesIO()
    photo.save(png, "PNG")
    # what `kitten icat` writes for a PNG once the terminal said that it takes images
    parts = _parts("a=T,q=2,f=100,s=240,v=160", png.getvalue())
    assert len(parts) > 1
    file = tmp_path / "icat"

    def photographed(ui):
        picture = Picture.of_window(ui)
        box = picture.solid(PAST)
        assert box, "no photo"
        seen = picture.image.crop(box)
        assert seen.size == photo.size, f"the photo is {seen.size}"
        most = max(high for _, high in ImageChops.difference(seen, photo).getextrema())
        assert most <= 3, f"a pixel of the photo is {most} off"
        return box

    ctl = launch(settings={"restoreMode": "live"})
    sid = assert_ok(ctl.request("session.new"))["id"]
    _wait_live(ctl, sid)
    ctl.wait_text(sid, SHELL_PROMPT)
    assert_ok(ctl.request("session.type", sid, text=_icat(ctl, sid, file, "".join(parts))))
    ui = ui_for(ctl)
    box = wait_until(lambda: photographed(ui), PAINT_TIMEOUT)
    assert_ok(ctl.request("session.type", sid, text="echo half-typed"))
    ctl.wait_text(sid, r"echo half-typed\s*\Z")

    def typed():
        rows, (row, column) = text = _text(ui)
        assert rows[row].endswith("echo half-typed") and column == len(rows[row]), f"the window shows {text}"
        return text

    before = wait_until(typed)

    ctl = _relaunch(launch, ctl, sid)
    ui = ui_for(ctl)
    assert wait_until(lambda: photographed(ui), PAINT_TIMEOUT) == box
    assert wait_until(typed) == before
    # an answer of the terminal would stand between the two halves
    assert_ok(ctl.request("session.type", sid, text="-command\n"))
    ctl.wait_text(sid, r"(?m)^half-typed-command\s*$")


@RELAUNCH
def test_an_image_in_the_history_shows_when_a_person_scrolls_to_it_after_a_relaunch(launch, ui_for):
    ctl, program, sid = _start(launch)
    lines = "".join(f"row-{number}\r\n" for number in range(100))
    program.write(f"first\r\n{_image(PAST, 1)}under\r\n{lines}{_image(PRESENT, 2)}last")
    ui = ui_for(ctl)
    bottom = _wait_images(ui, "last", PRESENT)
    ui.scroll(ui.window(), -200)
    top = _wait_top(ui, "first", PAST)

    ctl = _relaunch(launch, ctl, sid)
    ui = ui_for(ctl)
    _wait_look(ui, bottom)
    ui.scroll(ui.window(), -200)
    _wait_look(ui, top)
    ui.scroll(ui.window(), 200)
    _wait_look(ui, bottom)
    _assert_heard_nothing(program, ui)


@RELAUNCH
@pytest.mark.parametrize("clear", ["\x1b[H\x1b[2J\x1b[3J", "\x1b[H\x1b[2J", "\x1bc"], ids=["clear", "screen", "reset"])
def test_an_image_of_a_cleared_screen_stays_away_after_a_relaunch(launch, ui_for, clear):
    ctl, program, sid = _start(launch)
    program.write(f"{_image(PAST, 1)}old")
    ui = ui_for(ctl)
    _wait_images(ui, "old", PAST)
    program.write(f"{clear}new")
    before = _wait_images(ui, "new")

    ctl = _relaunch(launch, ctl, sid)
    ui = ui_for(ctl)
    # an image that comes after the attach ends the wait for the one that must not come
    program.write(f"\r\n{_image(PRESENT, 2)}after")
    after = _wait_images(ui, "after", PRESENT)
    assert after[0][0] == before[0][0] == "new"
    _assert_heard_nothing(program, ui)


@RELAUNCH
def test_each_screen_has_its_own_images_after_a_relaunch_under_a_full_screen_program(launch, ui_for):
    ctl, program, sid = _start(launch)
    program.write(f"{_image(PAST, 1)}shell")
    ui = ui_for(ctl)
    shell = _wait_images(ui, "shell", PAST)
    program.write(f"\x1b[?1049h\x1b[H{_image(PRESENT, 1)}full screen")
    full = _wait_images(ui, "full screen", PRESENT)

    ctl = _relaunch(launch, ctl, sid)
    ui = ui_for(ctl)
    _wait_look(ui, full)
    program.write("\x1b[?1049l")
    _wait_look(ui, shell)
    program.write(f"\r\n{_image(LATER, 2)}later")
    _wait_images(ui, "later", PAST, LATER)
    _assert_heard_nothing(program, ui)


@RELAUNCH
def test_the_program_deletes_one_of_two_images_before_a_relaunch_and_the_other_after_it(launch, ui_for):
    ctl, program, sid = _start(launch)
    program.write(f"{_image(PAST, 1)}{_image(PRESENT, 2)}both")
    ui = ui_for(ctl)
    _wait_images(ui, "both", PAST, PRESENT)
    program.write("\x1b_Ga=d,d=I,i=1,q=2\x1b\\\r\none")
    before = _wait_images(ui, "one", PRESENT)

    ctl = _relaunch(launch, ctl, sid)
    ui = ui_for(ctl)
    _wait_look(ui, before)
    # the id of the program still names its image
    program.write("\x1b_Ga=d,d=I,i=2,q=2\x1b\\\r\nnone")
    _wait_images(ui, "none")
    _assert_heard_nothing(program, ui)


@RELAUNCH
def test_images_that_still_come_survive_a_change_of_the_screen(launch, ui_for):
    """The window attaches under a full-screen program, so all images of the shell's screen are due when that program
    ends. They take many parts, so it starts and ends again between them."""
    ctl, program, sid = _start(launch)
    side = 1000
    large = "".join(_image(color, number, side, _noise(color, side)) for number, color in enumerate(KEYS, 1))
    program.write(f"{large}shell")
    ui = ui_for(ctl)
    shell = _wait_images(ui, "shell", *KEYS)
    program.write("\x1b[?1049h\x1b[Hfull")
    _wait_images(ui, "full")

    ctl = _relaunch(launch, ctl, sid)
    _wait_images(ui_for(ctl), "full")
    for _ in range(5):
        program.write("\x1b[?1049l")
        program.write("\x1b[?1049h\x1b[Hfull")
    program.write("\x1b[?1049l")
    ui = ui_for(ctl)
    _wait_look(ui, shell)
    _assert_heard_nothing(program, ui)


@RELAUNCH
@pytest.mark.parametrize("cursor", ["C=1", "C=0"], ids=["stays", "moves"])
def test_an_attach_in_the_middle_of_an_image_keeps_the_rows_and_the_other_images(launch, ui_for, cursor):
    ctl, program, sid = _start(launch)
    program.write(f"{_image(PAST, 1)}first\r\n")
    ui = ui_for(ctl)
    _wait_images(ui, "first", PAST, line_break=True)
    *head, tail = _parts(f"a=T,q=2,i=2,f=24,s=100,v=100,c=20,r=4,{cursor}", _edged(bytes(PRESENT) * 100**2, 100))
    program.write("".join(head))

    ctl = _relaunch(launch, ctl, sid)
    ui = ui_for(ctl)
    _wait_images(ui, "first", PAST, line_break=True)
    program.write(f"{tail}\r\nlast")
    _wait_images(ui, "last", PAST, PRESENT)
    program.write(f"\r\n{_image(LATER, 3)}end")
    before = _wait_images(ui, "end", *KEYS)
    _assert_heard_nothing(program, ui)

    # the next attach gets the whole image from the session
    ctl = _relaunch(launch, ctl, sid)
    _wait_look(ui_for(ctl), before)


@pytest.mark.covers("behavior:restore.live-session-survives-relaunch", "session.lead")
def test_a_window_that_follows_after_a_relaunch_shows_the_images_once_it_takes_the_lead(launch, ui_for):
    """The client that leads has a grid of its own, so the window must wait for its own to have the images."""
    ctl, program, sid = _start(launch)
    if WINDOWS:
        program.write_below(_image(PAST, 1), "led")
    else:
        program.write(f"{_image(PAST, 1)}led")
    before = _wait_images(ui_for(ctl), "led", PAST)
    endpoint, daemon = _daemon(ctl, sid)

    terminal = {"columns": 50, "rows": 15}
    with ctl.vocabulary.leading_client(ctl.instance, endpoint, daemon, terminal=terminal):
        _wait_lead(ctl, sid, "follower")
        ctl = _relaunch(launch, ctl, sid)
        _wait_lead(ctl, sid, "follower")
        assert_ok(ctl.request("session.lead", sid))
        _wait_lead(ctl, sid, "leader")
        ui = ui_for(ctl)
        _wait_look(ui, before)
    _assert_heard_nothing(program, ui)


@pytest.mark.parametrize("remote_origin", ["instance"], indirect=True)
@pytest.mark.requires("posix-origin", "desktop-origin", reason="the origin is a desktop app behind a real sshd")
@pytest.mark.covers("live.attach", "session.text")
def test_a_viewer_that_attaches_beside_the_first_window_shows_the_images_too(remote_origin, remote_viewer, ui_for):
    origin, local = Ctl(remote_origin.instance), None
    program = RecordingProgram(origin, None)
    sid = assert_ok(origin.request("session.new", command=program.command))["id"]
    try:
        _wait_live(origin, sid)
        origin.wait_response(
            origin.vocabulary.command("live.tree"),
            None,
            lambda response: sid in {row["id"] for row in assert_ok(response)["remote"]["sessions"]},
        )
        program.write(f"{_image(PAST, 1)}{_image(PRESENT, 2)}both")
        _wait_images(ui_for(origin), "both", PAST, PRESENT)

        # another grid than that of the origin's window
        assert_ok(remote_viewer.request("window.resize", width=900, height=600))
        local = assert_ok(ssh_bound_request(remote_viewer, "live.attach", sid, host=remote_origin.host))["id"]
        remote_viewer.wait_mounted(local, "left", timeout=SLOW)
        viewer = ui_for(remote_viewer)
        _wait_images(viewer, "both", PAST, PRESENT)
        program.write(f"\x1b_Ga=d,d=I,i=1,q=2\x1b\\\r\n{_image(LATER, 3)}changed")
        _wait_images(viewer, "changed", PRESENT, LATER)
        assert program.received() == b"", "the attach gave the program input"

        # the window reports its role late, and before that the request changes nothing
        _wait_lead(origin, sid, "follower")
        assert_ok(origin.request("session.lead", sid))
        _wait_lead(origin, sid, "leader")
        _wait_images(ui_for(origin), "changed", PRESENT, LATER)
        assert program.received() == b"", "the change of the lead gave the program input"
    finally:
        for ctl, row in ((remote_viewer, local), (origin, sid)):
            if row in session_ids(ctl.tree()):
                assert_ok(ctl.request("session.close", row))
