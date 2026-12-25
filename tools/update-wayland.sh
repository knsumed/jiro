#!/usr/bin/env bash
# Wayland on arcane follows upstream: the compositor's tables are made from the
# official protocol files (jinxed/protocols), and Linux programs use the real
# libwayland-client. Both come from Alpine Linux packages, pinned in
# tools/wayland.lock (branch, versions, sha256 of each .apk).
#
#   tools/update-wayland.sh            fetch the pinned packages into
#                                      build/wayland (checked against the lock)
#   tools/update-wayland.sh --latest   move the lock to Alpine's latest stable
#                                      branch, fetch, copy the new protocol
#                                      files into jinxed/protocols and run jinxed's
#                                      tests: then build and run test-boot.sh
#
# build.sh puts what build/wayland holds on the disk: the libraries in
# /arcane/linux/usr/lib, the programs in /arcane/system/wayland, with their licences.
set -euo pipefail
cd "$(dirname "$0")/.."
lock=tools/wayland.lock
out=build/wayland
mirror=${ALPINE_MIRROR:-https://dl-cdn.alpinelinux.org/alpine}
mkdir -p "$out/cache"

if [ "${1:-}" = --latest ]; then
  branch=$(curl -fsSL "$mirror/latest-stable/releases/x86_64/latest-releases.yaml" | awk '/branch:/ {print $2; exit}')
  [ -n "$branch" ] || { echo "update-wayland: no latest branch" >&2; exit 1; }
  tmp=$(mktemp -d)
  for repo in main community; do
    curl -fsSL "$mirror/$branch/$repo/x86_64/APKINDEX.tar.gz" | tar -xzf - -C "$tmp" APKINDEX
    mv "$tmp/APKINDEX" "$tmp/APKINDEX.$repo"
  done
  {
    echo "# Written by tools/update-wayland.sh --latest; see that script."
    echo "branch $branch"
    grep '^pkg ' "$lock" | while read -r _ _ name _ _; do
      found=
      for repo in main community; do
        v=$(awk -v p="$name" 'BEGIN{RS=""} $0 ~ "(^|\n)P:" p "\n" {for (i=1;i<=NF;i++) if ($i ~ /^V:/) print substr($i,3)}' "$tmp/APKINDEX.$repo" | head -1)
        if [ -n "$v" ]; then
          f="$out/cache/$name-$v.apk"
          curl -fsSL -o "$f" "$mirror/$branch/$repo/x86_64/$name-$v.apk"
          echo "pkg $repo $name $v $(sha256sum "$f" | cut -d' ' -f1)"
          found=1
          break
        fi
      done
      [ -n "$found" ] || { echo "update-wayland: $name not in $branch" >&2; exit 1; }
    done
  } > "$tmp/lock"
  mv "$tmp/lock" "$lock"
  rm -rf "$tmp"
  echo "update-wayland: lock moved to $branch"
fi

branch=$(awk '$1 == "branch" {print $2}' "$lock")
rm -rf "$out/root" && mkdir -p "$out/root"
grep '^pkg ' "$lock" | while read -r _ repo name version sum; do
  f="$out/cache/$name-$version.apk"
  if [ ! -f "$f" ] || [ "$(sha256sum "$f" | cut -d' ' -f1)" != "$sum" ]; then
    curl -fsSL -o "$f" "$mirror/$branch/$repo/x86_64/$name-$version.apk"
  fi
  if [ "$(sha256sum "$f" | cut -d' ' -f1)" != "$sum" ]; then
    echo "update-wayland: $name-$version.apk does not match the lock" >&2
    exit 1
  fi
  mkdir -p "$out/root/$name"
  tar -xzf "$f" -C "$out/root/$name" 2>/dev/null
done

if [ "${1:-}" = --latest ]; then
  cp "$out/root/wayland-dev/usr/share/wayland/wayland.xml" jinxed/protocols/
  wp="$out/root/wayland-protocols/usr/share/wayland-protocols"
  cp "$wp/stable/xdg-shell/xdg-shell.xml" jinxed/protocols/
  cp "$wp/unstable/xdg-decoration/xdg-decoration-unstable-v1.xml" jinxed/protocols/
  cp "$wp/stable/viewporter/viewporter.xml" jinxed/protocols/
  cp "$wp/stable/linux-dmabuf/linux-dmabuf-v1.xml" jinxed/protocols/
  (cd jinxed && cargo test --lib --quiet wl::)
  echo "update-wayland: protocols updated, jinxed's Wayland tests pass"
fi
echo "update-wayland: $(grep -c '^pkg ' "$lock") packages of Alpine $branch in $out/root"
