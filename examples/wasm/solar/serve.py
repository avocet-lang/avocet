"""Serves this folder on http://localhost:8000/web/.

The two headers isolate the page from other sites. In return, browsers give it a finer timer
(Chrome: 5 microseconds instead of 100). The page also works with any other web server.
"""

import sys
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Handler(SimpleHTTPRequestHandler):
    extensions_map = {
        **SimpleHTTPRequestHandler.extensions_map,
        ".js": "text/javascript",
        ".wasm": "application/wasm",
    }

    def end_headers(self):
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        self.send_header("Cache-Control", "no-cache")
        super().end_headers()


port = int(sys.argv[1]) if len(sys.argv) > 1 else 8000
handler = partial(Handler, directory=Path(__file__).parent)
with ThreadingHTTPServer(("127.0.0.1", port), handler) as server:
    print(f"http://localhost:{port}/web/")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
