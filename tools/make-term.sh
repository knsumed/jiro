#!/usr/bin/env bash
# Takes the full-screen programs jyu is tried with (vim, nano, htop, less,
# tmux, bash, busybox, Python) from the Alpine packages pinned in
# tools/term.lock, in build/term/root. build.sh does not take them;
# test-boot.sh puts them in the Linux tree of the disk it uses for them.
#   tools/make-term.sh            from the lock
#   tools/make-term.sh --latest   update the lock to Alpine's latest stable
#                                 branch first
set -euo pipefail
cd "$(dirname "$0")/.."
out=build/term/root
python3 tools/linux-root.py tools/term.lock "$out" --flat ${1:+"$1"}
# What no test opens: 40 MiB.
rm -rf "$out"/usr/lib/python3*/{ensurepip,idlelib,test,pydoc_data} "$out"/usr/share/vim/vim*/{doc,tutor,lang,spell}
# arcane has no /proc yet, and htop does not start without one: a still picture
# of these four, with nothing about any program.
mkdir -p "$out/proc"
printf 'cpu  100 0 50 9000 0 0 0 0 0 0\ncpu0 100 0 50 9000 0 0 0 0 0 0\nbtime 1700000000\n' > "$out/proc/stat"
printf 'MemTotal: 1048576 kB\nMemFree: 524288 kB\nMemAvailable: 524288 kB\nBuffers: 0 kB\nCached: 0 kB\n' > "$out/proc/meminfo"
printf '0.00 0.01 0.05 1/1 1\n' > "$out/proc/loadavg"
printf '100.00 90.00\n' > "$out/proc/uptime"
for tool in sh ls cat ps sleep stty tty; do ln -sf busybox "$out/bin/$tool"; done
echo "make-term: $out ($(du -sh "$out" | cut -f1))"
