"""The web server of tabi's boot test: files from this folder, plus
/search (echoes q), /post (echoes the form body) and /moved (a 302 to
/second.html). Logs one line per request, which the test reads.
Usage: server.py PORT LOG"""
import http.server
import sys
import urllib.parse
from pathlib import Path

port, log = int(sys.argv[1]), sys.argv[2]
root = Path(__file__).resolve().parent


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *a, **k):
        super().__init__(*a, directory=str(root), **k)

    def note(self, s):
        with open(log, "a") as f:
            f.write(s + "\n")

    def page(self, body):
        data = ("<html><head><title>answer</title></head><body><p id=answer>" + body + "</p></body></html>").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.note("GET " + self.path)
        u = urllib.parse.urlsplit(self.path)
        if u.path == "/search":
            q = urllib.parse.parse_qs(u.query).get("q", [""])[0]
            return self.page("you searched for " + q)
        if u.path == "/moved":
            self.send_response(302)
            self.send_header("Location", "/second.html")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        super().do_GET()

    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(n).decode()
        self.note("POST " + self.path + " " + body)
        return self.page("you sent " + body)

    def log_message(self, *a):
        pass


http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
