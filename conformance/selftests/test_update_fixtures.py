"""The parts of the desktop update tests: minisign signatures, the fixture release and its install, the release feed, the
web engine's mirror, and the adoption of a process that the harness did not start."""

from __future__ import annotations

import base64
import hashlib
import io
import json
import os
import shutil
import signal
import subprocess
import sys
import tarfile
import urllib.error
import urllib.request
import zipfile
from http.client import IncompleteRead
from pathlib import Path

import pytest
from agterm_conformance import release_fixture, web_engine_fixture
from agterm_conformance.adopted_process import AdoptedProcess, alive, running
from agterm_conformance.impls.base import Instance
from agterm_conformance.impls.rust import RustAdapter, release_root
from agterm_conformance.loopback import serve
from agterm_conformance.minisign import SigningKey
from agterm_conformance.releases_api import SIGNATURE, SUMS, StandIn, download_path, server_error
from agterm_conformance.wait import wait_until
from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

pytestmark = pytest.mark.skipif(sys.platform == "darwin", reason="no update fixture on macOS")


def _verify(public: str, data: bytes, signed: bytes, trusted_comment: str) -> None:
    key = base64.b64decode(public.splitlines()[1])
    _, signature, comment, whole = signed.decode().splitlines()
    signature_line = base64.b64decode(signature)
    assert (key[:2], signature_line[:2]) == (b"Ed", b"ED")
    assert key[2:10] == signature_line[2:10]
    assert comment == f"trusted comment: {trusted_comment}"
    verifier = Ed25519PublicKey.from_public_bytes(key[10:])
    verifier.verify(signature_line[10:], hashlib.blake2b(data).digest())
    verifier.verify(base64.b64decode(whole), signature_line[10:] + trusted_comment.encode())


def test_a_signature_binds_the_data_the_comment_and_the_key() -> None:
    key = SigningKey()
    signed = key.sign(b"data", "a comment")
    _verify(key.public, b"data", signed, "a comment")
    with pytest.raises(InvalidSignature):
        _verify(key.public, b"other", signed, "a comment")
    with pytest.raises(InvalidSignature):
        _verify(key.public, b"data", signed.replace(b"a comment", b"no comment"), "no comment")
    assert SigningKey().public != key.public


@pytest.fixture
def stage(tmp_path: Path) -> Path:
    stage = tmp_path / "stage"
    for name, text in {
        "bin/ngterm": "app",
        "bin/ngterm.pdb": "symbols",
        "share/ngterm/app-BUILD": "0.2.0\nabc\n",
        "share/ngterm/themes/One": "theme",
    }.items():
        file = stage / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
    return stage


def test_a_release_install_is_a_tree_of_its_own(tmp_path: Path, stage: Path) -> None:
    root = tmp_path / "release" / "ngterm"
    release_fixture.lay_out(stage, root)
    tree = release_fixture.prefix(root)
    assert (tree / "bin" / "ngterm").read_text() == "app"
    assert not (tree / "bin" / "ngterm.pdb").exists()
    assert not any(path.is_symlink() for path in root.rglob("*"))
    assert (tree / "share/ngterm/update-format").read_text() == release_fixture.update_format()
    assert not (stage / "share/ngterm/update-format").exists()
    assert release_fixture.installed(root) == "0.2.0"
    (tree / "share/ngterm/app-BUILD").write_text("9.9.9\n")
    assert (stage / "share/ngterm/app-BUILD").read_text() == "0.2.0\nabc\n"
    with pytest.raises(ValueError, match="named ngterm"):
        release_fixture.lay_out(stage, tmp_path / "release" / "other")


def test_a_release_differs_from_the_stage_in_its_identity(tmp_path: Path, stage: Path) -> None:
    release = release_fixture.build(stage, tmp_path)
    assert release.sha256 == hashlib.sha256(release.path.read_bytes()).hexdigest()
    unpacked = tmp_path / "unpacked"
    if sys.platform == "win32":
        zipfile.ZipFile(release.path).extractall(unpacked)
    else:
        with tarfile.open(release.path) as archive:
            archive.extractall(unpacked, filter="data")
    assert [entry.name for entry in unpacked.iterdir()] == ["ngterm"]
    tree = release_fixture.prefix(unpacked / "ngterm")
    assert (tree / "share/ngterm/app-BUILD").read_text() == "99.0.0\nabc\n"
    assert (tree / "share/ngterm/update-format").read_text() == release_fixture.update_format()
    assert (tree / "share/ngterm/themes/One").read_text() == "theme"
    assert not (tree / "bin" / "ngterm.pdb").exists()


def _get(url: str, **headers: str) -> bytes:
    with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=10) as response:
        return response.read()


def test_the_feed_offers_a_signed_release_and_records_its_downloads(tmp_path: Path, stage: Path) -> None:
    release = release_fixture.build(stage, tmp_path)
    stand_in = StandIn([server_error])
    with serve(stand_in.handler()) as server:
        stand_in.publish(server, release)
        feed = stand_in.feed(server)
        with pytest.raises(urllib.error.HTTPError, match="503"):
            _get(f"{feed.url}latest")
        offer = json.loads(_get(f"{feed.url}latest"))
        assert offer["tag_name"] == f"v{release.version}"
        assets = {asset["name"]: asset for asset in offer["assets"]}
        bodies = {name: _get(asset["browser_download_url"]) for name, asset in assets.items()}
    assert {name: len(body) for name, body in bodies.items()} == {name: a["size"] for name, a in assets.items()}
    assert assets[SUMS]["browser_download_url"] == f"{feed.url.rstrip('/')}{download_path(release.version, SUMS)}"
    assert bodies[release.name] == release.path.read_bytes()
    assert bodies[SUMS] == f"{release.sha256}  {release.name}\n".encode()
    _verify(feed.key, bodies[SUMS], bodies[SIGNATURE], f"ngterm v{release.version} SHA256SUMS")
    assert stand_in.downloaded() == [release.name, SUMS, SIGNATURE]
    assert [request.path for request in stand_in.requests] == ["/latest", "/latest"]


def test_the_mirror_cuts_resumes_and_refuses() -> None:
    mirror = web_engine_fixture.Mirror(faults=["refuse", "cut"])
    with serve(mirror.handler()) as server:
        engine = mirror.engine(server)
        with pytest.raises(urllib.error.HTTPError, match="503"):
            _get(engine.url)
        with pytest.raises(IncompleteRead) as cut:
            _get(engine.url)
        rest = _get(engine.url, Range=f"bytes={len(cut.value.partial)}-")
        assert _get(engine.url) == cut.value.partial + rest == mirror.archive
    assert mirror.ranges == [None, None, f"bytes={mirror.half}-", None]
    size, digest, key = engine.pins.split(":")
    assert (int(size), digest) == (len(mirror.archive), hashlib.sha256(mirror.archive).hexdigest())
    assert key == web_engine_fixture.KEY


def test_the_runtime_archive_is_zstd_of_a_tar() -> None:
    zstd = pytest.importorskip("compression.zstd", reason="the standard library has zstd from 3.14 on")
    with tarfile.open(fileobj=io.BytesIO(zstd.decompress(web_engine_fixture.archive()))) as archive:
        assert archive.extractfile("MANIFEST").read().startswith(b"key=conformance-engine\narch=")
        assert archive.getmember(web_engine_fixture.ENGINE).size == web_engine_fixture.ENGINE_SIZE
        assert archive.getmember("lib/gio/modules").isdir()


@pytest.fixture
def sleeper(tmp_path: Path):
    """A program at a path of its own, which runs until a signal, and its process."""
    if sys.platform == "win32":
        source, arguments = Path(os.environ["SystemRoot"]) / "System32" / "PING.EXE", ["-n", "120", "127.0.0.1"]
    else:
        source, arguments = Path(shutil.which("sleep")).resolve(), ["120"]
    # a multi-call binary picks its program by its name
    program = tmp_path / source.name
    shutil.copy2(source, program)
    if source.name not in ("sleep", "PING.EXE"):
        pytest.skip(f"sleep is {source.name}, a multi-call binary")
    process = subprocess.Popen([program, *arguments], stdout=subprocess.DEVNULL)
    try:
        yield program, process
    finally:
        process.kill()
        process.wait()


def test_a_process_is_found_by_its_program_and_adopted(sleeper) -> None:
    program, process = sleeper
    wait_until(lambda: running(program) == [process.pid])
    adopted = AdoptedProcess(process.pid, program)
    assert adopted.poll() is None and adopted.returncode is None and alive(process.pid)
    with pytest.raises(subprocess.TimeoutExpired):
        adopted.wait(0.01)
    adopted.send_signal(signal.SIGTERM)
    assert adopted.wait(10) == 0 == adopted.poll() == adopted.returncode
    # ended, though its parent has not reaped it yet
    assert not alive(process.pid) and running(program) == []
    adopted.kill()


# Waits for the app to quit, replaces the install and becomes the app again, as the update helper does. The pauses
# are the times when the install is not on disk, and when the helper's stage is gone but the app does not run yet.
HELPER = """
while kill -0 "$1" 2>/dev/null; do sleep 0.05; done
mv "$2" "$2.moved"; sleep 0.5; mv "$2.moved" "$2"; sleep 0.5
exec "$3" 120
"""


@pytest.fixture
def updating(tmp_path: Path, sleeper):
    """An instance of a release install that quits for Install Update, and its helper."""
    if not sys.platform.startswith("linux"):
        pytest.skip("the job ends the app on Windows")
    program = release_root(tmp_path) / "usr" / "bin" / "ngterm"
    program.parent.mkdir(parents=True)
    shutil.copy2(sleeper[0], program)
    app = subprocess.Popen([program, "120"])
    helper = subprocess.Popen(["/bin/sh", "-c", HELPER, "helper", str(app.pid), release_root(tmp_path), program])
    instance = Instance(
        process=app, root=tmp_path, state_dir=tmp_path, home=tmp_path, socket=tmp_path / "s", env={},
        log=tmp_path / "app.log", app_id=None, live_dir="",
    )
    try:
        yield instance, helper
    finally:
        for process in (app, helper):
            process.kill()
            process.wait()


def test_a_stop_ends_the_app_that_the_helper_opens_after_it(updating, sleeper) -> None:
    instance, helper = updating
    instance.process.terminate()
    instance.process.wait(10)

    assert RustAdapter(sleeper[0]).stop_helpers(instance) is None

    assert helper.wait(10) == -signal.SIGTERM
    assert sleeper[1].poll() is None, "a program outside the install was ended"


def test_the_reopened_app_is_adopted_from_the_install_the_helper_replaced(updating, sleeper, monkeypatch) -> None:
    instance, helper = updating
    adapter = RustAdapter(sleeper[0])
    monkeypatch.setattr(adapter, "_serving", lambda adopted, timeout: adopted)
    instance.process.terminate()
    instance.process.wait(10)
    wait_until(lambda: not release_root(instance.root).exists())

    assert adapter.adopt(instance, timeout=5).process.pid == helper.pid
