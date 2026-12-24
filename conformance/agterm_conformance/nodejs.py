"""Finds the Node.js that runs the extensions of the agents."""

import shutil
import subprocess


def node_program() -> str | None:
    """The real `node`, or None. A version manager's one is a shim that needs the home of the user."""
    node = shutil.which("node")
    if node is None:
        return None
    result = subprocess.run([node, "-p", "process.execPath"], capture_output=True, text=True, check=True)
    return result.stdout.strip()
