"""Minisign keys and prehashed signatures, as the Rust build's updater verifies them (`minisign-verify`): the fixture
releases are signed here, since no runner image brings the minisign CLI."""

from __future__ import annotations

import base64
import hashlib
import os

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey


def _line(data: bytes) -> str:
    return base64.b64encode(data).decode("ascii")


class SigningKey:
    """A fresh key pair. `public` is the text of its `minisign.pub`."""

    def __init__(self) -> None:
        self._key = Ed25519PrivateKey.generate()
        self._id = os.urandom(8)
        self.public = (
            "untrusted comment: conformance fixture key\n"
            + _line(b"Ed" + self._id + self._key.public_key().public_bytes_raw())
            + "\n"
        )

    def sign(self, data: bytes, trusted_comment: str) -> bytes:
        """The `.minisig` file of `data`: the signature of its BLAKE2b hash, and one over that and the comment."""
        signature = self._key.sign(hashlib.blake2b(data).digest())
        whole = self._key.sign(signature + trusted_comment.encode())
        return (
            "untrusted comment: conformance fixture signature\n"
            f"{_line(b'ED' + self._id + signature)}\n"
            f"trusted comment: {trusted_comment}\n"
            f"{_line(whole)}\n"
        ).encode()
