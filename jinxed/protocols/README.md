# Wayland protocol files

These are the official protocol descriptions from freedesktop.org, copied
here unchanged:

- `wayland.xml` — the core protocol, from wayland 1.26;
- `xdg-shell.xml`, `xdg-decoration-unstable-v1.xml`, `viewporter.xml` and
  `linux-dmabuf-v1.xml` — from wayland-protocols.

`kde-server-decoration.xml` is arcane's own description of KDE's older protocol
(GTK knows no other to leave the window's frame to the desktop).

jinxed does not use them at run time: `jinxed/build.rs` reads every `*.xml`
here when jinxed is built and turns it into the tables of `jinxed/src/wl/proto.rs`
(interfaces, opcodes, argument types, enum values).

To update, run `tools/update-wayland.sh --latest`. Do not edit them by hand.

Licence: `wayland.xml` and the wayland-protocols files are under the
MIT-style licence stated at the top of each file.
