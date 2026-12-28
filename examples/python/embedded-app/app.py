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

# Largest request body this app accepts; anything bigger
# is refused before a single byte is buffered.
MAX_BODY_BYTES = 1_048_576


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
        try:
            length = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            self._send_json(400, {"error": "invalid Content-Length"})
            return
        if length < 0:
            self._send_json(400, {"error": "invalid Content-Length"})
            return
        if length > MAX_BODY_BYTES:
            self._send_json(413, {"error": "request body too large"})
            return
        raw = self.rfile.read(length) if length > 0 else b""
        try:
            # msgpack decodes the request body on this endpoint.
            received = msgpack.unpackb(raw, raw=False)
        except Exception:
            self._send_json(400, {"error": "invalid msgpack body"})
            return
        self._send_json(200, {"format": "msgpack", "received": received})


if __name__ == "__main__":
    # Port selection, in order: the runner's reserved
    # `--internal-port` flag, then $APP_PORT, then a bare
    # numeric first argument (manual invocation), else the
    # default above. 0 lets the OS assign a free one. The
    # flag is consumed here so forwarded user arguments
    # keep stable positions.
    args = sys.argv[1:]
    internal_port = None
    if args and args[0].startswith("--internal-port="):
        internal_port = int(args[0].split("=", 1)[1])
        args = args[1:]
    elif len(args) >= 2 and args[0] == "--internal-port":
        internal_port = int(args[1])
        args = args[2:]
    if internal_port is not None:
        chosen = internal_port
    elif "APP_PORT" in os.environ:
        chosen = int(os.environ["APP_PORT"])
    elif args and args[0].isdigit():
        chosen = int(args[0])
    else:
        chosen = PORT
    server = HTTPServer(("127.0.0.1", chosen), Handler)
    print(
        f"hello from embedded Python {sys.version.split()[0]} "
        f"({sys.platform}), serving on http://127.0.0.1:{server.server_address[1]}",
        flush=True,
    )
    server.serve_forever()
