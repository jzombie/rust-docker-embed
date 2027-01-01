import http.client
import json
import socket
import threading
import unittest
from http.server import HTTPServer

import msgpack

import app


class MsgpackEndpointTest(unittest.TestCase):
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

    def post_msgpack(self, payload):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            conn.request(
                "POST",
                "/msgpack",
                body=payload,
                headers={"Content-Type": "application/msgpack"},
            )
            response = conn.getresponse()
            return response.status, response.read()
        finally:
            conn.close()

    def test_msgpack_echo_round_trip(self):
        status, body = self.post_msgpack(msgpack.packb({"wheel": 2}))
        self.assertEqual(status, 200)
        # The reply is the app's usual orjson JSON, carrying
        # the msgpack-decoded request object.
        self.assertEqual(
            json.loads(body),
            {"format": "msgpack", "received": {"wheel": 2}},
        )

    def test_post_elsewhere_is_404(self):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            conn.request("POST", "/", body=b"")
            self.assertEqual(conn.getresponse().status, 404)
        finally:
            conn.close()

    def test_invalid_content_length_is_400(self):
        # http.client refuses to emit this header value, so
        # the request goes over a raw socket.
        request = (
            "POST /msgpack HTTP/1.1\r\n"
            "Host: 127.0.0.1\r\n"
            "Content-Length: not-a-number\r\n"
            "Connection: close\r\n"
            "\r\n"
        ).encode()
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as sock:
            sock.sendall(request)
            response = b""
            while chunk := sock.recv(4096):
                response += chunk
        self.assertIn(b"400", response.splitlines()[0])
        self.assertIn(b"invalid Content-Length", response)


if __name__ == "__main__":
    unittest.main()
