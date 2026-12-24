#!/usr/bin/env bash
# Runs the command given. When it fails, the last lines of its output are
# repeated as one annotation, which the run page shows without the log,
# which needs a signed-in reader.
#
# GitHub drops an annotation without a word when its title has a comma or a
# colon, when it is long, or when its line is not valid UTF-8 — a compiler
# message with a box-drawing character cut in half makes one. So the lines
# are reduced to ASCII first, cut short only after that, and kept few.
#
#   bash .github/scripts/run-with-tail.sh <command> [arguments...]

set -u

log=$(mktemp)
"$@" 2>&1 | tee "$log"
status=${PIPESTATUS[0]}

if [ "$status" -ne 0 ]; then
  tail=$(tail -n 12 "$log" | tr -d '\200-\377' | cut -c1-160 | sed 's/%/%25/g' | awk 'BEGIN { ORS = "%0A" } { print }')
  echo "::error title=last lines of the output::$tail"
fi
rm -f "$log"
exit "$status"
