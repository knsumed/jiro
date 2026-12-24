#!/bin/sh
# Makes the NTFS images jinxed's tests read, with the real mkntfs and ntfs-3g
# (package ntfs-3g). Needs root, for FUSE.
#   tools/make-ntfs-fixtures.sh           the committed ones, in
#     jinxed/src/ntfs/fixtures: a whole stick, and a GPT partition with the
#     smallest clusters. Run this only to change them.
#   tools/make-ntfs-fixtures.sh big OUT   a disk of 67 MiB (sparse): an MBR
#     with a logical NTFS partition, full: 2300 files in one folder, which is
#     itself in many pieces, as is a file. Not committed: the tests use it when it is there.
set -eu
cd "$(dirname "$0")/.."
out=jinxed/src/ntfs/fixtures
tmp=$(mktemp -d)
trap 'fusermount3 -u "$tmp/m" 2>/dev/null || true; rm -rf "$tmp"' EXIT
mkdir "$tmp/m"

on() {
  ntfs-3g -o compression,streams_interface=xattr,no_def_opts,silent "$1" "$tmp/m"
}
off() {
  fusermount3 -u "$tmp/m"
  # ntfs-3g goes on for a moment after.
  while pgrep -f "$tmp/m" >/dev/null; do sleep 0.1; done
}

# What goes on each: as on the exFAT ones, then what only NTFS has.
fill() {
  on "$1"
  python3 - "$tmp/m" <<'PY'
import os, struct, sys
os.chdir(sys.argv[1])

def put(name, data):
    with open(name, "wb") as f:
        f.write(data)

put("hello.txt", b"hello from an NTFS disk\n")
put("A long file name.txt", b"a long name\n")
put("empty", b"")
os.mkdir("Photos")
put("Photos/été à Paris.txt", b"summer\n")
put("big.bin", bytes((i * 7 + i // 512) & 0xFF for i in range(70000)))
# In pieces: 512 bytes here and there, with as many zeros between.
with open("pieces.bin", "wb", 0) as a, open("gone.bin", "wb", 0) as b:
    for i in range(0, 90):
        a.write(bytes((j * 13 + i) & 0xFF for j in range(512)) + bytes(3584))
        b.write(bytes(4096))
os.remove("gone.bin")
# Holes.
with open("holes.bin", "wb") as f:
    f.write(b"start")
    f.seek(1 << 20)
    f.write(b"end")
# A folder whose files are compressed.
os.mkdir("packed")
os.setxattr("packed", "system.ntfs_attrib", struct.pack("<I", 0x810))
put("packed/text.txt", b"".join(b"line %d: the quick brown fox\n" % i for i in range(5000)))
x, noise = 1, bytearray()
for i in range(40000):
    x = (x * 1103515245 + 12345) & 0x7FFFFFFF
    noise.append(x >> 16 & 0xFF)
put("packed/noise.bin", bytes(noise) + bytes(200000) + b"tail")
put("packed/small", b"small")
# More names than one block holds.
os.mkdir("many")
for i in range(70):
    put("many/file number %02d.txt" % i, b"%d\n" % i)
# A second name of a file, a second stream.
os.link("hello.txt", "Photos/same.txt")
os.setxattr("hello.txt", "user.note", b"not the file")

# Links, as Windows makes them.
def wide(s):
    return s.encode("utf-16-le")
def junction(name, to, tag=0xA0000003, flags=None):
    sub, show = wide(to), wide(to.replace("\\??\\", ""))
    paths = sub + (b"" if flags is not None else b"\0\0") + show + (b"" if flags is not None else b"\0\0")
    gap = 0 if flags is not None else 2
    body = struct.pack("<HHHH", 0, len(sub), len(sub) + gap, len(show)) + (b"" if flags is None else struct.pack("<I", flags)) + paths
    os.setxattr(name, "system.ntfs_reparse_data", struct.pack("<IHH", tag, len(body), 0) + body)
SYMLINK = 0xA000000C
os.mkdir("Links")
for name, to in [("Pictures", "\\??\\C:\\Photos"), ("root", "\\??\\C:\\"), ("gone", "\\??\\D:\\gone\\far"), ("volume", "\\??\\Volume{12345678-0000-0000-0000-100000000000}\\")]:
    os.mkdir("Links/" + name)
    junction("Links/" + name, to)
for name, to, flags in [("hello", "..\\hello.txt", 1), ("summer", "Pictures\\été à Paris.txt", 1), ("round", "round", 1), ("from the root", "\\big.bin", 1)]:
    put("Links/" + name, b"")
    junction("Links/" + name, to, SYMLINK, flags)
os.mkdir("Links/here")
junction("Links/here", ".", SYMLINK, 1)
# Packed by Windows another way (WOF), in the cloud, and a cloud's folder.
put("wof.exe", bytes(5000))
os.setxattr("wof.exe", "system.ntfs_reparse_data", struct.pack("<IHH", 0x80000017, 16, 0) + struct.pack("<IIII", 1, 2, 1, 0))
put("cloud.txt", b"here\n")
os.setxattr("cloud.txt", "system.ntfs_reparse_data", struct.pack("<IHH", 0x9000601A, 4, 0) + b"\1\0\0\0")
os.mkdir("OneDrive")
put("OneDrive/doc.txt", b"doc\n")
PY
  off
  # The journal is full of ones, which would make the images large. It is
  # not read (Windows and ntfs-3g make it anew).
  python3 - "$1" <<'PY'
import sys
with open(sys.argv[1], "r+b") as f:
    data = f.read().replace(b"\xff" * 4096, bytes(4096))
    f.seek(0)
    f.write(data)
PY
}

if [ "${1:-}" = big ]; then
  truncate -s 64M "$tmp/big.img"
  mkntfs -F -Q -q -c 512 -L ARCANEBIG "$tmp/big.img" >/dev/null
  on "$tmp/big.img"
  python3 - "$tmp/m" <<'PY'
import os, sys
os.chdir(sys.argv[1])
# A full disk with holes of 1 KiB: all that is made then is in pieces.
os.mkdir("fill")
for i in range(5000):
    with open("fill/%d" % i, "wb") as f:
        f.write(bytes(1024))
try:
    with open("ballast", "wb", 0) as f:
        for n in (1 << 20, 1 << 14, 512):
            try:
                while True:
                    f.write(bytes(n))
            except OSError:
                pass
except OSError:
    pass
os.sync()
for i in range(0, 5000, 2):
    os.remove("fill/%d" % i)
os.mkdir("many")
for i in range(2300):
    with open("many/%04d - a name long enough to fill the blocks of its folder.txt" % i, "wb") as f:
        f.write(b"file %d\n" % i * (1 + i % 20))
with open("pieces.bin", "wb", 0) as p:
    for i in range(1600):
        p.write(bytes([i & 0xFF]) * 512)
os.makedirs("a/b/c/d/e/f")
open("a/b/c/d/e/f/deep.txt", "w").write("deep\n")
PY
  off
  python3 tools/sparse.py logical "$tmp/big.img" "$2"
  exit
fi

mkdir -p "$out"
truncate -s 16M "$tmp/whole.img"
mkntfs -F -Q -q -c 4096 -L ARCANENT "$tmp/whole.img" >/dev/null
fill "$tmp/whole.img"
python3 tools/sparse.py pack "$tmp/whole.img" "$out/ntfs.sparse"
truncate -s 8M "$tmp/part.img"
mkntfs -F -Q -q -c 512 -p 2048 -L ARCANEPART "$tmp/part.img" >/dev/null
fill "$tmp/part.img"
python3 tools/sparse.py disk gpt "$tmp/part.img" "$out/ntfs-gpt.sparse"
