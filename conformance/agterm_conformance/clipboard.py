"""The clipboard an instance copies to and pastes from, which a test seeds and reads as another program does.

- Linux, ui layer: the CLIPBOARD selection of the instance's own Xvfb (`x11_transfer`), so each instance has its own.
- Windows: the desktop's one clipboard, which every program on the machine shares. A test that uses it holds a lock for
  its whole run, so two runs on one desktop never read each other's copies. It runs only on a CI runner, or where
  `CONFORMANCE_DESKTOP_CLIPBOARD=1` says that the desktop is a throwaway: elsewhere it skips, as it would replace what
  the user copied.

A test takes the `clipboard` fixture and carries the `clipboard` marker, which the harness reads before anything starts:
the fixture without the marker is a usage error."""

from __future__ import annotations

import contextlib
import os
import sys
import tempfile
from abc import ABC, abstractmethod
from collections.abc import Iterator, Mapping
from pathlib import Path
from typing import Any

from agterm_conformance.wait import wait_until

MARKER = "clipboard"
FIXTURE = "clipboard"
DESKTOP_VARIABLE = "CONFORMANCE_DESKTOP_CLIPBOARD"
# as long as the slowest marked test of another run can take
LOCK_TIMEOUT = 300.0


def is_shared(platform: str = sys.platform) -> bool:
    """Whether the instances of `platform` share one clipboard with each other and with the desktop's user."""
    return not platform.startswith("linux")


def refusal(platform: str = sys.platform, environ: Mapping[str, str] = os.environ) -> str | None:
    """Why a marked test may not run here; None where it may."""
    if not is_shared(platform) or environ.get("CI") or environ.get(DESKTOP_VARIABLE) == "1":
        return None
    return f"the test replaces the desktop's clipboard: set {DESKTOP_VARIABLE}=1 on a throwaway desktop"


def lock_path() -> Path:
    return Path(tempfile.gettempdir()) / "agterm-conformance-clipboard.lock"


def _try_lock(descriptor: int) -> bool:
    try:
        if sys.platform == "win32":
            import msvcrt

            os.lseek(descriptor, 0, os.SEEK_SET)
            msvcrt.locking(descriptor, msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        return False
    return True


@contextlib.contextmanager
def alone(path: Path | None = None, timeout: float = LOCK_TIMEOUT) -> Iterator[None]:
    """Holds the machine's clipboard lock, after the run that has it lets it go. The OS frees the lock of a run that
    was killed."""
    descriptor = os.open(path or lock_path(), os.O_RDWR | os.O_CREAT, 0o600)

    def taken() -> bool:
        return _try_lock(descriptor)

    taken.__qualname__ = "the clipboard lock, which another run holds"
    try:
        wait_until(taken, timeout)
        yield
    finally:
        os.close(descriptor)


class Clipboard(ABC):
    """One clipboard, read and written by the harness in place of another program."""

    @abstractmethod
    def set_text(self, text: str) -> None:
        """Copies `text`, as another program does."""

    @abstractmethod
    def text(self) -> str | None:
        """The text on the clipboard; None when it holds none."""

    @abstractmethod
    def data(self, mime: str) -> bytes | None:
        """What the clipboard offers as `mime` (`text/html`, `image/png`); None when it offers no such type."""

    def close(self) -> None:
        """Ends what `set_text` left running."""

    def wait_text(self, expected: str) -> None:
        """Until the clipboard holds exactly `expected`."""

        def holds() -> bool:
            text = self.text()
            assert text == expected, f"the clipboard holds {text!r}"
            return True

        holds.__qualname__ = f"the clipboard holds {expected!r}"
        wait_until(holds)


class X11Clipboard(Clipboard):
    def __init__(self, display: str, directory: Path) -> None:
        self.display, self.directory = display, directory
        self._owner: Any = None

    def set_text(self, text: str) -> None:
        from agterm_conformance.x11_transfer import TEXT, ClipboardOwner

        self.close()
        self._owner = ClipboardOwner(self.display, {TEXT[0]: text.encode()}, self.directory)

    def text(self) -> str | None:
        data = self.data("UTF8_STRING")
        return None if data is None else data.decode()

    def data(self, mime: str) -> bytes | None:
        from agterm_conformance.x11_transfer import read_clipboard

        return read_clipboard(self.display, mime)

    def offered(self, selection: str) -> dict[str, bytes | None]:
        """What the owner of `selection` (`CLIPBOARD`, or `PRIMARY`, which a middle-click pastes) gives for each data
        target that it lists; None for one that it then refuses."""
        from agterm_conformance.x11_transfer import read_clipboard

        listed = read_clipboard(self.display, "TARGETS", selection)
        names = [] if listed is None else listed.decode().split("\n")
        # these name a request, not data
        requests = {"TARGETS", "SAVE_TARGETS", "MULTIPLE"}
        return {name: read_clipboard(self.display, name, selection) for name in names if name not in requests}

    def close(self) -> None:
        if self._owner is not None:
            self._owner.close()
            self._owner = None


def of_instance(instance: Any, directory: Path) -> Clipboard:
    """The clipboard `instance` copies to; refuses one whose clipboard is the desktop's where `refusal` holds."""
    if sys.platform.startswith("linux"):
        if instance.ui is None:
            raise RuntimeError("only an instance on its own Xvfb (the ui layer's) has a clipboard of its own")
        instance.ui.check(instance.env, instance.root)
        return X11Clipboard(instance.ui.display, directory)
    if reason := refusal():
        raise RuntimeError(reason)
    if sys.platform == "win32":
        from agterm_conformance.windows_clipboard import WindowsClipboard

        return WindowsClipboard()
    raise RuntimeError(f"no clipboard reader for {sys.platform}")
