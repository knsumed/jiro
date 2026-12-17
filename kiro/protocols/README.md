# Wayland protocol files

These are the official protocol descriptions from freedesktop.org, copied
here unchanged:

- `wayland.xml` — the core protocol, from wayland 1.26;
- `xdg-shell.xml` and `xdg-decoration-unstable-v1.xml` — from wayland-protocols.

kiro does not use them at run time: `kiro/build.rs` reads every `*.xml`
here when kiro is built and turns it into the tables of `kiro/src/wl/proto.rs`
(interfaces, opcodes, argument types, enum values).

To update, replace the files with newer upstream ones (or add new ones);
`tools/update-wayland.sh` (to be written) will do it. Do not edit them by hand.

Licence: `wayland.xml` and the wayland-protocols files are under the
MIT-style licence stated at the top of each file.
