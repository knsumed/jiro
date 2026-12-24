# roots.der

The certificates jinxed trusts: the roots of the Mozilla CA Certificate
Program, as packaged by certifi 2026.10.18 (117 certificates), in DER, one
after another. The data is Mozilla's, under the Mozilla Public License 2.0
(https://mozilla.org/MPL/2.0/); certifi publishes it unchanged.

Made on 2026-12-17 with:

    pip install certifi==2026.10.18
    python3 tools/make-roots.py

`tools/make-roots.py [bundle.pem] [out.der]` takes any PEM bundle. Do not
make it from /etc/ssl/certs: a system store can hold local CAs (a proxy's,
say) that must never ship in arcane.

jinxed reads 113 of the 117: three roots signed with SHA-1 and one with a P-521
key use algorithms jinxed does not know, and are skipped.
