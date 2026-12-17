"""An HTTPS server for test-boot: answers one page with no length, then
closes the TCP connection without TLS's close_notify, as someone cutting
the page in the middle would. Usage: tls-cut.py PORT CERT KEY CHAIN"""
import socket
import ssl
import sys

port, cert, key, chain = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.minimum_version = ssl.TLSVersion.TLSv1_3
# The leaf, then the intermediate, in one file.
with open(chain + ".both", "w") as both:
    both.write(open(cert).read() + open(chain).read())
ctx.load_cert_chain(chain + ".both", key)
srv = socket.create_server(("127.0.0.1", int(port)))
while True:
    raw, _ = srv.accept()
    tls = raw
    try:
        tls = ctx.wrap_socket(raw, server_side=True)
        tls.recv(4096)
        tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nthe first half of a page")
    except (ssl.SSLError, OSError):
        pass
    # No unwrap(): the TCP connection ends with no close_notify. wrap_socket
    # took raw's descriptor, so it is tls that must be closed. Python's
    # close() frees the TLS state without sending close_notify.
    tls.close()
