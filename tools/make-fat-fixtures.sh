#!/bin/sh
# Makes the FAT images jinxed's FAT tests read (jinxed/src/fat/fixtures), with
# the real dosfstools and mtools: FAT32 on a whole stick, FAT16 in an MBR
# partition, FAT32 in a GPT partition. Each is kept sparse (only the
# sectors that are not all zeros) by tools/sparse.py.
# Needs mkfs.fat, mcopy, mmd, mdel. The committed files are what tests use;
# run this only to change them.
set -eu
cd "$(dirname "$0")/.."
out=jinxed/src/fat/fixtures
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# What goes on each: short and long names, a folder, a file over many
# clusters, a deleted file, and a file in pieces.
fill() {
  img=$1
  printf 'hello from a FAT stick\n' > "$tmp/HELLO.TXT"
  printf 'a long name\n' > "$tmp/long.txt"
  printf 'summer\n' > "$tmp/summer.txt"
  python3 -c "import sys; sys.stdout.buffer.write(bytes((i * 7 + i // 512) & 0xFF for i in range(70000)))" > "$tmp/big.bin"
  python3 -c "import sys; sys.stdout.buffer.write(b'x' * 3000)" > "$tmp/gap.bin"
  python3 -c "import sys; sys.stdout.buffer.write(bytes((i * 13) & 0xFF for i in range(9000)))" > "$tmp/pieces.bin"
  mcopy -i "$img" "$tmp/HELLO.TXT" ::HELLO.TXT
  mcopy -i "$img" "$tmp/long.txt" "::A long file name.txt"
  mmd -i "$img" ::Photos
  mcopy -i "$img" "$tmp/summer.txt" "::Photos/summer 2026.txt"
  mcopy -i "$img" "$tmp/big.bin" ::big.bin
  mcopy -i "$img" "$tmp/gap.bin" ::gap1.bin
  mcopy -i "$img" "$tmp/gap.bin" ::gone.txt
  mcopy -i "$img" "$tmp/gap.bin" ::gap2.bin
  mdel -i "$img" ::gap1.bin
  mdel -i "$img" ::gone.txt
  mcopy -i "$img" "$tmp/pieces.bin" ::pieces.bin
  mcopy -i "$img" "$tmp/summer.txt" ::notes.txt
}

# FAT32 on the whole stick, 40 MiB, 512-byte clusters.
truncate -s 40M "$tmp/fat32.img"
mkfs.fat -F 32 -s 1 -n ARCANESTICK "$tmp/fat32.img" >/dev/null
fill "$tmp/fat32.img"
fsck.fat -n "$tmp/fat32.img" >/dev/null
python3 tools/sparse.py pack "$tmp/fat32.img" "$out/fat32.sparse"

# FAT16 in the first MBR partition (type 0x0E), from sector 2048, 2 KiB
# clusters.
truncate -s 16M "$tmp/part.img"
mkfs.fat -F 16 -s 4 -n ARCANEFAT16 "$tmp/part.img" >/dev/null
fill "$tmp/part.img"
fsck.fat -n "$tmp/part.img" >/dev/null
python3 tools/sparse.py disk mbr "$tmp/part.img" "$out/fat16-mbr.sparse"

# FAT32 in a GPT partition (Microsoft basic data), from sector 2048.
python3 tools/sparse.py disk gpt "$tmp/fat32.img" "$out/fat32-gpt.sparse"
