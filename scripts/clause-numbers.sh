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
    # The contents stop at the fifth level and miss a few clauses above it, so the
    # headings count too, if they are below a clause that is known.
    for (@body) {
      /^\s{0,3}((\d{1,2}[A-Za-z]?|[A-Z]{1,2}(?=\.))((?:\.\d+[A-Za-z]*)*)\.\d+[A-Za-z]*)\s+[A-Z]/ or next;
      $known{$1} = 1 if $known{"$2$3"};
    }
    # A few headings are centered by mistake, or have a title that does not start with
    # a capital, as 3gpp-Sbi-Callback. Take one only where it fills a gap.
    for (@body) {
      /^\s*(((?:\d{1,2}[A-Za-z]?|[A-Z]{1,2})(?:\.\d+[A-Za-z]*)*)\.(\d+))\s+\S/ or next;
      $known{$1} = 1 if $known{"$2." . ($3 - 1)} && $known{"$2." . ($3 + 1)};
    }
    print "$_\n" for keys %known;
  }' "$1" | LC_ALL=C sort -V
