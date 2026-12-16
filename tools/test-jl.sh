#!/usr/bin/env bash
# Tests stage 1 of the jiro-lang compiler (programs/jlc.jl) against stage 0
# (jlc/, in Rust), on the host with build/jxrun:
#  1. every good program compiles to the same bytes with both stages, and
#     prints its .out file when it has one
#  2. the fixpoint: stage 1 compiling itself gives itself
#  3. every bad program gives the same message (file:line:column: ...) and
#     exit code 1 with both stages
#  4. a missing input and bad arguments are refused
set -u
cd "$(dirname "$0")/.."
ok=1
out=build/test-jl
rm -rf "$out" && mkdir -p "$out"

(cd jlc && cargo build --release --quiet) || { echo "FAIL: stage 0 build"; exit 1; }
cc -O2 -Wall -o build/jxrun tools/jxrun.c || { echo "FAIL: jxrun build"; exit 1; }
jlc/target/release/jlc programs/jlc.jl -o "$out/jlc1.jx" || { echo "FAIL: stage 0 cannot compile jlc.jl"; exit 1; }
stage1() { build/jxrun "$out/jlc1.jx" "$@"; }

for src in programs/*.jl tests/jl/good/*.jl tests/hostile/*.jl; do
  [ -e "$src" ] || continue
  b=$(basename "$src" .jl)
  jlc/target/release/jlc "$src" -o "$out/$b.0.jx"
  stage1 "$src" "$out/$b.1.jx"
  if cmp -s "$out/$b.0.jx" "$out/$b.1.jx"; then echo "PASS [same] $src"
  else echo "FAIL [same] $src: stage 1 output differs from stage 0"; ok=0; fi
  if [ -e "${src%.jl}.out" ]; then
    if build/jxrun "$out/$b.1.jx" | cmp -s - "${src%.jl}.out"; then echo "PASS [runs] $src prints ${src%.jl}.out"
    else echo "FAIL [runs] $src: output differs from ${src%.jl}.out"; ok=0; fi
  fi
done

stage1 programs/jlc.jl "$out/jlc2.jx"
if cmp -s "$out/jlc1.jx" "$out/jlc2.jx"; then echo "PASS [fixpoint] stage 1 compiles itself to itself"
else echo "FAIL [fixpoint] jlc1 != jlc2"; ok=0; fi

for src in tests/jl/bad/*.jl; do
  want=$(jlc/target/release/jlc "$src" -o "$out/bad.jx" 2>&1); w=$?
  got=$(stage1 "$src" "$out/bad.jx" 2>&1); g=$?
  if [ "$w" = 1 ] && [ "$g" = 1 ] && [ "$want" = "$got" ]; then echo "PASS [bad] $got"
  else echo "FAIL [bad] $src: stage 0 said '$want' ($w), stage 1 said '$got' ($g)"; ok=0; fi
done

got=$(stage1 nope.jl "$out/x.jx"); g=$?
if [ "$g" = 1 ] && [ "$got" = "jlc: cannot read nope.jl" ]; then echo "PASS [args] $got"
else echo "FAIL [args] missing input: '$got' ($g)"; ok=0; fi
got=$(stage1 programs/hello.jl); g=$?
if [ "$g" = 2 ] && [ "$got" = "usage: jlc <input.jl> <output.jx>" ]; then echo "PASS [args] $got"
else echo "FAIL [args] one argument: '$got' ($g)"; ok=0; fi

[ "$ok" = 1 ]
