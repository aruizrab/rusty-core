#!/usr/bin/env bash
# Tests for the pull request scripts that need no network.
set -euo pipefail
cd "$(dirname "$0")/.."

expect() { # name, expected, actual
  if [[ $2 != "$3" ]]; then
    echo "FAIL $1: expected '$2', got '$3'" >&2
    exit 1
  fi
  echo "ok   $1"
}
linked() { scripts/linked-issues.sh <<<"$1" | paste -sd ' '; }
policy() { # title, body, author, fork
  if PR_TITLE=$1 PR_BODY=$2 PR_AUTHOR=$3 PR_IS_FORK=$4 BASE_SHA=${5:-HEAD} HEAD_SHA=HEAD \
    scripts/check-pull-request.sh >/dev/null; then echo pass; else echo fail; fi
}

expect "links are found, sorted and unique" "3 12" "$(linked $'Closes #12\nfixes #3, resolved: #12')"
expect "a mention is not a link" "" "$(linked 'See #4')"
expect "the unfilled template is not a link" "" "$(linked 'Closes #')"
expect "commented links are ignored" "" "$(linked '<!-- Closes #1 -->')"
expect "a good pull request passes" pass "$(policy 'feat(amf): add x' 'Closes #1' alex false)"
expect "a bad title fails" fail "$(policy 'Add x' 'Closes #1' alex false)"
expect "a missing issue fails" fail "$(policy 'fix: x' '' alex false)"
expect "dependabot needs no issue" pass "$(policy 'build: bump x' '' 'dependabot[bot]' false)"

specs=$(mktemp -d)
mkdir -p "$specs/docs/specs/clauses"
printf '# comment\n24.501\t17.0.0\t-\n33.501\t17.0.0\t-\n' >"$specs/docs/specs/documents.tsv"
printf '5.4\n5.4.1\n' >"$specs/docs/specs/clauses/24.501.txt"
printf 'A\nA.7\n6.1\n' >"$specs/docs/specs/clauses/33.501.txt"
git -C "$specs" init -q
cites() { # code
  printf '%b\n' "$1" >"$specs/code.rs"
  if scripts/check-specs.sh "$specs" 2>/dev/null; then echo pass; else echo fail; fi
}
expect "a clause that exists passes" pass "$(cites '// TS 24.501 §5.4.1, §5.4 b')"
expect "a clause that does not exist fails" fail "$(cites '// TS 24.501 §5.4.2')"
expect "a later clause is checked too" fail "$(cites '// TS 24.501 §5.4.1, §5.5')"
expect "an annex and its part pass" pass "$(cites '// TS 33.501 Annex A, §A.7')"
expect "a document that is not listed fails" fail "$(cites '// TS 23.501 §5.4')"
expect "a clause without a document fails" fail "$(cites '// See §5.4')"
expect "the head of the file names the document" pass "$(cites '//! TS 24.501\nfn a() {} // §5.4')"
expect "another comment does not" fail "$(cites '// TS 24.501\nfn a() {} // §5.4')"
expect "a reference may wrap" pass "$(cites '// TS 24.501 and TS\n// 33.501 §6.1')"
expect "other standards are not checked" pass "$(cites '// TS 24.501, RFC 3720 §B.4')"
expect "another form fails" fail "$(cites '// TS 24.501 clause 5.4')"
while read -r form; do
  expect "the form '$form' fails" fail "$(cites "// $form")"
done <<'EOF'
TS 24.501 § 5.4
TS 24.501 subclause 5.4
TS 24.501 §5.4, see section A.7
TS 24.501, 5.4
TS 24.501 §5.4-5.4.1
TS 24.501 §5.4 to 5.4.1
TS 24.501 §5.4, 5.4.1
TS 33.501 annex B
TS 24.501, or §6.1 of TS 33.501
EOF
expect "only the first inner comment is the head" fail "$(cites '//! Text\nmod a {\n//! TS 24.501\n}\n// §5.4')"
expect "clause numbers come from contents and headings" "4 4.1 4.1.1 4.1.1.1 4.1.2 4.1.3 4.1.4 4.1.5 4.1.6 4.1.7 4.2 5 A A.1 A.2 A.3 A.4" "$(
  scripts/clause-numbers.sh <(
    printf '%s\n' 'Contents' '4 General ........ 7' '4.1   A long title that goes on' '   and on ....... 8' \
      '4.1.1   One ....... 8' '4.1.3   Three ....... 8' '4.1.7   Seven ....... 8' '4.1.5   Five ....... 8' '5     More ....... 9' \
      'Annex A (normative): Codes ....... 10' 'A.1   Part ....... 10' 'A.4   Part ....... 10' '6 Not a heading' \
      '4.1.1.1   Deep' '      4.1.2 Centered' '  4.1.4 One space' '4.1.6   3gpp-Header' '      4.1.9 Not in a gap' \
      '4.2   Two parts' 'A.2   Annex' 'A.3 One space' '9.9.9   Below nothing'
  ) | paste -sd ' '
)"

repo=$(mktemp -d)
trap 'rm -rf "$repo" "$specs"' EXIT
cp -R scripts "$repo/"
cd "$repo"
git init -q
git config user.name Dev
git config user.email dev@example.com
git config commit.gpgsign false
git commit -q --allow-empty -m base
base=$(git rev-parse HEAD)
git commit -q --allow-empty --signoff -m signed
expect "a signed-off fork commit passes" pass "$(policy 'fix: x' 'Closes #1' dev true "$base")"
git commit -q --allow-empty -m unsigned
expect "an unsigned fork commit fails" fail "$(policy 'fix: x' 'Closes #1' dev true "$base")"
