#!/usr/bin/env bash
# Builds a jiro disk image: stage 1 (512 B) + stage 2 (2 KiB) + kiro (64 KiB max).
#   IMG=build/jiro.img (default)   KIRO_FEATURES=panic-test (optional)
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p build

nasm -f bin boot/stage1.asm -o build/stage1.bin
nasm -f bin boot/stage2.asm -o build/stage2.bin

# Programs: jlc compiles programs/*.jl to build/programs/*.jx; kiro's build
# script puts every .jx there into /jiro/system/programs.
(cd jlc && cargo build --release --quiet)
rm -rf build/programs && mkdir -p build/programs
for src in programs/*.jl; do
  jlc/target/release/jlc "$src" -o "build/programs/$(basename "$src" .jl).jx"
done

IMG=${IMG:-build/jiro.img}
features=()
if [ -n "${KIRO_FEATURES:-}" ]; then features=(--features "$KIRO_FEATURES"); fi
(cd kiro && cargo build --release --target x86_64-unknown-none --quiet "${features[@]}")
objcopy -O binary kiro/target/x86_64-unknown-none/release/kiro build/kiro.bin

KIRO_MAX=65536
size=$(stat -c %s build/kiro.bin)
if [ "$size" -gt "$KIRO_MAX" ]; then
  echo "error: kiro is $size bytes, jiro-boot loads at most $KIRO_MAX" >&2
  exit 1
fi

cat build/stage1.bin build/stage2.bin build/kiro.bin > "$IMG"
truncate -s $((512 + 2048 + KIRO_MAX)) "$IMG"
echo "built $IMG (kiro: $size bytes)"
