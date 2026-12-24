#!/usr/bin/env bash
# Lines of jinxed (the kernel): all of it, and without the unit tests.
cd "$(dirname "$0")/.."
files=$(find jinxed/src -name '*.rs' ! -name tests.rs)
total=$(cat $files jinxed/src/jsh/tests.rs 2>/dev/null | wc -l)
code=0
for f in $files; do
  n=$(awk '/^#\[cfg\(test\)\]/{exit} {n++} END{print n+0}' "$f")
  code=$((code + n))
done
echo "jinxed: $code lines of code ($total with tests)"
