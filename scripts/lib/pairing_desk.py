"""The machine's side of a pairing in the Android end-to-end tests (scripts/test-android-e2e.sh): an unprivileged `sshd`
on 127.0.0.1 with no forced command, whose keys file `ngtermctl phone` edits, and a desk where a test asks for a code.
A test also leaves the scripts there that it runs on the machine.

Usage: pairing_desk.py DIRECTORY SSHD NGTERMCTL NAME=VALUE...
  DIRECTORY    what NGTERM_SSH_FIXTURE names: the keys file, the host key and sshd's config are in it
  NAME=VALUE   the environment of each login and of `ngtermctl`

It writes the ports of sshd, of the desk and of the scripts to DIRECTORY/ports and runs until it gets TERM. Each
connection to the desk is one pairing: the desk sends the code, the test sends the six digits that the phone shows, and
the desk confirms the phone if the machine shows the same ones. The desk then sends what `ngtermctl` said. Each
connection to the port of the scripts is one file: the test sends a line with its name and its size in bytes, then its
text. It gets "ok" when the file is in the HOME of the environment."""

import os
import pty
import re
import select
import signal
import socket
import subprocess
import sys
import threading
import time

WAIT = 60.0


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def start_sshd(directory, sshd, environment, port):
    key = os.path.join(directory, "host_ed25519")
    if not os.path.exists(key):
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "ngterm-e2e-pair", "-f", key], check=True)
    keys = os.path.join(directory, ".ssh", "authorized_keys")
    os.makedirs(os.path.dirname(keys), mode=0o700, exist_ok=True)
    words = " ".join(f'"{name}={value}"' for name, value in environment.items())
    config = [
        "ListenAddress 127.0.0.1", f"Port {port}", f'HostKey "{key}"', f'PidFile "{directory}/sshd.pid"',
        f'AuthorizedKeysFile "{keys.replace("%", "%%")}"', "AuthenticationMethods publickey",
        "PasswordAuthentication no", "KbdInteractiveAuthentication no", "StrictModes no", "PermitUserRC no",
        "AllowTcpForwarding no", "AllowAgentForwarding no", "X11Forwarding no", "PrintMotd no", "LogLevel VERBOSE",
        f"SetEnv {words}",
    ]
    if subprocess.run([sshd, "-G", "-f", "/dev/null", "-o", "PerSourcePenalties=no"], capture_output=True).returncode == 0:
        config.append("PerSourcePenalties no")
    path = os.path.join(directory, "sshd_config")
    with open(path, "w") as file:
        file.write("\n".join(config) + "\n")
    clean = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin"}
    server = subprocess.Popen(
        [sshd, "-D", "-f", path, "-E", os.path.join(directory, "sshd.log")], env=clean, stdin=subprocess.DEVNULL
    )
    end = time.monotonic() + WAIT
    while server.poll() is None and time.monotonic() < end:
        with socket.socket() as probe:
            probe.settimeout(2)
            if probe.connect_ex(("127.0.0.1", port)) == 0 and probe.recv(4) == b"SSH-":
                return server
        time.sleep(0.1)
    server.kill()
    return None


class Terminal:
    """`ngtermctl phone pair` on a terminal of its own, which it needs."""

    def __init__(self, argv, environment):
        self.screen = ""
        self.master, slave = pty.openpty()
        self.process = subprocess.Popen(argv, env=environment, stdin=slave, stdout=slave, stderr=slave)
        os.close(slave)

    def shows(self, pattern):
        end = time.monotonic() + WAIT
        while not (found := re.search(pattern, self.screen)):
            ready, _, _ = select.select([self.master], [], [], max(0.0, end - time.monotonic()))
            try:
                more = os.read(self.master, 65536) if ready else b""
            except OSError:
                more = b""
            if not more:
                raise RuntimeError(f"ngtermctl never showed {pattern}")
            # a read can end inside a line, and between its \r and its \n
            self.screen = (self.screen + more.decode(errors="replace")).replace("\r\n", "\n")
        return found

    def close(self):
        if self.process.poll() is None:
            self.process.terminate()
        self.process.wait()
        os.close(self.master)


def pair(connection, argv, environment):
    terminal = Terminal(argv, environment)
    try:
        lines = connection.makefile("rw")
        lines.write(terminal.shows(r"(?m)^(ngterm://\S+)\n")[1] + "\n")
        lines.flush()
        shown = re.sub(r"\D", "", lines.readline())
        first, last = terminal.shows(r"the phone shows (\d{3}) (\d{3})\.").groups()
        terminal.shows(r"Add it\?.*:\n")
        os.write(terminal.master, b"y\n" if shown == first + last else b"n\n")
        lines.write(terminal.shows(r"(?m)^((?:added|declined|no answer).*)\n")[1] + "\n")
        lines.flush()
    finally:
        terminal.close()


def take_scripts(server, home):
    while True:
        connection, _ = server.accept()
        with connection, connection.makefile("rb") as sent:
            connection.settimeout(WAIT)
            try:
                # `adb reverse` closes both directions when one side ends its own, so the size tells the end
                name, size = sent.readline().decode().split()
                text = sent.read(int(size))
                if len(text) != int(size):
                    raise ValueError(f"{name} ended after {len(text)} of {size} bytes")
                path = os.path.join(home, os.path.basename(name))
                # a shell that still reads the file of an earlier test keeps it
                with open(f"{path}.new", "wb") as file:
                    file.write(text)
                os.replace(f"{path}.new", path)
                connection.sendall(b"ok\n")
            except (OSError, ValueError) as error:
                print(f"no script: {error}", file=sys.stderr, flush=True)


def main():
    directory, sshd, ctl, *assignments = sys.argv[1:]
    environment = dict(word.split("=", 1) for word in assignments)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    server = None
    for _ in range(3):
        port = free_port()
        if server := start_sshd(directory, sshd, environment, port):
            break
    if server is None:
        sys.exit(f"the pairing sshd never answered: {directory}/sshd.log")
    argv = [ctl, "phone", "pair", "--show-code", "--address", "127.0.0.1", "--port", str(port), "--sshd", sshd,
            "--sshd-config", os.path.join(directory, "sshd_config")]
    try:
        with socket.create_server(("127.0.0.1", 0)) as desk, socket.create_server(("127.0.0.1", 0)) as scripts:
            threading.Thread(target=take_scripts, args=(scripts, environment["HOME"]), daemon=True).start()
            partial = os.path.join(directory, "ports.new")
            with open(partial, "w") as file:
                file.write(f"{port} {desk.getsockname()[1]} {scripts.getsockname()[1]}\n")
            os.replace(partial, os.path.join(directory, "ports"))
            while True:
                connection, _ = desk.accept()
                with connection:
                    connection.settimeout(WAIT * 3)
                    try:
                        pair(connection, argv, environment)
                    except (OSError, RuntimeError) as error:
                        print(f"pairing failed: {error}", file=sys.stderr, flush=True)
    finally:
        server.terminate()
        server.wait()


if __name__ == "__main__":
    main()
