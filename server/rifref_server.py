#!/usr/bin/env python3
"""rifref-server: serves the RifRef web build and stores boards that several people share.

Standard library only (Python 3.8+). Boards live in DATA_DIR, one file per board:

    <id>.rifref       the board, exactly as the app saved it
    <id>.json         {"name": ..., "rev": n, "modified": "2026-12-21T01:30:00Z"}
    <id>.rifref.prev  the version before the last save (one step of undo for accidents)

API (all under /api/boards):
    GET    /api/boards                  [{id, name, modifiedTime, size, rev}], newest first
    GET    /api/boards/<id>             board bytes; headers X-Rev, X-Name (URL-encoded)
    GET    /api/boards/<id>/rev?client= {"rev": n, "viewers": k}: polled every few seconds by
                                        each open copy; k = other clients seen lately
    POST   /api/boards?name=<name>      create; body = board bytes -> {id, name, rev}
    PUT    /api/boards/<id>?name=<name> overwrite; with If-Match: <rev> it is refused with
                                        409 if someone saved since that revision

Pictures and files of boards saved by the app are stored once, by content, and boards refer
to them as "@<key>" (key = <16 hex digit hash>-<length in hex>):
    POST   /api/assets/missing          body ["key", ...] -> the keys not stored yet
    PUT    /api/assets/<key>            store bytes (the length must match the key)
    GET    /api/assets/<key>            the bytes; cached by browsers for good (never change)
They live in DATA_DIR/assets/ and are kept even when no board uses them any more.

The page carries the build it is (<meta name="rifref-build">), and saves send it back as
X-RifRef-Build: a save from an older build is refused (426), so a page left open from before
an update can't drop what it doesn't know about. The page and its unversioned files are
served "no-cache" (always checked for a newer copy); trunk's hashed files are immutable.

Settings (env): RIFREF_BIND (127.0.0.1:8081), RIFREF_DIST (dist), RIFREF_DATA (data),
RIFREF_MAX_MB (512).
"""

import hashlib
import json
import mimetypes
import os
import re
import secrets
import threading
import time
from http import HTTPStatus
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, quote, unquote, urlsplit

BIND = os.environ.get("RIFREF_BIND", "127.0.0.1:8081")
DIST = os.path.abspath(os.environ.get("RIFREF_DIST", "dist"))
DATA = os.path.abspath(os.environ.get("RIFREF_DATA", "data"))
MAX_BYTES = int(os.environ.get("RIFREF_MAX_MB", "512")) * 1024 * 1024

mimetypes.add_type("application/wasm", ".wasm")
mimetypes.add_type("text/javascript", ".js")

# trunk's output names carry a content hash: those files never change.
HASHED_FILE = re.compile(r"-[0-9a-f]{16}(_bg)?\.(js|wasm)$")
_build = {"stat": None, "id": ""}


def current_build():
    """An id for the web build in DIST (changes whenever index.html does)."""
    path = os.path.join(DIST, "index.html")
    try:
        st = os.stat(path)
    except OSError:
        return ""
    stat = (st.st_mtime_ns, st.st_size)
    if _build["stat"] != stat:
        with open(path, "rb") as f:
            _build["id"] = hashlib.sha256(f.read()).hexdigest()[:16]
        _build["stat"] = stat
    return _build["id"]


# One lock for all writes: saves are rare, and it keeps the revision check atomic.
LOCK = threading.Lock()

# Who has which board open: board id -> {client id: last poll time}.
PRESENCE = {}
PRESENCE_SECS = 12


def touch_presence(board_id, client):
    """Record `client` polling `board_id`; return how many *other* clients are there."""
    now = time.monotonic()
    with LOCK:
        seen = PRESENCE.setdefault(board_id, {})
        if client:
            seen[client[:64]] = now
        for c in [c for c, t in seen.items() if now - t > PRESENCE_SECS]:
            del seen[c]
        return len([c for c in seen if c != client])


def now_iso():
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())


def assets_dir():
    return os.path.join(DATA, "assets")


def valid_key(key):
    """<hash hex>-<length hex>, as the app makes them."""
    parts = key.split("-")
    return (
        len(parts) == 2
        and 0 < len(parts[0]) <= 16
        and 0 < len(parts[1]) <= 12
        and all(c in "0123456789abcdef" for c in parts[0] + parts[1])
    )


def valid_id(board_id):
    return 0 < len(board_id) <= 64 and all(c.isalnum() or c in "-_" for c in board_id)


def paths(board_id):
    base = os.path.join(DATA, board_id)
    return base + ".rifref", base + ".json"


def read_meta(board_id):
    try:
        with open(paths(board_id)[1], encoding="utf-8") as f:
            return json.load(f)
    except FileNotFoundError:
        return None


def write_atomic(path, data):
    tmp = path + ".tmp"
    with open(tmp, "wb") as f:
        f.write(data)
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)


def clean_name(name):
    name = (name or "").strip().replace("/", "-").replace("\\", "-")[:200]
    return name or "board.rifref"


class Handler(SimpleHTTPRequestHandler):
    server_version = "rifref-server"

    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=DIST, **kwargs)

    def log_message(self, fmt, *args):
        # Static files are noisy; log API calls and errors only.
        if "/api/" in self.path or (args and str(args[1])[:1] in "45"):
            super().log_message(fmt, *args)

    # ------------------------------------------------------------ helpers

    def end_headers(self):
        # Static files (the API sets its own): hashed ones forever, the rest revalidated.
        if not self.path.startswith("/api/") and not getattr(self, "_cache_set", False):
            path = urlsplit(self.path).path
            if HASHED_FILE.search(path):
                self.send_header("Cache-Control", "public, max-age=31536000, immutable")
            else:
                self.send_header("Cache-Control", "no-cache")
        super().end_headers()

    def send_page(self):
        """index.html, marked with the build it is."""
        try:
            with open(os.path.join(DIST, "index.html"), "rb") as f:
                page = f.read()
        except OSError:
            return self.send_text(HTTPStatus.NOT_FOUND, "the web build is missing")
        tag = ('<meta name="rifref-build" content="%s">' % current_build()).encode()
        page = page.replace(b"<head>", b"<head>" + tag, 1)
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(page)))
        self.end_headers()
        self.wfile.write(page)

    def outdated(self):
        """Refuse a save from a page older than the current build (True when refused)."""
        build = current_build()
        if build and self.headers.get("X-RifRef-Build", "") != build:
            self.send_text(
                HTTPStatus.UPGRADE_REQUIRED,
                "this page is out of date: reload it to keep saving (changes since your last save are not kept)",
            )
            return True
        return False

    def send_json(self, value, status=HTTPStatus.OK):
        body = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def send_text(self, status, text):
        body = text.encode()
        self.send_response(status)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def api_route(self):
        """(board_id or None, sub or None, query) for /api/boards..., else None."""
        url = urlsplit(self.path)
        parts = [unquote(p) for p in url.path.split("/") if p]
        if parts[:2] != ["api", "boards"] or len(parts) > 4:
            return None
        board_id = parts[2] if len(parts) > 2 else None
        sub = parts[3] if len(parts) > 3 else None
        return board_id, sub, parse_qs(url.query)

    def asset_route(self):
        """(key or None) for /api/assets/<key>, "missing" for the check, else False."""
        parts = [unquote(p) for p in urlsplit(self.path).path.split("/") if p]
        if parts[:2] != ["api", "assets"] or len(parts) != 3:
            return False
        return parts[2]

    def raw_body(self, limit):
        length = int(self.headers.get("Content-Length") or 0)
        if length > limit:
            self.send_text(HTTPStatus.REQUEST_ENTITY_TOO_LARGE, "too large")
            return None
        return self.rfile.read(length)

    def read_body(self):
        length = int(self.headers.get("Content-Length") or 0)
        if length <= 0:
            self.send_text(HTTPStatus.BAD_REQUEST, "empty board")
            return None
        if length > MAX_BYTES:
            self.send_text(HTTPStatus.REQUEST_ENTITY_TOO_LARGE, "board is too large")
            return None
        data = self.rfile.read(length)
        try:
            json.loads(data)
        except ValueError:
            self.send_text(HTTPStatus.BAD_REQUEST, "not a RifRef board")
            return None
        return data

    # -------------------------------------------------------------- verbs

    def do_GET(self):
        key = self.asset_route()
        if key is not False:
            path = os.path.join(assets_dir(), key)
            if not valid_key(key) or not os.path.exists(path):
                return self.send_text(HTTPStatus.NOT_FOUND, "no such asset")
            with open(path, "rb") as f:
                data = f.read()
            self.send_response(HTTPStatus.OK)
            self.send_header("Content-Type", "application/octet-stream")
            # The key is the content, so it never changes.
            self.send_header("Cache-Control", "public, max-age=31536000, immutable")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        route = self.api_route()
        if route is None:
            if self.path.startswith("/api/"):
                return self.send_text(HTTPStatus.NOT_FOUND, "not found")
            if urlsplit(self.path).path in ("/", "/index.html"):
                return self.send_page()
            return super().do_GET()
        board_id, sub, query = route
        if board_id is None:
            return self.send_json(self.list_boards())
        if not valid_id(board_id):
            return self.send_text(HTTPStatus.NOT_FOUND, "no such board")
        meta = read_meta(board_id)
        if meta is None:
            return self.send_text(HTTPStatus.NOT_FOUND, "no such board")
        if sub == "rev":
            viewers = touch_presence(board_id, query.get("client", [""])[0])
            return self.send_json({"rev": meta["rev"], "viewers": viewers})
        if sub is not None:
            return self.send_text(HTTPStatus.NOT_FOUND, "not found")
        with LOCK:
            meta = read_meta(board_id)
            with open(paths(board_id)[0], "rb") as f:
                data = f.read()
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Rev", str(meta["rev"]))
        self.send_header("X-Name", quote(meta["name"]))
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        if self.asset_route() == "missing":
            body = self.raw_body(4 * 1024 * 1024)
            if body is None:
                return
            try:
                keys = [k for k in json.loads(body) if isinstance(k, str)]
            except ValueError:
                return self.send_text(HTTPStatus.BAD_REQUEST, "expected a list of keys")
            missing = [k for k in keys if not (valid_key(k) and os.path.exists(os.path.join(assets_dir(), k)))]
            return self.send_json(missing)
        route = self.api_route()
        if route is None or route[0] is not None:
            return self.send_text(HTTPStatus.NOT_FOUND, "not found")
        data = self.read_body()
        if data is None or self.outdated():
            return
        name = clean_name(route[2].get("name", [""])[0])
        with LOCK:
            board_id = secrets.token_hex(8)
            board_path, meta_path = paths(board_id)
            meta = {"name": name, "rev": 1, "modified": now_iso()}
            write_atomic(board_path, data)
            write_atomic(meta_path, json.dumps(meta).encode())
        self.log_message("created %s (%s, %d bytes)", board_id, name, len(data))
        self.send_json({"id": board_id, "name": name, "rev": 1}, HTTPStatus.CREATED)

    def do_PUT(self):
        key = self.asset_route()
        if key is not False:
            if not valid_key(key):
                return self.send_text(HTTPStatus.BAD_REQUEST, "bad asset key")
            data = self.raw_body(MAX_BYTES)
            if data is None:
                return
            if len(data) != int(key.split("-")[1], 16):
                return self.send_text(HTTPStatus.BAD_REQUEST, "size doesn't match the key")
            path = os.path.join(assets_dir(), key)
            if not os.path.exists(path):
                write_atomic(path, data)
                self.log_message("stored asset %s (%d bytes)", key, len(data))
            return self.send_json({"key": key})
        route = self.api_route()
        if route is None or route[0] is None or route[1] is not None or not valid_id(route[0]):
            return self.send_text(HTTPStatus.NOT_FOUND, "not found")
        board_id, _, query = route
        data = self.read_body()
        if data is None or self.outdated():
            return
        if_match = self.headers.get("If-Match")
        with LOCK:
            meta = read_meta(board_id)
            if meta is None:
                return self.send_text(HTTPStatus.NOT_FOUND, "no such board (deleted?)")
            if if_match is not None and if_match.strip() != str(meta["rev"]):
                return self.send_text(HTTPStatus.CONFLICT, "someone else saved this board")
            board_path, meta_path = paths(board_id)
            if os.path.exists(board_path):
                os.replace(board_path, board_path + ".prev")
            name = clean_name(query.get("name", [meta["name"]])[0])
            meta = {"name": name, "rev": meta["rev"] + 1, "modified": now_iso()}
            write_atomic(board_path, data)
            write_atomic(meta_path, json.dumps(meta).encode())
        self.send_json({"id": board_id, "name": name, "rev": meta["rev"]})

    def list_boards(self):
        out = []
        for entry in os.listdir(DATA):
            if not entry.endswith(".json"):
                continue
            board_id = entry[: -len(".json")]
            meta = read_meta(board_id)
            board_path = paths(board_id)[0]
            if meta is None or not os.path.exists(board_path):
                continue
            out.append(
                {
                    "id": board_id,
                    "name": meta["name"],
                    "modifiedTime": meta["modified"],
                    "size": str(os.path.getsize(board_path)),
                    "rev": meta["rev"],
                }
            )
        out.sort(key=lambda b: b["modifiedTime"], reverse=True)
        return out


def main():
    os.makedirs(assets_dir(), exist_ok=True)
    host, port = BIND.rsplit(":", 1)
    server = ThreadingHTTPServer((host, int(port)), Handler)
    print(f"rifref-server on http://{BIND}  web app: {DIST}  boards: {DATA}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
