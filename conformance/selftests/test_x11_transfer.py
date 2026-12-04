"""The file list a test's clipboard owner and drag source offer (agterm_conformance/x11_transfer.py)."""

from pathlib import Path

from agterm_conformance.x11_transfer import uri_list


def test_a_uri_list_names_each_path_as_a_percent_encoded_file_uri_ended_by_crlf():
    paths = [Path("/tmp/a b.txt"), Path("/tmp/pics")]
    assert uri_list(paths) == b"file:///tmp/a%20b.txt\r\nfile:///tmp/pics\r\n"
