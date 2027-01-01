from pathlib import Path

import fake_helpers
import pytest
from agterm_conformance.impls.base import StopError
from upstream_adapter import UpstreamVocabularyAdapter


def test_helpers_left_running_are_named_and_ended(
    roots: list[Path], fake_bin: Path, fake_compositor_bin: Path, fake_session_bus_bin: Path
) -> None:
    adapter = UpstreamVocabularyAdapter(fake_bin)
    instance = adapter.launch()
    try:
        assert instance.compositor is not None and instance.session_bus is not None
        assert fake_helpers.end_left(fake_compositor_bin) == [f"fake-weston {instance.compositor.pid}"]
        assert fake_helpers.end_left(fake_session_bus_bin) == [f"dbus-daemon {instance.session_bus.pid}"]
        assert instance.compositor.wait(timeout=10) == -9 and instance.session_bus.wait(timeout=10) == -9
    finally:
        with pytest.raises(StopError, match="had already exited with -9"):
            adapter.stop(instance)


def test_stopped_helpers_are_not_left(
    roots: list[Path], fake_bin: Path, fake_compositor_bin: Path, fake_session_bus_bin: Path
) -> None:
    adapter = UpstreamVocabularyAdapter(fake_bin)
    adapter.stop(adapter.launch())
    assert fake_compositor_bin.with_name("started").exists() and fake_session_bus_bin.with_name("started").exists()
    assert fake_helpers.end_left(fake_compositor_bin) == [] and fake_helpers.end_left(fake_session_bus_bin) == []
