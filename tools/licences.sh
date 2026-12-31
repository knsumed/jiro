#!/usr/bin/env bash
# The licences of what is not arcane's own in its kernel, for the disk: the
# BSD ones want their text with the compiled drivers too. From the comments
# of the sources, each from its first copyright line on.
set -euo pipefail
cd "$(dirname "$0")/.."
echo "arcane is under the licence below. Some of jinxed's drivers were written"
echo "after those of others, whose notices follow."
echo
cat LICENSE
grep -rlE 'Redistribution and use|Permission to use, copy' jinxed/src --include='*.rs' | LC_ALL=C sort | while read -r f; do
  printf '\n==== %s\n\n' "$f"
  awk '/^\/\/[\/!]/ { if (/Copyright/) on = 1; if (on) { sub(/^\/\/[\/!] ?/, ""); print }; next } on { exit }' "$f"
done
printf '\n==== the font of the desktop (jinxed/assets)\n\n'
cat jinxed/assets/ui-font-LICENSE.txt
