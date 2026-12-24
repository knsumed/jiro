#!/usr/bin/env bash
# Makes root/arcane/system/xkb/*.xkb, the keymaps Wayland clients get, with
# xkbcomp and xkeyboard-config (package x11-xkb-utils). keys.xkb is the part
# all layouts share (key codes, types, compatibility); us.xkb and the others
# only the symbols: jinxed sends one after the other as one keymap.
set -euo pipefail
cd "$(dirname "$0")/.."
out=root/arcane/system/xkb
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
for l in us uk:gb fr de es; do
  name=${l%:*} xkb=${l#*:}
  echo "xkb_keymap { xkb_keycodes { include \"evdev+aliases(qwerty)\" }; xkb_types { include \"complete\" };
    xkb_compat { include \"complete\" }; xkb_symbols { include \"pc+$xkb+inet(evdev)\" }; };" > "$tmp/in"
  xkbcomp -w0 -xkb "$tmp/in" "$tmp/all"
  awk '/^xkb_symbols/ {exit} {print}' "$tmp/all" > "$tmp/keys"
  if [ "$name" = us ]; then cp "$tmp/keys" "$out/keys.xkb"; fi
  cmp "$tmp/keys" "$out/keys.xkb"
  # Without the columns' padding.
  awk '/^xkb_symbols/ {on = 1} on' "$tmp/all" | sed -E 's/^ +//; s/ +/ /g' > "$out/$name.xkb"
  # The two together are still that keymap.
  cat "$out/keys.xkb" "$out/$name.xkb" > "$tmp/both"
  xkbcomp -w0 -xkb "$tmp/both" "$tmp/a"
  xkbcomp -w0 -xkb "$tmp/all" "$tmp/b"
  cmp "$tmp/a" "$tmp/b"
done
