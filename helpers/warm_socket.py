"""Sequential, one-line-per-connection transport for the local MLX helpers."""
import json
import os
from pathlib import Path
import signal
import socket
import stat
import time


def _stop(signum, frame):
    raise SystemExit(0)


def _read_line(conn, timeout):
    # A peer trickling bytes must not be able to keep the GPU worker indefinitely.
    deadline = time.monotonic() + timeout
    data = bytearray()
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError
        conn.settimeout(remaining)
        chunk = conn.recv(65536)
        if not chunk:
            return None
        line, end, _ = chunk.partition(b"\n")
        data.extend(line)
        if end:
            return data


def serve(path, idle_timeout, handle):
    if idle_timeout <= 0:
        raise ValueError("--idle-timeout must be positive")
    path = Path(path)
    path.parent.mkdir(mode=0o700, exist_ok=True)
    parent = path.parent.lstat()
    if (not stat.S_ISDIR(parent.st_mode) or parent.st_uid != os.geteuid()
            or stat.S_IMODE(parent.st_mode) != 0o700):
        raise PermissionError("helper directory must be private (0700) and owner-owned")

    signal.signal(signal.SIGTERM, _stop)
    signal.signal(signal.SIGINT, _stop)
    with socket.socket(socket.AF_UNIX) as listener:
        # bind refuses existing entries (including symlinks). Only the Rust
        # launcher may remove a stale socket under the startup lock.
        previous = os.umask(0o177)
        try:
            listener.bind(str(path))
        finally:
            os.umask(previous)
        bound = path.lstat()
        try:
            os.chmod(path, 0o600)
            listener.listen()
            expires = time.monotonic() + idle_timeout
            while (remaining := expires - time.monotonic()) > 0:
                listener.settimeout(remaining)
                try:
                    conn, _ = listener.accept()
                except socket.timeout:
                    break
                with conn:
                    try:
                        line = _read_line(conn, min(5, remaining))
                        if line is None:
                            continue
                        try:
                            request = json.loads(line)
                            op = request.get("op")
                        except (ValueError, AttributeError, RecursionError):
                            request, op = {}, None
                        if op == "shutdown":
                            try:
                                conn.settimeout(5)
                                conn.sendall(b'{"ok":true}\n')
                            except OSError:
                                pass
                            return
                        response = handle(request)
                        if op == "ping":
                            response = dict(response, pid=os.getpid(), idle_timeout=idle_timeout)
                        expires = time.monotonic() + idle_timeout
                        conn.settimeout(5)
                        conn.sendall((json.dumps(response) + "\n").encode())
                    except OSError:
                        # A timed-out or disconnected client owns only this connection.
                        continue
        finally:
            try:
                if os.path.samestat(bound, path.lstat()):
                    path.unlink()
            except FileNotFoundError:
                pass
