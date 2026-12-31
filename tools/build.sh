#!/usr/bin/env bash
# Builds an arcane boot image: stage 1 (512 B) + stage 2 (2 KiB) + jinxed (16 MiB max),
# and the jfs data disk build/arcane-disk.img (root/ + the compiled programs).
#   IMG=build/arcane.img (default)   JINXED_FEATURES=panic-test (optional)
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p build

# Data disk: root/ plus programs/*.jl compiled into /arcane/system/programs and
# their sources in /arcane/system/source, and the Rust programs of apps/. The compiler is jlc itself (stage 1,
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
mkdir -p build/root/arcane/system/programs build/root/arcane/system/source
tools/licences.sh > build/root/arcane/system/licences.txt
# The home folders the files app uses (git keeps no empty folder).
mkdir -p build/root/arcane/home/downloads build/root/arcane/home/documents build/root/arcane/home/pictures
for src in programs/*.jl; do
  build/jxrun build/jlc3.jx "$src" "build/root/arcane/system/programs/$(basename "$src" .jl).jx"
  cp "$src" build/root/arcane/system/source/
done
# The programs written in Rust (apps/*, on jrt).
tools/build-apps.sh build/root/arcane/system/programs
# The Linux tree: Linux programs see /arcane/linux as their /. musl's libc.so
# (MIT), also its loader: Linux programs linked against musl find it as
# /lib/ld-musl-x86_64.so.1.
lr=build/root/arcane/linux
mkdir -p $lr/lib $lr/usr/lib $lr/usr/share/licences $lr/tmp $lr/etc $lr/dev/input
cp /usr/lib/x86_64-linux-musl/libc.so $lr/lib/ld-musl-x86_64.so.1
cp /usr/share/doc/musl/copyright $lr/usr/share/licences/musl.txt
# Who the user is, for programs that look it up (getpwuid, getgrouplist:
# D-Bus libraries check their peer this way). jinxed gives every Linux
# program the user and group 1000.
printf 'root:x:0:0:root:/root:/sbin/nologin\narcane:x:1000:1000:arcane:/arcane/home:/bin/sh\n' > $lr/etc/passwd
printf 'root:x:0:\narcane:x:1000:\n' > $lr/etc/group
# As in a container (systemd's CONTAINER_INTERFACE): there is no udev here,
# so SDL looks for gamepads in /dev/input itself.
mkdir -p $lr/run/host && echo arcane > $lr/run/host/container-manager
# Wayland: libwayland-client and two of weston's programs, from the Alpine
# packages pinned in tools/wayland.lock (fetched by tools/update-wayland.sh;
# without network the disk goes without them).
if tools/update-wayland.sh >/dev/null 2>&1; then
  w=build/wayland/root
  cp -L "$w/wayland-libs-client/usr/lib/libwayland-client.so.0" "$w/libffi/usr/lib/libffi.so.8" $lr/usr/lib/
  mkdir -p build/root/arcane/system/wayland
  cp "$w/weston-clients/usr/bin/weston-simple-shm" "$w/weston-clients/usr/bin/weston-simple-damage" build/root/arcane/system/wayland/
  cp tools/wayland-licences.txt build/root/arcane/system/wayland/licences.txt
else
  echo "build: no Wayland packages (tools/update-wayland.sh failed)" >&2
fi

# The programs of the Wi-Fi adapters jinxed knows (tools/wifi.lock).
if tools/make-wifi.sh >/dev/null 2>&1; then
  mkdir -p build/root/arcane/system/firmware
  cp build/wifi/*.fw build/wifi/*.bin build/wifi/*.txt build/root/arcane/system/firmware/
else
  echo "build: no Wi-Fi firmware (tools/make-wifi.sh failed)" >&2
fi
# And those of Intel's cards (tools/wifi-intel.lock).
if tools/make-wifi-intel.sh >/dev/null 2>&1; then
  mkdir -p build/root/arcane/system/firmware
  cp build/wifi-intel-packed/* build/root/arcane/system/firmware/
else
  echo "build: no firmware for Intel's Wi-Fi (tools/make-wifi-intel.sh failed)" >&2
fi
# That of Bluetooth adapters (tools/bluetooth.lock).
if tools/make-bluetooth.sh >/dev/null 2>&1; then
  mkdir -p build/root/arcane/system/firmware/bluetooth
  cp build/bluetooth/* build/root/arcane/system/firmware/bluetooth/
else
  echo "build: no Bluetooth firmware (tools/make-bluetooth.sh failed)" >&2
fi
# And those of MediaTek's (tools/wifi-mediatek.lock).
if tools/make-wifi-mediatek.sh >/dev/null 2>&1; then
  mkdir -p build/root/arcane/system/firmware
  cp build/wifi-mediatek-packed/* build/root/arcane/system/firmware/
else
  echo "build: no firmware for MediaTek's Wi-Fi (tools/make-wifi-mediatek.sh failed)" >&2
fi

# ARCANE_STYLE=classic: a disk whose desktop has the flat look (the boot
# tests know where everything is in it).
if [ -n "${ARCANE_STYLE:-}" ]; then echo "style $ARCANE_STYLE" > build/root/arcane/system/appearance.txt; fi

IMG=${IMG:-build/arcane.img}
features=()
if [ -n "${JINXED_FEATURES:-}" ]; then features=(--features "$JINXED_FEATURES"); fi
# The network cannot set the clock before this.
ARCANE_BUILT=$(git log -1 --format=%ct 2>/dev/null || date +%s)
export ARCANE_BUILT
(cd jinxed && cargo build --release --target x86_64-unknown-none --quiet "${features[@]}")
objcopy -O binary jinxed/target/x86_64-unknown-none/release/jinxed build/jinxed.bin

JINXED_MAX=16777216
size=$(stat -c %s build/jinxed.bin)
if [ "$size" -gt "$JINXED_MAX" ]; then
  echo "error: jinxed is $size bytes, arcane-boot loads at most $JINXED_MAX" >&2
  exit 1
fi
# Stage 2 reads jinxed in reads of 64 sectors: as many as it takes.
sectors=$(( (size + 32767) / 32768 * 64 ))
nasm -f bin boot/stage1.asm -o build/stage1.bin
nasm -f bin -DJINXED_SECTORS=$sectors boot/stage2.asm -o build/stage2.bin

cat build/stage1.bin build/stage2.bin build/jinxed.bin > "$IMG"
truncate -s $((512 + 2048 + sectors * 512)) "$IMG"
echo "built $IMG (jinxed: $size bytes)"

# The files disk, with arcane-boot for UEFI and jinxed in /arcane/system/boot (the
# installer copies them to the disk it installs on). A test jinxed
# (JINXED_FEATURES) leaves the files disk as it is.
if [ -z "${JINXED_FEATURES:-}" ]; then
  (cd boot/efi && cargo build --release --target x86_64-unknown-uefi --quiet)
  mkdir -p build/root/arcane/system/boot
  cp boot/efi/target/x86_64-unknown-uefi/release/arcane-boot-efi.efi build/root/arcane/system/boot/bootx64.efi
  cp build/jinxed.bin build/root/arcane/system/boot/jinxed.bin
  jfs/target/release/mkjfs build/arcane-disk.img build/root
elif [ -f build/arcane-disk.img ]; then
  # The folder as the disk was made from it.
  mkdir -p build/root/arcane/system/boot
  cp build/esp/EFI/BOOT/BOOTX64.EFI build/root/arcane/system/boot/bootx64.efi
  cp build/esp/ARCANE/JINXED.BIN build/root/arcane/system/boot/jinxed.bin
else
  jfs/target/release/mkjfs build/arcane-disk.img build/root
fi

# build/esp: the files arcane-boot for UEFI reads, as on the arcane.iso volume
# (EFI/BOOT/BOOTX64.EFI, ARCANE/JINXED.BIN, ARCANE/DISK.IMG).
if [ -z "${JINXED_FEATURES:-}" ]; then
  rm -rf build/esp && mkdir -p build/esp/EFI/BOOT build/esp/ARCANE
  cp boot/efi/target/x86_64-unknown-uefi/release/arcane-boot-efi.efi build/esp/EFI/BOOT/BOOTX64.EFI
  cp build/jinxed.bin build/esp/ARCANE/JINXED.BIN
  cp build/arcane-disk.img build/esp/ARCANE/DISK.IMG
  nasm -f bin -DISO boot/stage2.asm -o build/stage2-iso.bin
  nasm -f bin boot/iso.asm -o build/iso.bin
  nasm -f bin boot/mbr.asm -o build/mbr.bin
  python3 tools/make-iso.py build/arcane.iso build/esp/EFI/BOOT/BOOTX64.EFI build/esp/ARCANE/JINXED.BIN build/esp/ARCANE/DISK.IMG build/iso.bin build/mbr.bin
  echo "built build/arcane.iso (UEFI and BIOS: CD, USB stick, Ventoy)"
fi
