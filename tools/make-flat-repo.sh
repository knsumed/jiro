#!/usr/bin/env bash
# Makes the small Flatpak repository flat is tested with, into the new
# folder OUT: one application, its runtime, and a key made for it and
# forgotten. Needs flatpak, ostree and gpg. The one in tests/net/flat came
# from it; to change it, move that away and run this again.
#   tools/make-flat-repo.sh OUT
set -euo pipefail
out=$(realpath -m "${1:?usage: tools/make-flat-repo.sh OUT}")
mkdir "$out"
work=$(mktemp -d)
echo "working in $work (yours to delete)"
cd "$work"
mkdir -p app/files/bin app/files/share app/export run/files/lib
mkdir -m 700 gpg
gpg --homedir gpg --batch --quiet --passphrase '' --quick-gen-key 'arcane flat test' rsa2048 sign never
key=$(gpg --homedir gpg --list-keys --with-colons | awk -F: '/^fpr/ {print $10; exit}')

printf '[Application]\nname=org.jiro.Hello\nruntime=org.jiro.Platform/x86_64/25.08\ncommand=hello\n' > app/metadata
printf '#!/bin/sh\necho hello from a flatpak\n' > app/files/bin/hello
chmod +x app/files/bin/hello
ln -s hello app/files/bin/hi
seq 1 2000 > app/files/share/one
cp app/files/share/one app/files/share/two
: > app/files/share/empty
printf '[Runtime]\nname=org.jiro.Platform\n' > run/metadata
seq 1 300 > run/files/lib/small
# Too large for a delta: it is downloaded by itself.
head -c 5242880 /dev/zero | tr '\0' x > run/files/lib/big

export HOME=$work
ostree init --repo=repo --mode=archive --collection-id=org.jiro.Test
for ref in app:app/org.jiro.Hello/x86_64/stable run:runtime/org.jiro.Platform/x86_64/25.08; do
  ostree commit --repo=repo --branch="${ref#*:}" --tree=dir="${ref%%:*}" --owner-uid=0 --owner-gid=0 --no-xattrs \
    --add-metadata-string=xa.metadata="$(cat "${ref%%:*}/metadata")
" --gpg-homedir=gpg --gpg-sign="$key" --subject=test > /dev/null
done
flatpak build-update-repo repo --generate-static-deltas --no-update-appstream --gpg-homedir=gpg --gpg-sign="$key" > /dev/null
mkdir "$out/repo"
cp -r repo/summary.idx repo/summary.idx.sig repo/summaries repo/deltas repo/objects "$out/repo/"
printf '[Flatpak Repo]\nTitle=arcane test\nUrl=https://10.0.2.2:PORT/\nGPGKey=%s\n' \
  "$(gpg --homedir gpg --export "$key" | base64 -w0)" > "$out/test.flatpakrepo"
gpgconf --homedir gpg --kill all
du -sh "$out"
