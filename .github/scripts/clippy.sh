#!/usr/bin/env bash
# Runs clippy with the arguments given and, when it fails, repeats its
# errors as workflow annotations: one per error (its message and the lines
# after it, where its location is), then one with the last lines of the
# output. Annotations are shown on the run page without opening the log,
# which needs a signed-in reader.
#
# GitHub drops an annotation without a word: one with a comma or a colon in
# its title, a long one, and one whose line is not valid UTF-8 — a compiler
# message with a box-drawing character cut in half makes one. So the text
# is reduced to ASCII first and cut only after that, and stays short.
#
#   bash .github/scripts/clippy.sh --all-targets --locked -- -D warnings

set -u

log=$(mktemp)
status=0
cargo clippy "$@" > "$log" 2>&1 || status=$?
cat "$log"
if [ "$status" -ne 0 ]; then
  tr -d '\200-\377' < "$log" | LC_ALL=C awk '
    function flush() { if (text != "") print "::error title=clippy::" text; text = "" }
    {
      line = substr($0, 1, 160)
      gsub(/%/, "%25", line)
      n++
      last[n % 4] = line
    }
    # The summary lines ("could not compile") are left to the last lines.
    /^error/ && !/could not compile/ { flush(); text = line; after = 2; next }
    after > 0 && $0 != "" { after--; text = text "%0A" line }
    END {
      flush()
      for (i = n - 3; i <= n; i++) {
        if (i > 0) tail_text = tail_text (tail_text == "" ? "" : "%0A") last[i % 4]
      }
      if (tail_text != "") print "::error title=clippy last lines::" tail_text
    }'
fi
rm -f "$log"
exit "$status"
