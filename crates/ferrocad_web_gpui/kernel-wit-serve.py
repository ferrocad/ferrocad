#!/usr/bin/env python3
"""Static server for the browser WIT lane, with precompressed Brotli wasm.

`python3 -m http.server` sends the 30 MB core wasm raw. The lane's real transfer
story is Brotli: `transpile-kernel.sh` writes `*.wasm.br`, and this server sends
it with `Content-Encoding: br` when the client advertises `br`. The browser
decodes it before `WebAssembly.compileStreaming` sees the bytes, exactly as a
production host/CDN would, so the harness measures the same path the release
kernel uses (`tools/package-kernel.sh`).

    python3 crates/ferrocad_web_gpui/kernel-wit-serve.py --directory <www> --port 8137

If a `.br` sibling is missing, or the client does not accept Brotli, the raw
file is served unchanged.
"""

import argparse
import os
import posixpath
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer


class BrotliHandler(SimpleHTTPRequestHandler):
    extensions_map = {
        **SimpleHTTPRequestHandler.extensions_map,
        ".wasm": "application/wasm",
        ".js": "text/javascript",
        ".mjs": "text/javascript",
    }

    def _brotli_path(self):
        if "br" not in self.headers.get("Accept-Encoding", ""):
            return None
        path = self.translate_path(self.path)
        if not path.endswith(".wasm"):
            return None
        compressed = path + ".br"
        return compressed if os.path.isfile(compressed) else None

    def _serve_brotli(self, compressed):
        try:
            handle = open(compressed, "rb")
        except OSError:
            self.send_error(404, "File not found")
            return
        try:
            size = os.fstat(handle.fileno()).st_size
            self.send_response(200)
            self.send_header("Content-Type", "application/wasm")
            self.send_header("Content-Encoding", "br")
            self.send_header("Content-Length", str(size))
            self.send_header("Vary", "Accept-Encoding")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            print(f"serving brotli: {self.path} ({size} B)", flush=True)
            if self.command != "HEAD":
                self.copyfile(handle, self.wfile)
        finally:
            handle.close()

    def do_GET(self):
        compressed = self._brotli_path()
        if compressed is not None:
            self._serve_brotli(compressed)
        else:
            super().do_GET()

    def do_HEAD(self):
        compressed = self._brotli_path()
        if compressed is not None:
            self._serve_brotli(compressed)
        else:
            super().do_HEAD()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", default=os.getcwd())
    parser.add_argument("--port", type=int, default=8137)
    parser.add_argument("--bind", default="127.0.0.1")
    args = parser.parse_args()
    handler = lambda *a, **kw: BrotliHandler(*a, directory=args.directory, **kw)
    server = ThreadingHTTPServer((args.bind, args.port), handler)
    print(f"serving {args.directory} on http://{args.bind}:{args.port}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
