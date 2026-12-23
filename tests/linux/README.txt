Test programs for Linux programs on jiro (M17). MIT, like jiro.

tools/build-linux-tests.sh builds them with musl-gcc -static-pie (and the
Rust one with Rust's x86_64-unknown-linux-musl target); the "linux" session
of tools/test-boot.sh runs them in jiro. They are not on jiro's own disk.

glibc/ holds programs built against the host's glibc (gcc), and i386/ a
32-bit one built with gcc -m32 (static PIE and against the i386 glibc);
the "linux-gnu" session runs them, with attack3 (32-bit support attacked).

programs/ holds what the "programs-linux" session makes everyday programs do
(coreutils, tar, rsync, perl, sqlite, gcc, make, git, Python, Node...): the
packages of tools/programs.lock, as Alpine made them.
