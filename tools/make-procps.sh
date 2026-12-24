#!/usr/bin/env bash
# Fetches ps, top, free, uptime (procps-ng), lsof and busybox, from the
# Alpine packages pinned in tools/procps.lock, in build/procps/root:
# unmodified programs to test jinxed's /proc and /sys with. build.sh does not
# take them; test-boot.sh puts them in the Linux tree of its own disk.
#   tools/make-procps.sh            from the lock
#   tools/make-procps.sh --latest   update the lock to Alpine's latest stable
#                                   branch first
set -euo pipefail
cd "$(dirname "$0")/.."
python3 tools/linux-root.py tools/procps.lock build/procps/root --flat ${1:+"$1"}
