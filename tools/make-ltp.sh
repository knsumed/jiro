#!/usr/bin/env bash
# Fetches the Linux Test Project (tools/ltp.lock, checked against its sha256)
# and builds its system call tests with the host's gcc and glibc, in
# build/ltp/root: bin/ (the tests), tests (what to run) and glibc's
# libraries. Some do not build on every host: those are left out.
#   tools/make-ltp.sh       needs gcc, make, and some 2 GiB in build/ meanwhile
set -euo pipefail
cd "$(dirname "$0")/.."
read -r url sum < <(grep -v '^#' tools/ltp.lock)
out=$PWD/build/ltp
rm -rf "$out/src" "$out/root" && mkdir -p "$out/src" "$out/root/bin" "$out/root/lib64" "$out/root/lib/x86_64-linux-gnu"
[ -f "$out/ltp.tar.xz" ] || curl -sSfL -o "$out/ltp.tar.xz" "$url"
echo "$sum  $out/ltp.tar.xz" | sha256sum -c --quiet || { rm -f "$out/ltp.tar.xz"; exit 1; }
tar xJf "$out/ltp.tar.xz" -C "$out/src" --strip-components=1
cd "$out/src"
./configure --prefix=/ltp CFLAGS="-O1 -w" >configure.log 2>&1
for d in lib libs testcases/lib testcases/kernel/syscalls; do make -k -j"${JOBS:-2}" -C $d >>make.log 2>&1 || true; done
# The programs, and the small files some tests open.
find testcases/kernel/syscalls testcases/lib -type f \( -perm -100 -o -path '*/datafiles/*' \) ! -name '*.o' ! -name '*.py' ! -name '*.pl' -exec cp -t "$out/root/bin" {} +
find "$out/root/bin" -type f -exec strip {} + 2>/dev/null || true
# NAME COMMAND..., those whose program was built.
grep -v '^#' runtest/syscalls | while read -r name cmd args; do
  if [ -f "$out/root/bin/$cmd" ]; then echo "$name $cmd $args"; fi
done > "$out/root/tests"
# Some tests copy files with the shell.
cp -L "$(command -v dash)" "$out/root/bin/sh"
cp -L "$(command -v cp)" "$out/root/bin/cp"
cp -L /lib64/ld-linux-x86-64.so.2 "$out/root/lib64/"
for p in "$out"/root/bin/*; do ldd "$p" 2>/dev/null || true; done | awk '$3 ~ "^/" {print $3}' | sort -u |
  while read -r l; do cp -L "$l" "$out/root/lib/x86_64-linux-gnu/"; done
rm -rf "$out/src"
echo "built $(wc -l < "$out/root/tests") tests in build/ltp/root"
