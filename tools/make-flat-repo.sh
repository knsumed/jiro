#!/usr/bin/env bash
# Makes the small Flatpak repository flat is tested with, into the new
# folder OUT: two applications (one with translations, a window of
# tests/net/flat/window.c, and what the menu and the store show), their
# runtime, and a key made for it and forgotten. OUT/newer has the summary
# of a later day: both have a new version, and one asks for more. Needs
# flatpak, ostree, gpg and musl-gcc. The one in tests/net/flat came from it;
# to change it, move repo, newer and test.flatpakrepo away and run this again.
#   tools/make-flat-repo.sh OUT
set -euo pipefail
out=$(realpath -m "${1:?usage: tools/make-flat-repo.sh OUT}")
source=$(realpath "$(dirname "$0")/../tests/net/flat")
mkdir "$out"
work=$(mktemp -d)
echo "working in $work (yours to delete)"
cd "$work"
for d in Hello Greedy; do mkdir -p $d/files/bin $d/files/share/app-info/{xmls,icons/flatpak/64x64} $d/export/share/applications; done
mkdir -p run/files/{lib,share} runtime-fr/files/{fr,de} hello-fr/files/{fr,de}
mkdir -m 700 gpg
gpg --homedir gpg --batch --quiet --passphrase '' --quick-gen-key 'arcane flat test' rsa2048 sign never
key=$(gpg --homedir gpg --list-keys --with-colons | awk -F: '/^fpr/ {print $10; exit}')

locale() { printf '\n[Extension %s.Locale]\ndirectory=share/runtime/locale\nautodelete=true\nlocale-subset=true\n' "$1"; }
{
  printf '[Application]\nname=org.jiro.Hello\nruntime=org.jiro.Platform/x86_64/25.08\ncommand=hello\n\n[Context]\nshared=network;ipc;\nsockets=wayland;pulseaudio;\nfilesystems=xdg-documents:ro;\n'
  locale org.jiro.Hello
} > Hello/metadata
printf '[Application]\nname=org.jiro.Greedy\nruntime=org.jiro.Platform/x86_64/25.08\ncommand=greedy\n\n[Context]\nsockets=wayland;\n' > Greedy/metadata
printf '#!/bin/sh\necho hello from a flatpak\n' > Hello/files/bin/hello
chmod +x Hello/files/bin/hello
ln -s hello Hello/files/bin/hi
musl-gcc -static-pie -Os -s -Wall -o Hello/files/bin/window "$source/window.c"
cp Hello/files/bin/window Greedy/files/bin/greedy
seq 1 2000 > Hello/files/share/one
cp Hello/files/share/one Hello/files/share/two
: > Hello/files/share/empty
{ printf '[Runtime]\nname=org.jiro.Platform\n'; locale org.jiro.Platform; } > run/metadata
seq 1 300 > run/files/lib/small
# Too large for a delta: it is downloaded by itself.
head -c 5242880 /dev/zero | tr '\0' x > run/files/lib/big

# The translations, and the links to them.
for of in "Hello Hello bonjour hallo" "Platform run plateforme plattform"; do
  read -r name at fr de <<< "$of"
  to=$([ "$name" = Hello ] && echo hello-fr || echo runtime-fr)
  echo "$fr" > "$to/files/fr/hello.txt"
  echo "$de" > "$to/files/de/hello.txt"
  ln -s runtime/locale/fr/hello.txt "$at/files/share/hello.txt"
  printf '[Runtime]\nname=org.jiro.%s.Locale\n\n[ExtensionOf]\nref=org.jiro.%s\n' "$name" "$name" > "$to/metadata"
done

# What the menu and the store show: a blue square with a clear edge.
python3 -I - Hello/files/share/app-info/icons/flatpak/64x64/org.jiro.Hello.png <<'PY'
import struct, sys, zlib
row = lambda y: b"\0" + b"".join(bytes([0x2a, 0x6f, 0xb0, 255 if 8 <= x < 56 and 8 <= y < 56 else 0]) for x in range(64))
chunk = lambda k, d: struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d))
open(sys.argv[1], "wb").write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 64, 64, 8, 6, 0, 0, 0))
    + chunk(b"IDAT", zlib.compress(b"".join(map(row, range(64))), 9)) + chunk(b"IEND", b""))
PY
desktop() {
  printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=org.jiro.Hello\n%s\n' "$2" "$3" > "Hello/export/share/applications/$1.desktop"
}
desktop org.jiro.Hello Hello 'Name[fr]=Bonjour
Exec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=window --file-forwarding org.jiro.Hello --menu "two words" @@ %f @@
MimeType=text/plain;application/pdf;'
desktop org.jiro.Hello.quick 'Hello, quickly' 'Exec=/usr/bin/flatpak run --command=window org.jiro.Hello quick'
desktop org.jiro.Hello.hidden 'Not listed' 'NoDisplay=true
Exec=/usr/bin/flatpak run --command=window org.jiro.Hello hidden'
printf '[Desktop Entry]\nType=Application\nName=Greedy\nExec=/usr/bin/flatpak run org.jiro.Greedy\n' > Greedy/export/share/applications/org.jiro.Greedy.desktop
info() { # NAME WHAT MORE
  gzip -n > "$1/files/share/app-info/xmls/org.jiro.$1.xml.gz" <<XML
<?xml version="1.0" encoding="UTF-8"?>
<components version="0.8" origin="flatpak">
  <component type="desktop-application">
    <id>org.jiro.$1</id>
    <name>$1</name>
    <summary>$2</summary>
    $3
    <description>
      <p>Shows   a window &amp; what it
      was given.</p>
      <ul><li>small</li><li>&lt;blue&gt;</li></ul>
    </description>
    <developer><name>arcane</name></developer>
    <icon type="cached" height="64" width="64">org.jiro.$1.png</icon>
    <bundle type="flatpak" runtime="org.jiro.Platform/x86_64/25.08">app/org.jiro.$1/x86_64/stable</bundle>
  </component>
</components>
XML
}
info Hello "Says hello" '<summary xml:lang="fr">Dit bonjour</summary><!-- a <comment> --><name xml:lang="ja">こんにちは</name>'
info Greedy "Asks for more, later" ''

export HOME=$work
ostree init --repo=repo --mode=archive --collection-id=org.jiro.Test
commit() { # FOLDER REF
  ostree commit --repo=repo --branch="$2" --tree=dir="$1" --owner-uid=0 --owner-gid=0 --no-xattrs \
    --add-metadata-string=xa.metadata="$(cat "$1/metadata")
" --gpg-homedir=gpg --gpg-sign="$key" --subject=test > /dev/null
}
publish() { # OUT
  flatpak build-update-repo repo --generate-static-deltas --gpg-homedir=gpg --gpg-sign="$key" > /dev/null
  mkdir -p "$1/summaries"
  cp repo/summary.idx repo/summary.idx.sig "$1/"
  python3 -I - repo/summary.idx <<'PY' | while read -r name; do cp "repo/summaries/$name.gz" "$1/summaries/"; done
import sys
b = open(sys.argv[1], "rb").read()
i = b.index(b"x86_64\0")
# The checksum comes first in the value, aligned to 8.
print(b[(i + 7 + 7) // 8 * 8:][:32].hex())
PY
}
commit run runtime/org.jiro.Platform/x86_64/25.08
commit runtime-fr runtime/org.jiro.Platform.Locale/x86_64/25.08
commit hello-fr runtime/org.jiro.Hello.Locale/x86_64/stable
commit Hello app/org.jiro.Hello/x86_64/stable
commit Greedy app/org.jiro.Greedy/x86_64/stable
publish "$out/repo"
sleep 1
echo "greets better" > Hello/files/share/news
rm Hello/export/share/applications/org.jiro.Hello.quick.desktop
commit Hello app/org.jiro.Hello/x86_64/stable
echo "filesystems=home;" >> Greedy/metadata
commit Greedy app/org.jiro.Greedy/x86_64/stable
publish "$out/newer"
cp -r repo/deltas repo/objects "$out/repo/"
# Only what starts from nothing is used.
find "$out/repo/deltas" -mindepth 2 -maxdepth 2 -name '*-*' -exec rm -r {} +
printf '[Flatpak Repo]\nTitle=arcane test\nUrl=https://10.0.2.2:PORT/\nGPGKey=%s\n' \
  "$(gpg --homedir gpg --export "$key" | base64 -w0)" > "$out/test.flatpakrepo"
gpgconf --homedir gpg --kill all
du -sh "$out"
