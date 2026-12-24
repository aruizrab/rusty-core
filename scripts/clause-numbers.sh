#!/usr/bin/env bash
# Print the clause numbers in the table of contents of a 3GPP document, one per
# line and without titles. Usage: scripts/clause-numbers.sh <text of the document>
set -euo pipefail

# A long title wraps, so the line with the number may have no dots and no page.
perl -ne '
  push @lines, $_;
  if (/\.{4,}\s*\d+\s*$/) { $first //= $#lines; $last = $#lines }
  END {
    defined $first or die "error: no table of contents\n";
    for (@lines[$first .. $last]) {
      print "$1\n" if /^Annex ([A-Z]+)\b/
        || /^(\d{1,2}[A-Za-z]?(?:\.\d+[A-Za-z]*)*)\s+\S/
        || /^([A-Z]{1,2}(?:\.\d+[A-Za-z]*)+)\s+\S/;
    }
  }' "$1" | LC_ALL=C sort -uV
