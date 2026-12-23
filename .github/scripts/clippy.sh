#!/usr/bin/env bash
# Runs clippy with the arguments given and, when it fails, repeats its
# errors as workflow annotations: each error's message and the place it
# points to, in pieces, then the last lines of the output. Annotations are
# shown on the run page without opening the log, which needs a signed-in
# reader. GitHub drops a long annotation (one of 3000 bytes did not appear,
# one of 800 did), so every piece stays small.
#
#   bash .github/scripts/clippy.sh --all-targets --locked -- -D warnings

set -u

# The text on standard input as one annotation: `%` encoded, the lines
# joined with encoded newlines. Nothing is printed for empty input.
annotate() {
  text=$(sed 's/%/%25/g' \
    | awk 'BEGIN { ORS = "" } NR > 1 { printf "%%0A" } { print } END { print "" }')
  if [ -n "$text" ]; then
    printf '::error title=%s::%s\n' "$1" "$text"
  fi
}

log=$(mktemp)
errors=$(mktemp)
status=0
cargo clippy "$@" > "$log" 2>&1 || status=$?
cat "$log"
if [ "$status" -ne 0 ]; then
  # Every error with the three lines after it, where its location is.
  grep -a -A 3 '^error' "$log" > "$errors"
  for piece in 1 2 3 4 5; do
    start=$(( (piece - 1) * 700 + 1 ))
    tail -c +"$start" "$errors" | head -c 700 | annotate "clippy errors, part $piece"
  done
  # Usually the line that names the crate and the number of errors.
  tail -n 4 "$log" | head -c 800 | annotate "clippy, last lines"
fi
rm -f "$log" "$errors"
exit "$status"
