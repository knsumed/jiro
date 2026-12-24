"""The Flatpak repository of flat's boot test, over HTTPS (TLS 1.3),
connections kept open. CHAIN: the certificate, then the CAs between it and
the root. With "newer", the summary of a later day.
Usage: server.py PORT CHAIN KEY [newer]"""
import http.server
import ssl
import sys
from pathlib import Path


class Handler(http.server.SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def __init__(self, *a, **k):
        super().__init__(*a, directory=str(Path(__file__).resolve().parent / "repo"), **k)

    def translate_path(self, path):
        p = super().translate_path(path)
        return p.replace("/repo/summar", "/newer/summar") if len(sys.argv) > 4 else p


server = http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler)
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.minimum_version = ssl.TLSVersion.TLSv1_3
ctx.load_cert_chain(sys.argv[2], sys.argv[3])
server.socket = ctx.wrap_socket(server.socket, server_side=True)
server.serve_forever()
