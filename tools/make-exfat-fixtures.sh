#!/bin/sh
# Makes the exFAT images jinxed's tests read (jinxed/src/fat/fixtures), with the
# real mkfs.exfat (exfatprogs) and exfat-fuse: on a whole stick, and in an
# MBR partition with the smallest clusters. Needs root, for loop devices.
# The committed files are what tests use; run this only to change them.
set -eu
cd "$(dirname "$0")/.."
out=jinxed/src/fat/fixtures
tmp=$(mktemp -d)
dev=
trap 'umount "$tmp/m" 2>/dev/null || true; [ -z "$dev" ] || losetup -d "$dev" 2>/dev/null || true; rm -rf "$tmp"' EXIT
mkdir "$tmp/m"

# What goes on each: as on the FAT ones, with a name that is not ASCII, and
# a file in pieces (its clusters are in the FAT, the others' are not).
fill() {
  dev=$(losetup -f --show "$1")
  mount.exfat-fuse "$dev" "$tmp/m" >/dev/null
  (
    cd "$tmp/m"
    printf 'hello from an exFAT stick\n' > hello.txt
    printf 'a long name\n' > "A long file name.txt"
    mkdir Photos
    printf 'summer\n' > "Photos/été à Paris.txt"
    python3 -c "import sys; sys.stdout.buffer.write(bytes((i * 7 + i // 512) & 0xFF for i in range(70000)))" > big.bin
    python3 - <<'PY'
want = bytes((i * 13) & 0xFF for i in range(9000))
with open("pieces.bin", "wb", 0) as a, open("gone.bin", "wb", 0) as b:
    for i in range(0, 9000, 1000):
        a.write(want[i:i + 1000])
        b.write(b"x" * 4096)
PY
    rm gone.bin
  )
  umount "$tmp/m"
  # exfat-fuse goes on for a moment after.
  until losetup -d "$dev" && ! pgrep -f "mount.exfat-fuse $dev" >/dev/null; do sleep 0.2; done
  sync
  fsck.exfat -n "$1" >/dev/null
}

truncate -s 64M "$tmp/whole.img"
mkfs.exfat -c 4K -L ARCANEEX "$tmp/whole.img" >/dev/null
fill "$tmp/whole.img"
python3 tools/sparse.py pack "$tmp/whole.img" "$out/exfat.sparse"

truncate -s 8M "$tmp/part.img"
mkfs.exfat -c 512 -L ARCANEPART "$tmp/part.img" >/dev/null
fill "$tmp/part.img"
python3 tools/sparse.py disk mbr "$tmp/part.img" "$out/exfat-mbr.sparse"
