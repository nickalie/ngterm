"""The Rust build: it reports its own parity level and capabilities on `version`; its GPUI frontend renders through
Vulkan, on lavapipe only, and needs a seat on its compositor. On macOS it renders through Metal and requires a graphical
desktop. On Windows it renders through DirectX on the machine's
adapter (a runner's or a VM's, WARP without one), serves its control socket on a named pipe and quits on the session's
end sent to its hidden window (base.py's module docs)."""

from __future__ import annotations

import dataclasses
import json
import os
import shutil
import subprocess
import sys
import threading
from collections.abc import Mapping, Sequence
from dataclasses import replace
from pathlib import Path
from typing import TYPE_CHECKING, Any

from agterm_conformance import adopted_process, clock, release_fixture
from agterm_conformance.impls import base
from agterm_conformance.impls.base import (
    RUST_PREFIX,
    FAKE_SEAT_ARG,
    LAUNCH_TIMEOUT,
    NO_PROFILE,
    POLL_INTERVAL,
    Adapter,
    Instance,
    LaunchError,
    Profile,
    lavapipe_icd,
    software_rendering_env,
    version_tuple,
)
from agterm_conformance.vocabulary import LIVE

if TYPE_CHECKING:
    from agterm_conformance.releases_api import ReleaseFeed
    from agterm_conformance.web_engine_fixture import WebEngine

# `version` -> result.conformance = {"parityLevel": "0.45.0", "capabilities": ["posix-shell", ...]}.
# Optional: a build without it, like a run without a binary, is below every level.
CONFORMANCE_FIELD = "conformance"
# What `ngtermctl` serves alone, so the app's own list does not name it.
CLI_CAPABILITIES = frozenset({"phone-fixture"})
# The staged layout's installed-build identity, relative to the stage root (scripts/stage.sh,
# crates/ngterm-core/src/identity.rs): a version line, then a commit line.
INSTALLED_FILE = Path("share/ngterm/app-BUILD")
# Where an instance's private install lies in its root.
PRIVATE_INSTALL_DIR = "install"
RELEASE_INSTALL_DIR = "release"
# The helper waits up to 60 seconds for the app to quit; after that it moves two directories.
INSTALLER_TIMEOUT = 30.0
# The argument of the process that starts the app again after a live sessions reset on Windows
# (crates/ngterm-gpui/src/live_runtime.rs), and how long it gets once the app is gone.
RELAUNCH_FLAG = "--relaunch-after"
RELAUNCH_TIMEOUT = 10.0
LEFTOVER_REAP_TIMEOUT = 20.0
# The release packaging's marker that enables updates, relative to the install root (`ngterm-update`'s `MARKER`).
UPDATE_MARKER = Path("share/ngterm/update-format")
# The AppImage file that an updatable private install on Linux names, in the instance root.
APP_IMAGE = "ngterm.AppImage"

class ProfileError(ValueError):
    pass


def profile_from_version(result: Mapping[str, Any] | None) -> Profile:
    block = (result or {}).get(CONFORMANCE_FIELD)
    if block is None:
        return NO_PROFILE
    if not isinstance(block, Mapping):
        raise ProfileError(f"version.{CONFORMANCE_FIELD} is not an object: {block!r}")
    level = block.get("parityLevel")
    capabilities = block.get("capabilities", [])
    if level is not None:
        if not isinstance(level, str):
            raise ProfileError(f"parityLevel is not a string: {level!r}")
        try:
            version_tuple(level)
        except ValueError as error:
            raise ProfileError(str(error)) from None
    if not isinstance(capabilities, list) or not all(isinstance(item, str) for item in capabilities):
        raise ProfileError(f"capabilities is not a list of strings: {capabilities!r}")
    return Profile(parity_level=level, capabilities=frozenset(capabilities))


class RustAdapter(Adapter):
    name = "rust"
    app_dir_name = "ngterm"
    ctl_name = "ngtermctl"
    env_prefix = RUST_PREFIX
    # ngterm's own names, the ones the shared tests speak (`live.*`, `ngtermctl live`, `result.live`, `backedByLive`).
    vocabulary = LIVE
    # macOS and Windows name their single instance by the app id and the state dir: a unique id keeps it off the user's too.
    needs_app_id = sys.platform.startswith("linux") or sys.platform in ("darwin", "win32")
    needs_runtime_dir = sys.platform.startswith("linux")
    # crates/ngterm-gpui/src/system_window.rs
    quit_window_class = "ngterm-system-window"

    def __init__(self, bin: Path | None, ctl: Path | None = None) -> None:
        super().__init__(bin, ctl)
        self._profile: Profile | None = None
        self._probe_error: Exception | None = None

    def weston_args(self) -> tuple[str, ...]:
        # through the module: the self-tests swap in their fake weston there
        base.require_fake_seat(base.compositor_program())
        return (*super().weston_args(), FAKE_SEAT_ARG)

    def platform_env(self, env: dict[str, str]) -> None:
        super().platform_env(env)
        if sys.platform.startswith("linux"):
            software_rendering_env(env, lavapipe_icd())

    @property
    def profile(self) -> Profile:
        """Resolved once: from the first launched instance, or by a probe launch when none ran yet."""
        if self.bin is None:
            return NO_PROFILE
        if self._probe_error is not None:
            # A fresh exception: re-raising the cached one would grow its traceback with every test.
            raise LaunchError(f"{self.name}: probe launch failed: {self._probe_error}") from self._probe_error
        if self._profile is None:
            # Remembered: a build that cannot launch must not cost every test another launch timeout.
            try:
                instance = self.launch()
            except Exception as error:
                self._probe_error = error
                raise
            self.stop(instance)
        assert self._profile is not None
        return self._profile

    def launch(
        self,
        timeout: float = LAUNCH_TIMEOUT,
        app_id: str | None = None,
        settings: Mapping[str, Any] | None = None,
        first_run: bool = False,
        private_install: bool = False,
        pane_shell: str | None = None,
        ui: Any = None,
        path_prefix: Sequence[os.PathLike[str] | str] = (),
        web_worker_fault: str | None = None,
        autosave_seconds: int | None = None,
        release_feed: ReleaseFeed | None = None,
        github_token: str | None = None,
        release_install: bool = False,
        web_engine: WebEngine | None = None,
        ssh_home: Path | None = None,
    ) -> Instance:
        instance = super().launch(
            timeout,
            app_id,
            settings,
            first_run,
            private_install,
            pane_shell,
            ui=ui,
            path_prefix=path_prefix,
            web_worker_fault=web_worker_fault,
            autosave_seconds=autosave_seconds,
            release_feed=release_feed,
            github_token=github_token,
            release_install=release_install,
            web_engine=web_engine,
            ssh_home=ssh_home,
        )
        return instance if first_run else self._profiled(instance)

    def serving(self, instance: Instance, timeout: float = LAUNCH_TIMEOUT) -> Instance:
        return self._profiled(super().serving(instance, timeout))

    def _profiled(self, instance: Instance) -> Instance:
        if self._profile is None:
            try:
                profile = profile_from_version(instance.version)
            except ProfileError:
                self.stop(instance)
                raise
            if profile != NO_PROFILE:
                capabilities = profile.capabilities | base.origin_capabilities() | CLI_CAPABILITIES
                profile = dataclasses.replace(profile, capabilities=capabilities)
            self._profile = profile
        return instance

    def default_ctl(self) -> Path | None:
        if self.bin is None:
            return None
        sibling = Path(self.bin).parent / (self.ctl_name + (".exe" if sys.platform == "win32" else ""))
        return sibling if sibling.exists() else None

    def instance_executable(self, root: Path, private_install: bool = False) -> list[str]:
        """A private install is the stage mirrored under the root (`lay_out_private_install`); a relaunch on that root
        runs from it again, as it does from a release install (`lay_out_release`)."""
        if (release := release_root(root)).is_dir():
            return [os.fspath(release_fixture.prefix(release) / "bin" / Path(self.executable()[0]).name)]
        install = root / PRIVATE_INSTALL_DIR
        if private_install:
            if self.bin is None:
                raise LaunchError(f"{self.name}: no binary to launch")
            lay_out_private_install(Path(self.bin), install)
        if install.is_dir():
            return [os.fspath(install / "bin" / Path(self.executable()[0]).name)]
        return self.executable()

    def lay_out_release(self, root: Path) -> None:
        if self.bin is None:
            raise LaunchError(f"{self.name}: no binary to launch")
        release_fixture.lay_out(_stage_of(Path(self.bin)), release_root(root))

    def reopened(self, instance: Instance) -> list[int]:
        if _release_program(instance) is not None:
            return super().reopened(instance)
        argv = [os.fspath(word) for word in instance.process.args]
        if sys.platform == "win32":
            if instance.job is None:
                return []
            return adopted_process.reopened_in(instance.job, argv, RELAUNCH_FLAG, RELAUNCH_TIMEOUT)
        if not sys.platform.startswith("linux"):
            return []
        return adopted_process.reopened_on(f"{self.variable('STATE_DIR')}={instance.state_dir}", argv[0])

    def reap_leftovers(self, instance: Instance) -> str | None:
        suffix = ".exe" if sys.platform == "win32" else ""
        server = Path(self.executable()[0]).with_name(f"{self.vocabulary.server}{suffix}")
        if not server.is_file():
            return None
        env = {**instance.env, self.vocabulary.directory_variable: instance.live_dir}

        def run(*arguments: str) -> str:
            done = clock.run([os.fspath(server), *arguments], LEFTOVER_REAP_TIMEOUT, env=env, stdin=subprocess.DEVNULL,
                             capture_output=True, text=True, errors="replace")
            if done.returncode != 0:
                raise OSError(f"{arguments[0]} exited with {done.returncode}: {(done.stdout + done.stderr).strip()}")
            return done.stdout

        try:
            names = run("list", "--short").split()
            return run("kill", "--force", *names).strip() if names else None
        except (OSError, subprocess.TimeoutExpired) as error:
            return f"the session server did not end them: {error}"

    def stop_helpers(self, instance: Instance) -> str | None:
        problems = [self.wait_for_installer(instance), *_end_installer(instance)]
        return "; ".join(filter(None, problems)) or None

    def wait_for_installer(self, instance: Instance, timeout: float = INSTALLER_TIMEOUT) -> str | None:
        """Waits for the helper that installs a ready update after the app quit, until it ends or becomes the app that
        it opens again. Returns what went wrong."""
        root = release_root(instance.root)
        deadline = clock.monotonic() + timeout
        while helpers := _installers(root):
            if clock.monotonic() >= deadline:
                return f"the update helper {helpers} still ran {timeout}s after the quit"
            threading.Event().wait(POLL_INTERVAL)
        return None

    def write_installed(self, instance: Instance, version: str | None, commit: str | None = None) -> None:
        install = instance.root / PRIVATE_INSTALL_DIR
        if not install.is_dir():
            raise LaunchError(f"{self.name}: the instance has no private install: launch(private_install=True)")
        file = install / INSTALLED_FILE
        if version is None:
            file.unlink(missing_ok=True)
            return
        file.parent.mkdir(parents=True, exist_ok=True)
        # By a rename, as scripts/stage.sh publishes it: a request never reads it half written.
        temporary = file.with_name(f".{file.name}.tmp")
        temporary.write_text(f"{version}\n{commit or ''}\n")
        os.replace(temporary, file)

    def make_updatable(self, root: Path, env: dict[str, str]) -> None:
        """The private install's layout is no Linux archive's (`usr/`) and has no `ngterm` directory: Windows marks it
        an MSI install, which needs neither, and Linux runs it as an AppImage, whose variables name the install and an
        image file in the root. macOS has no format that fits it."""
        install = root / PRIVATE_INSTALL_DIR
        if sys.platform == "win32":
            marker = install / UPDATE_MARKER
            marker.parent.mkdir(parents=True, exist_ok=True)
            marker.write_text("windows-msi\n")
        elif sys.platform.startswith("linux"):
            image = root / APP_IMAGE
            image.write_bytes(b"")
            env.update(APPIMAGE=os.path.realpath(image), APPDIR=os.path.realpath(install))
        else:
            raise LaunchError(f"{self.name}: no update format fits a private install on {sys.platform}")


def release_root(root: Path) -> Path:
    """Where an instance's release install lies in its root: in a directory of its own, since the updater works beside
    it, and apart from the state directory, which an update must not replace."""
    return root / RELEASE_INSTALL_DIR / release_fixture.ROOT_NAME


def _release_program(instance: Instance) -> Path | None:
    """The program of an instance that runs from a release install, by its path: an update takes the directory away."""
    program = Path(os.path.realpath(instance.process.args[0]))
    return program if program.is_relative_to(os.path.realpath(release_root(instance.root))) else None


def _installers(root: Path) -> list[int]:
    """The update helpers of the install at `root`: the live owners of its stages. On Linux also each process that has
    the install as an argument: the helper removes its stage before it ends or becomes the app (`exec`)."""
    owners = {pid for stage in release_fixture.stages(root) if (pid := _live_owner(stage)) is not None}
    if sys.platform.startswith("linux"):
        owners.update(adopted_process.given(os.path.realpath(root)))
    return sorted(owners)


def _end_installer(instance: Instance) -> list[str | None]:
    """Ends the update helper that still runs, or the app that it opened again and no `adopt` took. The two are one
    process: `exec` keeps the pid, and the path of the program, in the instance's own root, is an argument of both. On
    Windows the instance's job ends them."""
    if not sys.platform.startswith("linux") or (program := _release_program(instance)) is None:
        return []
    problems = []
    for pid in adopted_process.given(program):
        try:
            process = adopted_process.AdoptedProcess(pid, program)
        except ProcessLookupError:
            continue
        problems.append(base._terminate_app(replace(instance, process=process)))
    return problems


def _live_owner(stage: Path) -> int | None:
    """The process that owns an update stage (`ngterm-update`'s `staging`), while it runs."""
    try:
        pid = json.loads((stage / "owner.json").read_bytes())["pid"]
    except (OSError, ValueError, KeyError):
        return None  # the stage went, or its owner writes it now
    return pid if adopted_process.alive(pid) else None


def _stage_of(binary: Path) -> Path:
    if binary.parent.name != "bin":
        raise LaunchError(f"an install needs a staged binary (bin/<name>), not {binary}")
    return binary.parent.parent


def lay_out_private_install(binary: Path, install: Path) -> None:
    """A stage of its own for one instance: `binary` (a staged `bin/ngterm`) copied (hard-linked where it can be) and
    the installed-build identity copied, everything else of the stage linked to it. The app reads the identity beside
    the executable it was started from, so a test rewrites this copy and never the stage under test."""
    _mirror(_stage_of(binary), install, Path(), {Path("bin") / binary.name, INSTALLED_FILE})


def _mirror(stage: Path, install: Path, relative: Path, copied: set[Path]) -> None:
    (install / relative).mkdir(parents=True, exist_ok=True)
    for entry in sorted((stage / relative).iterdir()):
        path = relative / entry.name
        if path == INSTALLED_FILE:
            shutil.copy2(entry, install / path)
        elif path in copied:
            _copy(entry, install / path)
        elif any(path in item.parents for item in copied):
            _mirror(stage, install, path, copied)
        else:
            _link(entry, install / path)


def _link(source: Path, destination: Path) -> None:
    """A symlink; on Windows, where one needs a privilege the account may lack, a copy instead."""
    try:
        os.symlink(source, destination, target_is_directory=source.is_dir())
    except OSError:
        if sys.platform != "win32":
            raise
        if source.is_dir():
            shutil.copytree(source, destination, symlinks=True)
        else:
            shutil.copy2(source, destination)


def _copy(source: Path, destination: Path) -> None:
    """A hard link where the stage and the root share a filesystem: the binary is never written, only replaced."""
    try:
        os.link(source, destination)
    except OSError:
        shutil.copy2(source, destination)
