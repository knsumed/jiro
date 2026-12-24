#!/usr/bin/env bash
# Refreshes the seed bootstrap/jlc.jx, the compiled jinx-lang compiler that
# tools/build.sh starts from. Run it after changing programs/jlc.jl:
#   tools/bootstrap.sh          the current seed compiles the new jlc.jl
#   tools/bootstrap.sh stage0   the Rust compiler (jlc/) does, for a first seed
#                               or when the seed cannot compile the new source
# The new seed must compile itself to itself.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p build bootstrap
cc -O2 -Wall -o build/jxrun tools/jxrun.c
if [ "${1:-}" = stage0 ] || [ ! -e bootstrap/jlc.jx ]; then
  (cd jlc && cargo build --release --quiet)
  jlc/target/release/jlc programs/jlc.jl -o build/seed1.jx
else
  build/jxrun bootstrap/jlc.jx programs/jlc.jl build/seed1.jx
fi
build/jxrun build/seed1.jx programs/jlc.jl build/seed2.jx
build/jxrun build/seed2.jx programs/jlc.jl build/seed3.jx
if ! cmp -s build/seed2.jx build/seed3.jx; then
  echo "error: the new jlc does not compile itself to itself" >&2
  exit 1
fi
cp build/seed2.jx bootstrap/jlc.jx
echo "bootstrap/jlc.jx: $(stat -c %s bootstrap/jlc.jx) bytes"
