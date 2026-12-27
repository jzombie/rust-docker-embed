import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT = 5000


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/":
            body = {"service": "embedded-python", "message": "hello from the embedded Python app"}
            status = 200
        elif self.path == "/healthz":
            body = {"ok": True}
            status = 200
        else:
            body = {"error": "not found"}
            status = 404
        payload = json.dumps(body).encode()
        print(f"embedded Python answered {self.command} {self.path} -> {status}", flush=True)
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


if __name__ == "__main__":
    print(
        f"hello from embedded Python {sys.version.split()[0]} "
        f"({sys.platform}), serving on http://127.0.0.1:{PORT}",
        flush=True,
    )
    HTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
