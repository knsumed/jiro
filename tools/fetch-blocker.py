#!/usr/bin/env python3
"""Fetches uBlock Origin's filter lists into root/arcane/system/blocker/ for
tabi, with each `!#include FILE` replaced by FILE's text (fetched from the
same folder), as uBlock Origin does. `!#if` blocks stay: tabi reads them.

    python3 tools/fetch-blocker.py

The lists are GPL-3.0 data (https://github.com/uBlockOrigin/uAssets);
see root/arcane/system/blocker/README.txt. EasyList and EasyPrivacy are
fetched by hand (README.txt says from where).
"""
import os
import re
import sys
import urllib.request

BASE = "https://ublockorigin.github.io/uAssets/filters/"
LISTS = ["filters", "privacy", "badware", "quick-fixes", "unbreak"]
INCLUDE = re.compile(r"^!#include\s+(\S+)\s*$")


def get(name):
    if not re.fullmatch(r"[a-z0-9-]+\.txt", name):
        sys.exit(f"fetch-blocker: odd include name {name!r}")
    with urllib.request.urlopen(BASE + name, timeout=60) as r:
        return r.read().decode("utf-8")


def expand(name, depth=0):
    out = []
    for line in get(name).splitlines():
        m = INCLUDE.match(line)
        if m and depth < 2:
            out.append(f"! ---- {m.group(1)} (included) ----")
            out.extend(expand(m.group(1), depth + 1))
        else:
            out.append(line)
    return out


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    folder = os.path.join(here, "..", "root", "arcane", "system", "blocker")
    for name in LISTS:
        lines = expand(name + ".txt")
        path = os.path.join(folder, f"ublock-{name}.txt")
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write("\n".join(lines) + "\n")
        print(f"{path}: {len(lines)} lines")


if __name__ == "__main__":
    main()
