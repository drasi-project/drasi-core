#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.
"""A stand-in webhook receiver for trying the simulator without a Drasi host.

It prints each delivery's event, action and GUID, checks its
X-Hub-Signature-256 against SECRET, and answers 204 (401 when the signature
is wrong).

    python3 examples/receiver.py [PORT] [SECRET]

PORT defaults to 8080 and SECRET to the one in examples/config.json.
"""
import hashlib
import hmac
import http.server
import json
import sys

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 8080
SECRET = (sys.argv[2] if len(sys.argv) > 2 else "It's a Secret to Everybody").encode()


class Receiver(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        expected = "sha256=" + hmac.new(SECRET, body, hashlib.sha256).hexdigest()
        signed = hmac.compare_digest(expected, self.headers.get("X-Hub-Signature-256", ""))
        action = json.loads(body).get("action")
        print(
            f"{self.headers['X-GitHub-Event']}{'.' + action if action else ''}"
            f" {self.headers['X-GitHub-Delivery']}"
            f" signature {'ok' if signed else 'WRONG'}",
            flush=True,
        )
        self.send_response(204 if signed else 401)
        self.end_headers()

    def log_message(self, *args):
        pass


http.server.HTTPServer(("127.0.0.1", PORT), Receiver).serve_forever()
