#!/usr/bin/env python3
"""Local loopback HTTP/1.1 static server with HTTP 206 Range streaming for Red Alert Web."""

from __future__ import annotations

from functools import partial
import errno
import http.server
import os
from pathlib import Path
import re
import socketserver
import sys

from console import use_utf8_output

DIST = Path(__file__).resolve().parents[1] / "dist"
DEFAULT_PORT = 18770
RANGE_RE = re.compile(r"^bytes=(\d*)-(\d*)$")


def parse_byte_range(header: str, file_size: int) -> tuple[int, int] | None:
    """Parses a single HTTP Range header into inclusive (start, end) byte indices."""
    match = RANGE_RE.match(header.strip())
    if not match or file_size <= 0:
        return None
    start_s, end_s = match.groups()
    if not start_s and not end_s:
        return None
    if not start_s:
        suffix = int(end_s)
        if suffix <= 0:
            return None
        start = max(0, file_size - suffix)
        end = file_size - 1
    else:
        start = int(start_s)
        end = int(end_s) if end_s else file_size - 1
        if start >= file_size:
            return None
        end = min(end, file_size - 1)
    if start > end:
        return None
    return (start, end)


class RangeHTTPRequestHandler(http.server.SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    extensions_map = {
        **http.server.SimpleHTTPRequestHandler.extensions_map,
        ".wasm": "application/wasm",
        ".js": "application/javascript",
        ".mjs": "application/javascript",
        ".json": "application/json",
        ".opus": "audio/ogg; codecs=opus",
        ".ogg": "audio/ogg",
        ".webm": "video/webm",
        ".mp3": "audio/mpeg",
        ".wav": "audio/wav",
        ".png": "image/png",
        ".svg": "image/svg+xml",
        ".zst": "application/zstd",
    }

    def __init__(self, *args, **kwargs):
        self._byte_range: tuple[int, int] | None = None
        super().__init__(*args, **kwargs)

    def log_message(self, format: str, *args) -> None:
        pass

    def end_headers(self) -> None:
        self.send_header("X-Application", "red-alert-web")
        self.send_header("Accept-Ranges", "bytes")
        if self.path.startswith("/cas/"):
            self.send_header("Cache-Control", "public, max-age=31536000, immutable")
        else:
            self.send_header("Cache-Control", "no-store, must-revalidate")
        super().end_headers()

    def send_head(self):
        self._byte_range = None
        range_header = self.headers.get("Range")
        if not range_header:
            return super().send_head()

        path = self.translate_path(self.path)
        if os.path.isdir(path) or not os.path.isfile(path):
            return super().send_head()

        try:
            f = open(path, "rb")
        except OSError:
            self.send_error(404, "File not found")
            return None

        try:
            fs = os.fstat(f.fileno())
            file_size = fs.st_size
            parsed = parse_byte_range(range_header, file_size)
            if parsed is None:
                f.close()
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{file_size}")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return None

            start, end = parsed
            length = end - start + 1
            self._byte_range = (start, end)
            f.seek(start)

            self.send_response(206)
            self.send_header("Content-Type", self.guess_type(path))
            self.send_header("Content-Range", f"bytes {start}-{end}/{file_size}")
            self.send_header("Content-Length", str(length))
            self.send_header("Last-Modified", self.date_time_string(fs.st_mtime))
            self.end_headers()
            return f
        except Exception:
            f.close()
            raise

    def copyfile(self, source, outputfile) -> None:
        if self._byte_range is None:
            super().copyfile(source, outputfile)
            return
        start, end = self._byte_range
        remaining = end - start + 1
        buf_size = 64 * 1024
        while remaining > 0:
            chunk = source.read(min(buf_size, remaining))
            if not chunk:
                break
            outputfile.write(chunk)
            remaining -= len(chunk)


class ThreadingHTTPServer(http.server.ThreadingHTTPServer):
    request_queue_size = 256
    allow_reuse_address = True

    def server_bind(self) -> None:
        # Skip reverse DNS lookup on loopback interfaces to prevent multi-second startup stalls.
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


def main(argv: list[str] | None = None) -> None:
    use_utf8_output()
    args = argv if argv is not None else sys.argv[1:]
    port = int(args[0]) if len(args) >= 1 else DEFAULT_PORT
    dist_dir = Path(args[1]) if len(args) >= 2 else DIST
    if not (dist_dir / "index.html").is_file():
        sys.exit(f"缺少 {dist_dir / 'index.html'}，请先运行 python tools/build_engine.py。")
    handler = partial(RangeHTTPRequestHandler, directory=str(dist_dir))
    try:
        httpd = ThreadingHTTPServer(("127.0.0.1", port), handler)
    except OSError as exc:
        if exc.errno == errno.EADDRINUSE:
            sys.exit(
                f"本地端口 {port} 已被其他进程占用（默认端口已由 18765 迁至 {DEFAULT_PORT} 以避开 lf2-web）。\n"
                f"请改用其他端口重新启动，例如：python3 tools/server.py {port + 1}"
            )
        raise
    with httpd:
        print(f"Serving Red Alert Web on http://127.0.0.1:{httpd.server_port}/", flush=True)
        httpd.serve_forever()


if __name__ == "__main__":
    main()
