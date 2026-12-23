#!/usr/bin/env bash
# Runs clippy with the arguments given and, when it fails, repeats the
# first finding and the last lines of its output as workflow annotations.
# Annotations are shown on the run page without opening the log, which
# needs a signed-in reader; a message may be at most 4 KB, so both are cut.
#
#   bash .github/scripts/clippy.sh --all-targets --locked -- -D warnings

set -u

# The lines on standard input as one annotation: `%` encoded, the lines
# joined with encoded newlines.
annotate() {
  sed 's/%/%25/g' \
    | awk 'BEGIN { ORS = "" } NR > 1 { printf "%%0A" } { print } END { print "" }' \
    | sed "s/^/::error title=$1::/"
}

log=$(mktemp)
status=0
cargo clippy "$@" > "$log" 2>&1 || status=$?
cat "$log"
if [ "$status" -ne 0 ]; then
  # From the first line that starts an error.
  awk '/^error/ { found = 1 } found' "$log" | head -c 3000 | annotate "clippy first finding"
  # Usually the line that names the crate and the number of errors.
  tail -n 4 "$log" | head -c 800 | annotate "clippy last lines"
fi
rm -f "$log"
exit "$status"
