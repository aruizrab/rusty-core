#!/usr/bin/env bash
# Check the references to 3GPP documents in the comments of the code, as
# CONTRIBUTING.md defines them: `TS 24.501 §5.5.1.2.4`. The document must be in
# docs/specs/documents.tsv and the clause in docs/specs/clauses. This cannot tell
# whether the clause is the right one. It reads // comments, not block comments, and
# does not check the numbers of tables and figures.
# Usage: scripts/check-specs.sh [directory]
set -euo pipefail
cd "${1:-$(dirname "$0")/..}"

# shellcheck disable=SC2016 # The dollars are Perl's.
git ls-files -z --cached --others --exclude-standard -- '*.rs' | xargs -0 -r perl -e '
  use strict; use warnings; binmode STDERR, ":utf8";
  my (%clauses, $failed);
  open my $list, "<", "docs/specs/documents.tsv" or die "documents.tsv: $!\n";
  while (<$list>) {
    next if /^#/;
    my ($document) = split /\t/;
    open my $file, "<", "docs/specs/clauses/$document.txt" or die "clauses of $document: $!\n";
    chomp(my @numbers = <$file>);
    $clauses{$document} = { map { $_ => 1 } @numbers };
  }

  for my $path (@ARGV) {
    open my $code, "<:encoding(UTF-8)", $path or die "$path: $!\n";
    # A clause without a document belongs to the last one named in the same
    # comment, or else to the first one that the head of the file names, which is
    # its first //! comment.
    my ($head, $named, $open, $in_head, $past_head) = (undef, undef, 0, 0, 0);
    while (my $line = <$code>) {
      my $fail = sub { print STDERR "$path:$.: $_[0]\n"; $failed = 1 };
      my ($before, $mark, $text) = $line =~ m{^(.*?)(?<!:)//([/!]?)(.*)};
      my $inner = defined $mark && $mark eq "!";
      $past_head = 1 if $in_head && !$inner;
      $in_head = $inner && !$past_head;
      if (!defined $text) { ($named, $open) = (undef, 0); next }
      ($named, $open) = (undef, 0) if $before =~ /\S/; # A comment after code stands alone.
      $fail->("write a reference as TS 24.501 \x{a7}5.5.1")
        if $text =~ /\bT[SR]\s*\d{5}|\bT[SR]\d|\bT[SR] \d\d\.\d{3}(?:-\d+)?,? (?:v?\d+\.\d|(?:sub)?(?:clause|section))|\b(?:sub)?(?:clause|section)s? (?:\d+|[A-Z]{1,2})\.\d/i
        || $text =~ /\x{a7}(?![A-Z0-9])|\x{a7}[A-Z0-9][\w.]*(?:[-\x{2013}]\d|(?:,| to| and| or) \d+\.\d| (?:of|in) T[SR]\b)/;
      $text =~ s/^\s*/TS / if $open && $text =~ /^\s*\d\d\.\d{3}\b/;
      $open = $text =~ /\bT[SR]\s*$/;
      while ($text =~ /\bT[SR] (\d\d\.\d{3}(?:-\d+)?)|\b(RFC \d+|X\.\d{3})|(?:\x{a7}|\b[Aa]nnex )([A-Z0-9][A-Za-z0-9]*(?:\.[A-Za-z0-9]+)*)/g) {
        if (defined $1) {
          $named = $1;
          $head //= $1 if $in_head;
          $fail->("TS $1 is not in docs/specs/documents.tsv") unless $clauses{$1};
        } elsif (defined $2) {
          $named = $2;
        } else {
          my ($clause, $document) = ($3, $named // $head);
          if (!defined $document) { $fail->("\x{a7}$clause does not say of which document") }
          elsif ($clauses{$document}) {
            $fail->("TS $document has no clause $clause") unless $clauses{$document}{$clause};
          }
        }
      }
    }
  }
  exit($failed ? 1 : 0);
' --
