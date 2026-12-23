#!/usr/bin/env bash
# Print the issue numbers that a pull request body, read from stdin, will close.
set -euo pipefail

sed 's/<!--.*-->//g' |
  { grep -oiE '\b(close[sd]?|fix(e[sd])?|resolve[sd]?):? +#[0-9]+' || true; } |
  { grep -oE '[0-9]+$' || true; } |
  sort -un
