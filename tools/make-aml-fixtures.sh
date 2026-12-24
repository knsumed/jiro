#!/usr/bin/env bash
# Compiles tests/acpi/*.asl into the tables jinxed's tests read
# (jinxed/src/acpi/fixtures/*.aml), and asks ACPICA's own interpreter that
# ops.asl finds nothing wrong with itself. Needs acpica-tools.
#   -oa -of: the operations stay in the code instead of their results.
set -euo pipefail
cd "$(dirname "$0")/.."
out=jinxed/src/acpi/fixtures
for f in tests/acpi/*.asl; do
  iasl -oa -of -p "$out/$(basename "$f" .asl)" "$f" >/dev/null 2>build/iasl.log || { cat build/iasl.log; exit 1; }
done
acpiexec -b 'execute \MAIN' $out/ops.aml 2>&1 | grep -q '\[Integer\] = 0000000000000000' || { echo "ops.asl: ACPICA does not agree"; exit 1; }
ls -l $out
