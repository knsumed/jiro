#!/usr/bin/env python3
"""Builds a Linux tree for arcane out of Alpine Linux packages.

    tools/linux-root.py LOCK OUT          fetch the packages pinned in LOCK
                                         (checked against their sha256) and
                                         unpack them in OUT
    tools/linux-root.py LOCK OUT --flat   the same, links made copies (jfs
                                         has none)
    tools/linux-root.py LOCK OUT --latest work out the packages again from
                                         Alpine's latest stable branch and
                                         rewrite LOCK, then fetch

LOCK starts with what to take (the lines above "# packages"):

    root firefox                 a package to take, with what it needs
    data font-dejavu             a package nothing loads (fonts, themes...)
    stub libEGL.so.1             a library not taken: a small stand-in is
                                 made in its place (every function returns 0)
    skip ffmpeg-libavcodec       a package never taken
    xpi GUID URL sha256:HASH     a Firefox extension, checked, put in
                                 usr/lib/firefox/distribution/extensions

What a package needs is read from its programs and libraries themselves
(ELF NEEDED), not from the package's list, so only what is loaded comes.
"""
import hashlib
import io
import os
import subprocess
import sys
import tarfile
import urllib.request

MIRROR = os.environ.get("ALPINE_MIRROR", "https://dl-cdn.alpinelinux.org/alpine")
REPOS = ["main", "community"]


def fetch(url):
    with urllib.request.urlopen(url, timeout=120) as r:
        return r.read()


def read_lock(path):
    head, pkgs, branch = [], [], None
    for line in open(path):
        w = line.split()
        if not w or w[0].startswith("#"):
            continue
        if w[0] == "branch":
            branch = w[1]
        elif w[0] == "xpi":
            head.append((w[0], (w[1], w[2], w[3])))
        elif w[0] == "pkg":
            pkgs.append((w[1], w[2], w[3], w[4]))
        else:
            head.append((w[0], w[1]))
    return head, pkgs, branch


def index(branch):
    """Package name -> fields, and so:name -> package, for both repos."""
    pk, so = {}, {}
    for repo in REPOS:
        raw = fetch(f"{MIRROR}/{branch}/{repo}/x86_64/APKINDEX.tar.gz")
        text = tarfile.open(fileobj=io.BytesIO(raw)).extractfile("APKINDEX").read().decode()
        for block in text.split("\n\n"):
            d = {}
            for line in block.splitlines():
                if len(line) > 2 and line[1] == ":":
                    d.setdefault(line[0], line[2:])
            if "P" not in d or d["P"] in pk:
                continue
            d["repo"] = repo
            pk[d["P"]] = d
            for p in d.get("p", "").split():
                if p.startswith("so:"):
                    so.setdefault(p[3:].split("=")[0], d["P"])
    return pk, so


def apk(cache, branch, repo, name, version, sha=None):
    os.makedirs(cache, exist_ok=True)
    f = os.path.join(cache, f"{name}-{version}.apk")
    if not os.path.exists(f) or (sha and hashlib.sha256(open(f, "rb").read()).hexdigest() != sha):
        data = fetch(f"{MIRROR}/{branch}/{repo}/x86_64/{name}-{version}.apk")
        open(f, "wb").write(data)
    data = open(f, "rb").read()
    got = hashlib.sha256(data).hexdigest()
    if sha and got != sha:
        sys.exit(f"linux-root: {name}-{version}.apk does not match the lock")
    return f, got


def unpack(f, out):
    """An .apk is gzip streams of tar: the data stream holds the files."""
    subprocess.run(["tar", "-xzf", f, "-C", out, "--exclude=.PKGINFO", "--exclude=.SIGN.*",
                    "--exclude=.pre-*", "--exclude=.post-*", "--exclude=.trigger"],
                   check=True, stderr=subprocess.DEVNULL)


def needed(path):
    try:
        r = subprocess.run(["readelf", "-d", path], capture_output=True, text=True)
    except OSError:
        return []
    return [l.split("[")[1].split("]")[0] for l in r.stdout.splitlines() if "(NEEDED)" in l]


def elves(root):
    for d, _, files in os.walk(root):
        for n in files:
            p = os.path.join(d, n)
            if os.path.islink(p) or not os.path.isfile(p):
                continue
            with open(p, "rb") as f:
                if f.read(4) == b"\x7fELF":
                    yield p


def latest(lock, out, cache):
    head, _, _ = read_lock(lock)
    branch = fetch(f"{MIRROR}/latest-stable/releases/x86_64/latest-releases.yaml").decode()
    branch = next(l.split()[1] for l in branch.splitlines() if "branch:" in l)
    pk, so = index(branch)
    stubs = {v for k, v in head if k == "stub"}
    skip = {v for k, v in head if k == "skip"}
    todo = [v for k, v in head if k in ("root", "data")]
    taken, missing = {}, set()
    work = os.path.join(out, ".scan")
    while todo:
        name = todo.pop()
        if name in taken or name in skip:
            continue
        if name not in pk:
            sys.exit(f"linux-root: no package {name} in {branch}")
        d = pk[name]
        f, sha = apk(cache, branch, d["repo"], name, d["V"])
        taken[name] = (d["repo"], d["V"], sha)
        subprocess.run(["rm", "-rf", work])
        os.makedirs(work)
        unpack(f, work)
        for e in elves(work):
            for lib in needed(e):
                if lib in stubs:
                    continue
                if lib in so:
                    todo.append(so[lib])
                else:
                    missing.add(lib)
    subprocess.run(["rm", "-rf", work])
    with open(lock + ".new", "w") as w:
        for line in open(lock):
            if line.startswith("# packages"):
                break
            w.write(line)
        w.write(f"# packages (written by tools/linux-root.py --latest)\nbranch {branch}\n")
        for name in sorted(taken):
            repo, v, sha = taken[name]
            w.write(f"pkg {repo} {name} {v} {sha}\n")
    os.replace(lock + ".new", lock)
    if missing:
        print("linux-root: no package gives " + " ".join(sorted(missing)))
    print(f"linux-root: {len(taken)} packages of Alpine {branch}")


def stub(root, soname, head):
    """A library in place of `soname`: every symbol the others want from it,
    as a function returning 0 (EGL_NO_DISPLAY, NULL, false...)."""
    users = [e for e in elves(root) if soname in needed(e)]
    defined = set()
    for e in elves(root):
        r = subprocess.run(["nm", "-D", "--defined-only", e], capture_output=True, text=True)
        defined.update(l.split()[-1].split("@")[0] for l in r.stdout.splitlines() if len(l.split()) >= 3)
    want = set()
    for u in users:
        r = subprocess.run(["nm", "-D", "--undefined-only", u], capture_output=True, text=True)
        want.update(l.split()[-1].split("@")[0] for l in r.stdout.splitlines())
    want -= defined
    want = sorted(s for s in want if s.replace("_", "a").isalnum() and not s.startswith("_"))
    src = os.path.join(root, ".stub.c")
    with open(src, "w") as f:
        f.write(f"/* arcane's stand-in for {soname}: nothing here works. */\n")
        for s in want:
            f.write(f"long {s}(void) {{ return 0; }}\n")
    dest = os.path.join(root, "usr/lib", soname)
    subprocess.run(["musl-gcc", "-shared", "-fPIC", "-O1", f"-Wl,-soname,{soname}", "-o", dest, src], check=True)
    os.remove(src)
    return len(want)


def flatten(root):
    """jfs has no links: each link becomes a copy of what it names. A
    library reached only through links (libz.so.1.3.1 behind libz.so.1)
    keeps only the names the links give it."""
    import re
    import shutil
    links = []
    for d, dirs, files in os.walk(root):
        for n in dirs + files:
            p = os.path.join(d, n)
            if os.path.islink(p):
                links.append(p)
    named = set()
    for p in links:
        t = os.path.realpath(p)
        if not t.startswith(os.path.realpath(root) + "/") or not os.path.exists(t):
            os.remove(p)  # names something outside the tree, or nothing
            continue
        named.add(t)
        os.remove(p)
        if os.path.isdir(t):
            shutil.copytree(t, p, symlinks=False)
        else:
            shutil.copy2(t, p)
    gone = 0
    for t in named:
        if os.path.isfile(t) and re.search(r"\.so(\.\d+){2,}$", t):
            os.remove(t)
            gone += 1
    return len(links), gone


def main():
    lock, out = sys.argv[1], sys.argv[2]
    cache = os.path.join(os.path.dirname(out.rstrip("/")) or ".", "cache")
    if "--latest" in sys.argv:
        latest(lock, out, cache)
    head, pkgs, branch = read_lock(lock)
    subprocess.run(["rm", "-rf", out])
    os.makedirs(out)
    licences = []
    for repo, name, version, sha in pkgs:
        f, _ = apk(cache, branch, repo, name, version, sha)
        unpack(f, out)
        info = subprocess.run(["tar", "-xzOf", f, ".PKGINFO"], capture_output=True, text=True).stdout
        lic = next((l.split("=", 1)[1].strip() for l in info.splitlines() if l.startswith("license =")), "?")
        licences.append(f"{name} {version}: {lic}")
    os.makedirs(os.path.join(out, "usr/share/licences"), exist_ok=True)
    with open(os.path.join(out, "usr/share/licences/packages.txt"), "w") as w:
        w.write(f"From Alpine Linux {branch} ({MIRROR}), each under its licence:\n")
        w.write("\n".join(licences) + "\n")
    os.makedirs(os.path.join(out, "usr/lib"), exist_ok=True)
    for k, v in head:
        if k == "stub":
            print(f"linux-root: stand-in {v} ({stub(out, v, head)} functions)")
        elif k == "xpi":
            guid, url, sha = v
            f = os.path.join(cache, url.rsplit("/", 1)[1])
            if not os.path.exists(f):
                open(f, "wb").write(fetch(url))
            data = open(f, "rb").read()
            if "sha256:" + hashlib.sha256(data).hexdigest() != sha:
                sys.exit(f"linux-root: {url} does not match the lock")
            d = os.path.join(out, "usr/lib/firefox/distribution/extensions")
            os.makedirs(d, exist_ok=True)
            open(os.path.join(d, guid + ".xpi"), "wb").write(data)
            print(f"linux-root: extension {guid}")
    if "--flat" in sys.argv:
        n, gone = flatten(out)
        print(f"linux-root: {n} links made copies, {gone} library names dropped")
    print(f"linux-root: {len(pkgs)} packages of Alpine {branch} in {out}")


if __name__ == "__main__":
    main()
