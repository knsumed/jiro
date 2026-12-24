#!/usr/bin/env bash
# Builds a jiro boot image: stage 1 (512 B) + stage 2 (2 KiB) + kiro (3 MiB max),
# and the jfs data disk build/jiro-disk.img (root/ + the compiled programs).
#   IMG=build/jiro.img (default)   KIRO_FEATURES=panic-test (optional)
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p build

# Data disk: root/ plus programs/*.jl compiled into /jiro/system/programs and
# their sources in /jiro/system/source, and the Rust programs of apps/. The compiler is jlc itself (stage 1,
# programs/jlc.jl), started from the committed seed bootstrap/jlc.jx and run
# on the host by jxrun: seed -> jlc2 -> jlc3, and jlc2 must equal jlc3.
cc -O2 -Wall -o build/jxrun tools/jxrun.c
(cd jfs && cargo build --release --quiet --features std --bin mkjfs)
build/jxrun bootstrap/jlc.jx programs/jlc.jl build/jlc2.jx
build/jxrun build/jlc2.jx programs/jlc.jl build/jlc3.jx
if ! cmp -s build/jlc2.jx build/jlc3.jx; then
  echo "error: jlc does not compile itself to itself (build/jlc2.jx != build/jlc3.jx)" >&2
  exit 1
fi
rm -rf build/root && cp -r root build/root
mkdir -p build/root/jiro/system/programs build/root/jiro/system/source
# The home folders tabi and the files app use (git keeps no empty folder).
mkdir -p build/root/jiro/home/downloads build/root/jiro/home/documents build/root/jiro/home/.tabi
for src in programs/*.jl; do
  build/jxrun build/jlc3.jx "$src" "build/root/jiro/system/programs/$(basename "$src" .jl).jx"
  cp "$src" build/root/jiro/system/source/
done
# The programs written in Rust (apps/*, on jrt).
tools/build-apps.sh build/root/jiro/system/programs
# The Linux tree: Linux programs see /jiro/linux as their /. musl's libc.so
# (MIT), also its loader: Linux programs linked against musl find it as
# /lib/ld-musl-x86_64.so.1.
lr=build/root/jiro/linux
mkdir -p $lr/lib $lr/usr/lib $lr/usr/share/licences $lr/tmp $lr/etc $lr/dev/input
cp /usr/lib/x86_64-linux-musl/libc.so $lr/lib/ld-musl-x86_64.so.1
cp /usr/share/doc/musl/copyright $lr/usr/share/licences/musl.txt
# Who the user is, for programs that look it up (getpwuid, getgrouplist:
# D-Bus libraries check their peer this way). kiro gives every Linux
# program the user and group 1000.
printf 'root:x:0:0:root:/root:/sbin/nologin\njiro:x:1000:1000:jiro:/jiro/home:/bin/sh\n' > $lr/etc/passwd
printf 'root:x:0:\njiro:x:1000:\n' > $lr/etc/group
# Wayland: libwayland-client and two of weston's programs, from the Alpine
# packages pinned in tools/wayland.lock (fetched by tools/update-wayland.sh;
# without network the disk goes without them).
if tools/update-wayland.sh >/dev/null 2>&1; then
  w=build/wayland/root
  cp -L "$w/wayland-libs-client/usr/lib/libwayland-client.so.0" "$w/libffi/usr/lib/libffi.so.8" $lr/usr/lib/
  mkdir -p build/root/jiro/system/wayland
  cp "$w/weston-clients/usr/bin/weston-simple-shm" "$w/weston-clients/usr/bin/weston-simple-damage" build/root/jiro/system/wayland/
  cp tools/wayland-licences.txt build/root/jiro/system/wayland/licences.txt
else
  echo "build: no Wayland packages (tools/update-wayland.sh failed)" >&2
fi

IMG=${IMG:-build/jiro.img}
features=()
if [ -n "${KIRO_FEATURES:-}" ]; then features=(--features "$KIRO_FEATURES"); fi
# The network cannot set the clock before this.
JIRO_BUILT=$(git log -1 --format=%ct 2>/dev/null || date +%s)
export JIRO_BUILT
(cd kiro && cargo build --release --target x86_64-unknown-none --quiet "${features[@]}")
objcopy -O binary kiro/target/x86_64-unknown-none/release/kiro build/kiro.bin

KIRO_MAX=3145728
size=$(stat -c %s build/kiro.bin)
if [ "$size" -gt "$KIRO_MAX" ]; then
  echo "error: kiro is $size bytes, jiro-boot loads at most $KIRO_MAX" >&2
  exit 1
fi
# Stage 2 reads kiro in reads of 64 sectors: as many as it takes.
sectors=$(( (size + 32767) / 32768 * 64 ))
nasm -f bin boot/stage1.asm -o build/stage1.bin
nasm -f bin -DKIRO_SECTORS=$sectors boot/stage2.asm -o build/stage2.bin

cat build/stage1.bin build/stage2.bin build/kiro.bin > "$IMG"
truncate -s $((512 + 2048 + sectors * 512)) "$IMG"
echo "built $IMG (kiro: $size bytes)"

# The files disk, with jiro-boot for UEFI and kiro in /jiro/system/boot (the
# installer copies them to the disk it installs on). A test kiro
# (KIRO_FEATURES) leaves the files disk as it is.
if [ -z "${KIRO_FEATURES:-}" ]; then
  (cd boot/efi && cargo build --release --target x86_64-unknown-uefi --quiet)
  mkdir -p build/root/jiro/system/boot
  cp boot/efi/target/x86_64-unknown-uefi/release/jiro-boot-efi.efi build/root/jiro/system/boot/bootx64.efi
  cp build/kiro.bin build/root/jiro/system/boot/kiro.bin
  jfs/target/release/mkjfs build/jiro-disk.img build/root
elif [ ! -f build/jiro-disk.img ]; then
  jfs/target/release/mkjfs build/jiro-disk.img build/root
fi

# build/esp: the files jiro-boot for UEFI reads, as on the jiro.iso volume
# (EFI/BOOT/BOOTX64.EFI, JIRO/KIRO.BIN, JIRO/DISK.IMG).
if [ -z "${KIRO_FEATURES:-}" ]; then
  rm -rf build/esp && mkdir -p build/esp/EFI/BOOT build/esp/JIRO
  cp boot/efi/target/x86_64-unknown-uefi/release/jiro-boot-efi.efi build/esp/EFI/BOOT/BOOTX64.EFI
  cp build/kiro.bin build/esp/JIRO/KIRO.BIN
  cp build/jiro-disk.img build/esp/JIRO/DISK.IMG
  python3 tools/make-iso.py build/jiro.iso build/esp/EFI/BOOT/BOOTX64.EFI build/esp/JIRO/KIRO.BIN build/esp/JIRO/DISK.IMG
  echo "built build/jiro.iso (UEFI: CD, USB stick, Ventoy)"
fi
