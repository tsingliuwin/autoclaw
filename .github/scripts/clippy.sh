#!/usr/bin/env bash
# Runs clippy with the arguments given and, when it fails, repeats the
# first finding as a workflow annotation. Annotations are shown on the run
# page without opening the log, which needs a signed-in reader.
#
#   bash .github/scripts/clippy.sh --all-targets --locked -- -D warnings

set -u

log=$(mktemp)
status=0
cargo clippy "$@" > "$log" 2>&1 || status=$?
cat "$log"
if [ "$status" -ne 0 ]; then
  # From the first line that starts an error: 24 lines, joined with encoded
  # newlines into one annotation; `%` is encoded first.
  awk '/^error/ { found = 1 } found' "$log" | head -n 24 | sed 's/%/%25/g' \
    | awk 'BEGIN { ORS = "" } NR > 1 { printf "%%0A" } { print } END { print "" }' \
    | sed 's/^/::error title=clippy::/'
fi
rm -f "$log"
exit "$status"
