import os
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

import msgpack
# Importing the compiled extension directly fails startup
# when the wheel is missing; msgpack alone would silently
# fall back to its pure-Python implementation.
import msgpack._cmsgpack
import orjson

PORT = 5000


class Handler(BaseHTTPRequestHandler):
    def _send_json(self, status, body):
        # orjson serializes every response this app sends.
        payload = orjson.dumps(body)
        print(f"embedded Python answered {self.command} {self.path} -> {status}", flush=True)
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        if self.path == "/":
            self._send_json(200, {"service": "embedded-python", "message": "hello from the embedded Python app"})
        elif self.path == "/healthz":
            self._send_json(200, {"ok": True})
        else:
            self._send_json(404, {"error": "not found"})

    def do_POST(self):
        if self.path != "/msgpack":
            self._send_json(404, {"error": "not found"})
            return
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length) if length else b""
        try:
            # msgpack decodes the request body on this endpoint.
            received = msgpack.unpackb(raw, raw=False)
        except Exception:
            self._send_json(400, {"error": "invalid msgpack body"})
            return
        self._send_json(200, {"format": "msgpack", "received": received})


if __name__ == "__main__":
    # argv[1] or $APP_PORT overrides the default port
    # above; 0 lets the OS assign a free one.
    chosen = int(sys.argv[1]) if len(sys.argv) > 1 else int(os.environ.get("APP_PORT", PORT))
    server = HTTPServer(("127.0.0.1", chosen), Handler)
    print(
        f"hello from embedded Python {sys.version.split()[0]} "
        f"({sys.platform}), serving on http://127.0.0.1:{server.server_address[1]}",
        flush=True,
    )
    server.serve_forever()
