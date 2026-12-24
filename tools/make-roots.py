#!/usr/bin/env python3
"""Writes jinxed/src/tls/roots.der: the certificates of a PEM bundle, as DER,
one after another. The default bundle is certifi's (Mozilla's CA
Certificate Program). Never point it at /etc/ssl/certs: that store can hold
local CAs (a proxy's) that must not ship in arcane.

    python3 tools/make-roots.py [bundle.pem] [out.der]
"""
import base64
import os
import re
import sys

BLOCK = re.compile(rb"-----BEGIN CERTIFICATE-----(.*?)-----END CERTIFICATE-----", re.S)


def default_bundle():
    import certifi
    return certifi.where()


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    src = sys.argv[1] if len(sys.argv) > 1 else default_bundle()
    out = sys.argv[2] if len(sys.argv) > 2 else os.path.join(here, "..", "jinxed", "src", "tls", "roots.der")
    with open(src, "rb") as f:
        pem = f.read()
    ders = [base64.b64decode(b"".join(m.group(1).split()), validate=True) for m in BLOCK.finditer(pem)]
    for d in ders:
        if not d or d[0] != 0x30:
            sys.exit("make-roots: not a DER certificate in " + src)
    with open(out, "wb") as f:
        f.write(b"".join(ders))
    print("%d roots from %s -> %s" % (len(ders), src, os.path.normpath(out)))


if __name__ == "__main__":
    main()
