#!/usr/bin/env bash
# Runs only some parts of tools/test-boot.sh, by the names in its "# name:"
# comments: tools/test-section.sh programs linux-gnu
#   tools/test-section.sh --list   shows the names
# Four runs at a time on the whole machine (locks): the parts are timed.
set -uo pipefail
cd "$(dirname "$0")/.."
# Keys are typed at fixed times: a machine busy with builds would lose some.
renice -n -10 $$ >/dev/null 2>&1 || true
mkdir -p build
python3 - "$@" > build/tb-section.sh <<'PY' || exit 1
import re, sys
lines = open("tools/test-boot.sh").read().split("\n")
build = next(i for i, l in enumerate(lines) if l.startswith("tools/build.sh >/dev/null ||"))
head = re.compile(r"^# ([a-z0-9]+(?:-[a-z0-9]+)*(?:, [a-z0-9]+(?:-[a-z0-9]+)*)*): ")
parts, now = [], None
for i in range(build + 1, len(lines)):
    m = head.match(lines[i])
    if m and not (lines[i - 1].startswith("#")):
        now = (m[1].split(", "), [])
        parts.append(now)
    if now:
        now[1].append(lines[i])
if sys.argv[1:] == ["--list"]:
    sys.exit("\n".join(" ".join(n) for n, _ in parts))
want = set(sys.argv[1:])
known = {n for ns, _ in parts for n in ns}
if not want or want - known:
    sys.exit("no such part: " + " ".join(sorted(want - known)) + " (--list shows them)")
out = lines[:build + 1]
# Functions made further down (last_row, serve...) are for every part.
i = build + 1
while i < len(lines):
    if re.match(r"^[a-z_]+\(\) \{", lines[i]):
        while True:
            out.append(lines[i])
            if lines[i] == "}" or lines[i].endswith("; }"):
                break
            i += 1
    i += 1
for ns, body in parts:
    if want & set(ns):
        out += [l for l in body if not re.match(r"^exit |^\[ .*ok.* \] *(&&.*)?$", l)]
out += ['[ "$ok" = 1 ]']
print("\n".join(out))
PY
while :; do
  for n in "" 2 3 4; do exec 9>"/tmp/arcane-qemu$n.lock"; flock -n 9 && break 2; done
  sleep 2
done
exec bash build/tb-section.sh
