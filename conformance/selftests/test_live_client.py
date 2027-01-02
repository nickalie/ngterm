import os
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest
from agterm_conformance import llvm_profiles
from agterm_conformance.live_client import GONE_GUARD, WINDOWS_GONE_GUARD, leading_client, print_output
from agterm_conformance.piped_process import PipedProcess
from agterm_conformance.wait import wait_until
from agterm_conformance.pty_process import PtyProcess


def _script(tmp_path: Path, body: str) -> Path:
    path = tmp_path / "ngterm-session"
    path.write_text("#!/bin/sh\n" + body)
    path.chmod(0o755)
    return path


def _printed(process: PtyProcess | PipedProcess, text: str) -> None:
    wait_until(lambda: text in process.output() or process.process.poll() is not None, timeout=5)
    assert text in process.output(), process.output()


@pytest.fixture
def instance(tmp_path: Path) -> SimpleNamespace:
    return SimpleNamespace(live_dir=str(tmp_path / "ngterm-live-x"), home=tmp_path / "home", env={})


def test_leading_client_attaches_under_the_attach_contract_claiming_the_lead(
    tmp_path: Path, instance: SimpleNamespace
) -> None:
    fake = _script(
        tmp_path,
        'printf "%s|" "$@"; echo\n'
        'echo "env $NGTERM_LIVE_DIR $NGTERM_LIVE_MANAGED_CLAIM $NGTERM_LIVE_NO_DETACH_KEY '
        '[${NGTERM_LIVE_SESSION-unset}] [${NGTERM_LIVE_SESSION_PREFIX-unset}]"\n'
        'echo "nonce ${#NGTERM_LIVE_MANAGED} home $HOME"\n'
        "exec cat\n",
    )
    endpoint = {"executable": str(fake), "socketDirectory": instance.live_dir}
    with leading_client(instance, endpoint, "ngterm-abc") as client:
        _printed(client, f"attach|ngterm-abc|/bin/sh|-c|{GONE_GUARD}|")
        _printed(client, f"env {instance.live_dir} 1 1 [] []")
        _printed(client, f"nonce 32 home {instance.home}")


def test_a_reconnecting_client_names_its_nonce_and_the_dropped_attach_without_the_claim(
    tmp_path: Path, instance: SimpleNamespace
) -> None:
    fake = _script(
        tmp_path,
        'echo "lead $NGTERM_LIVE_MANAGED [$NGTERM_LIVE_MANAGED_CLAIM] [$NGTERM_LIVE_MANAGED_RECLAIM]"\n'
        "exec cat\n",
    )
    endpoint = {"executable": str(fake), "socketDirectory": instance.live_dir}
    with leading_client(instance, endpoint, "ngterm-abc", nonce="n2", claim=False, reclaim="n1") as client:
        _printed(client, "lead n2 [] [n1]")
    with leading_client(instance, endpoint, "ngterm-abc", nonce="n3") as client:
        _printed(client, "lead n3 [1] []")


def test_a_client_with_the_detach_key_attaches_without_the_variable_that_turns_it_off(
    tmp_path: Path, instance: SimpleNamespace
) -> None:
    fake = _script(tmp_path, 'echo "detach [${NGTERM_LIVE_NO_DETACH_KEY-unset}]"\nexec cat\n')
    endpoint = {"executable": str(fake), "socketDirectory": instance.live_dir}
    with leading_client(instance, endpoint, "x-abc", detach_key=True) as client:
        _printed(client, "detach []")


@pytest.mark.parametrize("pool", ["conformance", "headless"])
def test_leading_client_writes_its_profile_into_the_instances_pool(
    tmp_path: Path, instance: SimpleNamespace, monkeypatch: pytest.MonkeyPatch, pool: str
) -> None:
    monkeypatch.setenv("CONFORMANCE_COVERAGE_DIR", str(tmp_path / "profiles"))
    (llvm_profiles.apply_headless if pool == "headless" else llvm_profiles.apply)(instance.env)
    fake = _script(tmp_path, 'echo "profile $LLVM_PROFILE_FILE"\nexec cat\n')
    endpoint = {"executable": str(fake), "socketDirectory": instance.live_dir}
    with leading_client(instance, endpoint, "ngterm-abc") as client:
        _printed(client, f"/{pool}-%4m.profraw")


def test_leading_client_refuses_another_instances_namespace(instance: SimpleNamespace) -> None:
    with pytest.raises(ValueError, match="not this instance's"):
        leading_client(
            instance, {"executable": "/bin/true", "socketDirectory": "/tmp/ngterm-live-other"}, "ngterm-abc"
        )


def test_leading_client_refuses_a_relative_executable(instance: SimpleNamespace) -> None:
    with pytest.raises(ValueError, match="not absolute"):
        leading_client(instance, {"executable": "ngterm-session", "socketDirectory": instance.live_dir}, "ngterm-abc")


def test_piped_process_echoes_its_input_and_exits_on_its_own_when_stopped() -> None:
    process = PipedProcess(["cat"], {"PATH": os.environ["PATH"]})
    process.send(b"hello pipe\n")
    _printed(process, "hello pipe")
    process.stop()
    assert process.process.returncode == 0


def test_leading_client_on_windows_attaches_on_pipes_without_the_instances_app_variables(
    tmp_path: Path, instance: SimpleNamespace, monkeypatch: pytest.MonkeyPatch
) -> None:
    fake = _script(
        tmp_path,
        'printf "%s|" "$@"; echo\n'
        'echo "env [${NGTERM_SOCKET-unset}] [$KEPT] $NGTERM_LIVE_DIR $NGTERM_LIVE_MANAGED_CLAIM"\n'
        "exec cat\n",
    )
    instance.env = {"NGTERM_SOCKET": "/tmp/the-apps-socket", "KEPT": "kept", "PATH": "/nowhere"}
    endpoint = {"executable": str(fake), "socketDirectory": instance.live_dir}
    monkeypatch.setattr(sys, "platform", "win32")
    with leading_client(instance, endpoint, "ngterm-abc") as client:
        assert isinstance(client, PipedProcess)
        _printed(client, "attach|ngterm-abc|" + "|".join(WINDOWS_GONE_GUARD) + "|")
        _printed(client, f"env [unset] [kept] {instance.live_dir} 1")
    assert client.process.returncode == 0


def test_print_output_gives_the_data_to_the_sessions_print_in_the_instances_namespace(
    tmp_path: Path, instance: SimpleNamespace
) -> None:
    fake = _script(
        tmp_path,
        'dir=$(dirname "$0")\n'
        'echo "$* $NGTERM_LIVE_DIR [${NGTERM_LIVE_SESSION-unset}] [${NGTERM_LIVE_SESSION_PREFIX-unset}]" > "$dir/line"\n'
        'cat > "$dir/data"\n',
    )
    endpoint = {"executable": str(fake), "socketDirectory": instance.live_dir}
    print_output(instance, endpoint, "ngterm-abc", b"\x1b_Ga=d\x1b\\\r\n")
    assert (tmp_path / "line").read_text() == f"print ngterm-abc {instance.live_dir} [] []\n"
    assert (tmp_path / "data").read_bytes() == b"\x1b_Ga=d\x1b\\\r\n"


def test_print_output_raises_what_the_print_complains_about(tmp_path: Path, instance: SimpleNamespace) -> None:
    fake = _script(tmp_path, "cat > /dev/null; echo 'no live session' >&2; exit 1\n")
    endpoint = {"executable": str(fake), "socketDirectory": instance.live_dir}
    with pytest.raises(RuntimeError, match="exited 1: no live session"):
        print_output(instance, endpoint, "ngterm-abc", b"text")
