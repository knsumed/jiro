#!/usr/bin/env bash
# Builds arcane's Rust programs: every crate in apps/ (one cargo workspace,
# x86_64-unknown-none, linked by jrt/link.ld, see apps/.cargo/config.toml)
# and turns each into OUT/<name>.jx with tools/make-jx.py. A crate can ask
# for a bigger stack in its Cargo.toml:
#   [package.metadata.arcane]
#   stack = 1048576
#   tools/build-apps.sh [OUT]   (default build/root/arcane/system/programs)
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-build/root/arcane/system/programs}
mkdir -p "$out"
(cd apps && cargo build --release --quiet)
for toml in apps/*/Cargo.toml; do
  name=$(basename "$(dirname "$toml")")
  stack=$(python3 -c '
import sys, tomllib
d = tomllib.load(open(sys.argv[1], "rb"))
print(d.get("package", {}).get("metadata", {}).get("arcane", {}).get("stack", 262144))' "$toml")
  python3 tools/make-jx.py "apps/target/x86_64-unknown-none/release/$name" "$out/$name.jx" --stack "$stack"
done
