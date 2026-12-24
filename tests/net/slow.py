#!/usr/bin/env python3
"""An HTTP server that gives every path 200,000 bytes in 8 seconds, for the
test that pulls the cable meanwhile: slow.py PORT"""
import http.server
import sys
import time


class Slow(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", "200000")
        self.end_headers()
        for _ in range(40):
            self.wfile.write(b"j" * 5000)
            self.wfile.flush()
            time.sleep(0.2)

    def log_message(self, *args):
        pass


http.server.HTTPServer(("127.0.0.1", int(sys.argv[1])), Slow).serve_forever()
