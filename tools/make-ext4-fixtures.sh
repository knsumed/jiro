#!/bin/sh
# Makes the ext4 images jinxed's ext4 tests cannot make by themselves
# (jinxed/src/ext4/fixtures): volumes a real Linux wrote to and that were
# copied while still mounted, as when a disk is taken out, so that their
# last changes are only in the journal. Each is kept sparse by
# tools/sparse.py. What must be found on them is in jinxed/src/ext4/tests.rs.
# Needs root (mount -o loop), mkfs.ext4 and e2fsck. The committed files are
# what tests use; run this only to change them.
set -eu
cd "$(dirname "$0")/.."
out=jinxed/src/ext4/fixtures
mkdir -p "$out"
tmp=$(mktemp -d)
trap 'umount "$tmp/on" 2>/dev/null || :; rm -rf "$tmp"' EXIT
mkdir "$tmp/on"

bytes() { python3 -c "import sys; sys.stdout.buffer.write(bytes((i * $1 + i // 512) & 0xFF for i in range($2)))"; }

# make NAME MOUNT-OPTIONS MKFS-OPTIONS...
make() {
  name=$1 how=$2
  shift 2
  truncate -s 4M "$tmp/$name.img"
  mkfs.ext4 -q -F -b 1024 -J size=1 "$@" "$tmp/$name.img"
  mount -o "loop,$how" "$tmp/$name.img" "$tmp/on"
  # On the disk for sure, then changed.
  echo 'the old words' > "$tmp/on/changed.txt"
  bytes 5 20000 > "$tmp/on/gone.bin"
  mkdir "$tmp/on/old" "$tmp/on/emptied"
  echo 'moves' > "$tmp/on/old/moved.txt"
  for i in $(seq 40); do echo "$i" > "$tmp/on/emptied/file-$i"; done
  umount "$tmp/on"
  mount -o "loop,commit=600,$how" "$tmp/$name.img" "$tmp/on"
  echo 'the new words, longer' > "$tmp/on/changed.txt"
  # One file's fsync: what changed goes to the journal, and not yet where
  # it belongs, as sync would have it.
  sync "$tmp/on/changed.txt"
  # Blocks of what goes away are used again.
  rm -r "$tmp/on/gone.bin" "$tmp/on/emptied"
  sync "$tmp/on/changed.txt"
  mkdir "$tmp/on/new"
  mv "$tmp/on/old/moved.txt" "$tmp/on/new/here.txt"
  bytes 9 30000 > "$tmp/on/new/data.bin"
  # Data that begins as a journal's blocks do: kept without its first four
  # bytes there.
  { printf '\300\073\071\230'; bytes 3 3000; } > "$tmp/on/new/magic.bin"
  for i in $(seq 60); do echo "note $i" > "$tmp/on/new/note-$i.txt"; done
  ln -s ../new/here.txt "$tmp/on/old/link"
  sync "$tmp/on/new/"*
  cp "$tmp/$name.img" "$tmp/taken.img"
  umount "$tmp/on"
  dumpe2fs -h "$tmp/taken.img" 2>/dev/null | grep -q needs_recovery
  python3 tools/sparse.py pack "$tmp/taken.img" "$out/$name.sparse"
}

make dirty-ordered data=ordered
make dirty-journal data=journal
make dirty-nosum data=ordered -O ^metadata_csum,^64bit
ls -l "$out"
