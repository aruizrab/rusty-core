#!/usr/bin/env bash
# Print the clause numbers of a 3GPP document, one per line and without titles.
# Usage: scripts/clause-numbers.sh <text of the document>
set -euo pipefail

perl -ne '
  push @lines, $_;
  if (/\.{4,}\s*\d+\s*$/) { $first //= $#lines; $last = $#lines }
  END {
    defined $first or die "error: no table of contents\n";
    # A long title wraps, so the line with the number may have no dots and no page.
    for (@lines[$first .. $last]) {
      $known{$1} = 1 if /^Annex ([A-Z]+)\b/
        || /^(\d{1,2}[A-Za-z]?(?:\.\d+[A-Za-z]*)*)\s+\S/
        || /^([A-Z]{1,2}(?:\.\d+[A-Za-z]*)+)\s+\S/;
    }
    my @body = @lines[$last + 1 .. $#lines];
    # The contents stop at the fifth level, so deeper clauses come from the headings.
    for (@body) {
      $known{$1} = 1 if /^(\d{1,2}[A-Za-z]?(?:\.\d+[A-Za-z]*){2,})\s{3,}[A-Z]/;
    }
    # A few headings are centered by mistake. Take one only where it fills a gap.
    for (@body) {
      /^\s+((\d{1,2}[A-Za-z]?(?:\.\d+[A-Za-z]*)+)\.(\d+))\s+[A-Z]/ or next;
      $known{$1} = 1 if $known{"$2." . ($3 - 1)} && $known{"$2." . ($3 + 1)};
    }
    print "$_\n" for keys %known;
  }' "$1" | LC_ALL=C sort -V
