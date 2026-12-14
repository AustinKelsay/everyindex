"""Shared safeguards and the subset of Query log filters supported by known-item replay."""
from contextlib import closing, contextmanager
import json
import os
from pathlib import Path
import sqlite3
import tempfile

REPO = os.path.realpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))

MEDIA_FIELDS = ("kinds", "formats", "has_audio", "min_width", "min_height", "place",
                "created_after_ns", "created_before_ns")


def eval_env():
    """Keep evaluation traffic off the Tailnet and out of the Owner's Query log."""
    return {**os.environ, "EIDX_LOCAL_ONLY": "1", "EIDX_QUERY_LOG": "0"}


@contextmanager
def readonly_catalog(path):
    """Match Catalog::open_readonly. A closed WAL snapshot needs no writable sidecars."""
    path = Path(path).resolve(strict=True)

    def idle_snapshot():
        if any(os.path.exists(str(path) + suffix) for suffix in ("-wal", "-shm", "-journal")):
            return None
        stat = path.stat()
        return stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns

    snapshot = idle_snapshot()
    uri = path.as_uri() + "?mode=ro"
    if snapshot is not None:
        uri += "&immutable=1"
    with closing(sqlite3.connect(uri, uri=True)) as db:
        db.execute("BEGIN")
        yield db
    if snapshot is not None and snapshot != idle_snapshot():
        raise SystemExit("Catalog changed during read. Retry with a stable snapshot.")


def private_main(main):
    """Keep paths and private values in exceptions out of command-line diagnostics."""
    try:
        main()
    except (OSError, sqlite3.Error, ValueError, KeyError, TypeError, RuntimeError) as err:
        raise SystemExit("Evaluation failed (%s). Check the inputs and local tools." % type(err).__name__) from None


def replay_filters(recorded):
    """Exclude empty defaults, evaluator settings and any peer or other tool arguments."""
    recorded = recorded or {}
    filters = {}
    for field in ("source", "source_kinds"):
        if recorded.get(field):
            filters[field] = recorded[field]
    for field in ("from", "with"):
        value = recorded.get(field)
        if isinstance(value, str) and value.strip():
            filters[field] = value
    media = recorded.get("media") or {}
    media = {k: media[k] for k in MEDIA_FIELDS if media.get(k) not in (None, [], "")}
    if media:
        filters["media"] = media
    if recorded.get("decisions"):
        filters["decisions"] = recorded["decisions"]
    return filters


def inside(path, root):
    """True when `path` is `root` or under it. Each existing ancestor is compared by identity
    (`samefile`), so differently cased spellings on a case-insensitive filesystem still match."""
    p = os.path.abspath(path)
    while True:
        if os.path.exists(p) and os.path.samefile(p, root):
            return True
        parent = os.path.dirname(p)
        if parent == p:
            return False
        p = parent


def private_output(path):
    path = os.path.realpath(os.path.expanduser(path))
    if inside(path, REPO):
        raise SystemExit("--out must be outside the git repo (private evaluation data)")
    return path


def write_private(path, data, indent=None):
    """Replace even a pre-existing loose file without exposing or truncating its other links."""
    parent = os.path.dirname(path)
    os.makedirs(parent, mode=0o700, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=parent)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            os.fchmod(f.fileno(), 0o600)
            json.dump(data, f, indent=indent)
        os.replace(tmp, path)
    except BaseException:
        os.unlink(tmp)
        raise
