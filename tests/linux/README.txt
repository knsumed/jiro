Test programs for Linux programs on jiro (M17). MIT, like jiro.

tools/build-linux-tests.sh builds them with musl-gcc -static-pie (and the
Rust one with Rust's x86_64-unknown-linux-musl target); the "linux" session
of tools/test-boot.sh runs them in jiro. They are not on jiro's own disk.
