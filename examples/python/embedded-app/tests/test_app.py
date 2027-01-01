import http.client
import threading
import unittest
from http.server import HTTPServer

import app


class AppRoutingTest(unittest.TestCase):
    # The real app Handler, served in-process on an
    # OS-assigned loopback port for the whole class.
    server = None
    port = None

    @classmethod
    def setUpClass(cls):
        cls.server = HTTPServer(("127.0.0.1", 0), app.Handler)
        cls.port = cls.server.server_address[1]
        threading.Thread(target=cls.server.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()

    def get(self, path):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            conn.request("GET", path)
            response = conn.getresponse()
            return response.status, response.read()
        finally:
            conn.close()

    def test_root_greeting(self):
        status, body = self.get("/")
        self.assertEqual(status, 200)
        self.assertIn(b"hello from the embedded Python app", body)

    def test_healthz_is_compact_orjson(self):
        status, body = self.get("/healthz")
        self.assertEqual(status, 200)
        # Exact bytes: orjson's compact separators, no spaces.
        self.assertEqual(body, b'{"ok":true}')

    def test_unknown_path_is_404(self):
        status, body = self.get("/no-such-path")
        self.assertEqual(status, 404)
        self.assertIn(b"not found", body)


if __name__ == "__main__":
    unittest.main()
