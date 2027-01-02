#!/usr/bin/env bash
# Tests for the scripts that need no network.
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

scale() { # commit, and instructions if they and the traffic were measured
  jq -nc --arg commit "$1" --argjson counted "${2:-null}" '{phones: {microseconds_per_phone: 300, kibibytes_per_phone: 18.5},
    messages: {messages_per_phone: 46}, scheduler: {inputs_per_second: 4000000},
    recorded: ({microseconds_per_phone: 380, kibibytes_per_phone: 19.5}
      + if $counted then {instructions_per_phone: $counted} else {} end),
    traffic: (if $counted then {instructions_per_packet: 143000, mebibytes_at_peak: 51.5} else null end),
    $commit, date: "2026-12-25T04:00:00+00:00", processor: "A"}'
}
times='2026-12-25 | 300 µs | 380 µs'
rest='18.5 KiB | 19.5 KiB | 46 | 4000000'
expect "the newest measurement comes first" "| 2222222 | $times | 6300000 | $rest | 143000 | 51.5 MiB | A |
| 1111111 | $times |  | $rest |  |  | A |" "$({ scale 11111111; scale 22222222 6300000; } | scripts/scale-table.sh | tail -n +3)"

# shellcheck disable=SC2317,SC2329 # The script under test calls them.
history() { # each file: its time, a branch, a repository, and its lines (date and commit, "broken" if it cannot be read)
  local files
  files=$(printf '%s\n' "$@")
  export files
  gh() {
    if [[ $2 == */zip ]]; then
      local id=${2%/zip}
      sed -n "${id##*/}p" <<<"$files" | cut -d ' ' -f 4-
    else
      jq -rR -n "{artifacts: [inputs | split(\" \") | {id: input_line_number, created_at: .[0], expired: false,
        workflow_run: {head_branch: .[1], repository_id: 1, head_repository_id: (.[2] | tonumber)}}]} | $4" <<<"$files"
    fi
  }
  unzip() {
    ! grep -q broken "$2" && tr ' ' '\n' <"$2" | jq -cR 'split("/") | {date: .[0], commit: .[1]}'
  }
  export -f gh unzip
  { REPOSITORY=a/b scripts/scale-history.sh 2>/dev/null || echo refused; } | { jq -r .commit 2>/dev/null || echo refused; } | paste -sd ,
  unset -f gh unzip
  unset files
}
expect "a line that the newest history lacks is not lost" "a,b,c" "$(history "1 main 1 1/a" "2 main 1 1/a 2/b" "3 main 1 1/a 3/c")"
expect "a branch or a fork cannot change the history" "a" "$(history "1 main 1 1/a" "2 other 1 2/b" "3 main 2 3/c")"
expect "a history that cannot be read is left out" "a" "$(history "1 main 1 1/a" "2 main 1 broken")"
expect "but not all of them" "refused" "$(history "1 main 1 broken" "2 main 1 broken")"
expect "without any history there is nothing" "" "$(history "1 other 1 1/a")"
expect "the newest twenty are enough" "$(seq -s , 2 21)" "$(mapfile -t many < <(for i in {10..30}; do echo "$i main 1 $i/$((i - 9))"; done); history "${many[@]}")"

# The names are the same for two runs of a pull request, but not for two of main, or for a draft and what it becomes.
groups() { # the groups that ci.yml has, or those that it should have
  local job
  if [[ $1 == has ]]; then
    grep -A 2 'concurrency:' .github/workflows/ci.yml | grep -v '^--'
  else
    for job in $(sed -n 's/^    needs: \[\(.*, .*\)\]$/\1/p' .github/workflows/ci.yml | tr -d ,); do
      printf '    concurrency:\n      group: ci-%s-%s-%s\n      cancel-in-progress: true\n' "$job" \
        "\${{ github.event.pull_request.number || github.run_id }}" "\${{ github.event.pull_request.draft }}"
    done
  fi
}
expect "a new run cancels each job that ci needs, and only for the same pull request" "$(groups should)" "$(groups has)"

goals=$(mktemp)
milestones() { # text below the heading
  printf '# Goals\n\n## Milestones\n%b\n## Rules\n\n### No milestone\n' "$1" >"$goals"
  scripts/sync-milestones.sh --print "$goals" 2>/dev/null | jq -r '"\(.title): \(.description | split("\n")[0])"' || echo refused
}
expect "milestones end at the next chapter" $'One: Text\nTwo: More' "$(milestones 'Intro\n\n### One\n\nText\n\n### Two\n\nMore\n')"
expect "a relative link in a milestone is refused" refused "$(milestones '\n### One\n\n[here](x.md)\n')"
expect "a file without milestones is refused" refused "$(milestones 'Intro\n')"
expect "the milestones in the goals can be copied" 29 "$(scripts/sync-milestones.sh --print | wc -l)"
# shellcheck disable=SC2317,SC2329 # The script under test calls it.
gh() { # stands in for GitHub, which has the first milestone and one that is not in the file
  if [[ $* == *per_page* ]]; then
    scripts/sync-milestones.sh --print | jq -s '[.[0] + {number: 7, state: "open"}, {title: "Old", number: 8, state: "open"}]'
  else
    cat >/dev/null
    echo "$3 $4 $5" >>"$calls"
  fi
}
calls=$(mktemp)
export calls
export -f gh
synced=$(GH_REPO=a/b scripts/sync-milestones.sh)
unset -f gh
expect "a milestone is updated if it exists and created if not" "1 -X PATCH repos/a/b/milestones/7,28 -X POST repos/a/b/milestones" \
  "$(sort "$calls" | uniq -c | sed 's/^ *//' | paste -sd ,)"
expect "a milestone that is not in the file is reported" "::warning::Old is not in docs/goals.md. Was it renamed there?" "$(grep :: <<<"$synced")"
rm "$goals" "$calls"

labelled() { # state, labels, comments as author:id:body: what the check writes
  # shellcheck disable=SC2317,SC2329 # The script under test calls it.
  gh() {
    if [[ $* == *'-X '* ]]; then
      local call="$*" method path
      method=${call#*-X } path=${method#* }
      method=${method%% *} path=${path%% *}
      echo "$method ${path#repos/a/b/issues/}" >&3
      if [[ $method == DELETE ]]; then
        [[ -z ${refused:-} ]] || { echo "gh: refused (HTTP $refused)" >&2; return 1; }
        return 0
      fi
      [[ ${*: -1} == 'body=<!-- issue-labels -->'* ]] || echo "no marker" >&3
      grep '^- ' <<<"${*: -1}" | tr -d '`' | cut -d' ' -f2- >&3
    elif [[ $2 == --paginate ]]; then
      jq -nc --arg all "$comments" '[$all | split(";")[] | split(":") | {user: {login: .[0]}, id: (.[1] | tonumber), body: .[2]}]' |
        jq -r "${*: -1}"
    else
      jq -nc --arg state "$state" --arg labels "$labels" --argjson pr "${pr:-false}" \
        '{$state, labels: [$labels | split(" ")[] | {name: .}]} + if $pr then {pull_request: {}} else {} end'
    fi
  }
  export -f gh
  local -x state=$1 labels=$2 comments=${3:-}
  { GH_REPO=a/b bash -c 'scripts/check-issue-labels.sh 1' || echo failed >&3; } 3>&1 2>/dev/null | paste -sd ';'
  unset -f gh
}
ours='github-actions[bot]:7:<!-- issue-labels -->'
others='somebody:8:<!-- issue-labels -->;github-actions[bot]:9:a report'
complete='status:ready type:bug priority:low area:amf area:smf'
expect "an issue in triage may lack labels" "" "$(labelled open status:triage)"
expect "also while the old status is still there" "" "$(labelled open 'status:ready status:triage')"
expect "a complete issue gets no comment" "" "$(labelled open "$complete")"
expect "what is missing is named" "POST 1/comments;exactly one type: label;exactly one priority: label;at least one area: label" \
  "$(labelled open status:ready "$others")"
expect "two types are one too many" "POST 1/comments;exactly one type: label" \
  "$(labelled open 'status:ready type:bug type:docs priority:low area:amf')"
expect "so are two priorities" "POST 1/comments;exactly one priority: label" \
  "$(labelled open 'status:blocked type:bug priority:low priority:high area:amf')"
expect "a label that is nowhere defined is named" "POST 1/comments;a label of .github/labels.json in place of area:gnb" \
  "$(labelled open 'status:ready type:bug priority:low area:amf area:gnb')"
expect "the comment is updated, not repeated" "PATCH comments/7;exactly one priority: label" \
  "$(labelled open 'status:ready type:bug area:amf' "$others;$ours")"
expect "only the own comments go when nothing is missing" "DELETE comments/7;DELETE comments/6" \
  "$(labelled open "$complete" "$others;$ours;github-actions[bot]:6:<!-- issue-labels -->")"
expect "a second comment of another run goes" "PATCH comments/7;exactly one priority: label;DELETE comments/6" \
  "$(labelled open 'status:ready type:bug area:amf' "$ours;github-actions[bot]:6:<!-- issue-labels -->")"
expect "a comment that another run removed is no failure" "DELETE comments/7" \
  "$(refused=404 labelled open "$complete" "$ours")"
expect "but any other refusal is" "DELETE comments/7;failed" "$(refused=403 labelled open "$complete" "$ours")"
expect "an issue without a status is left alone" "" "$(labelled open type:bug)"
expect "a closed issue is left alone" "" "$(labelled closed status:ready)"
expect "so is a pull request" "" "$(pr=true labelled open status:ready)"

tracked() { # action, label: what tracking writes and checks, in this order
  # shellcheck disable=SC2317,SC2329 # The scripts under test call it.
  gh() {
    if [[ $* == *'-X '* ]]; then
      echo wrote >&3
    elif [[ $2 == repos/a/b/issues/1 ]]; then
      echo checked >&3
      [[ -z ${broken:-} ]] || return 1
      echo '{"state": "closed", "labels": []}'
    fi
  }
  export -f gh
  { GH_REPO=a/b scripts/track-issue.sh "$1" 1 "$2" >/dev/null 2>&1 || echo failed >&3; } 3>&1 | paste -sd ';'
  unset -f gh
}
expect "tracking has a new status checked" checked "$(tracked normalize status:ready)"
expect "and one that it sets, once it is set" "wrote;checked" "$(tracked set status:in-review)"
expect "but not a closed issue" "" "$(tracked clear "")"
expect "a check that fails does not fail tracking" "wrote;checked" "$(broken=1 tracked set status:in-review)"

# scripts/set-version.sh changes it in all of them.
named() { grep --only-matching --with-filename --extended-regexp '(tag=|rusty-core:|rusty-core/blob/)v[0-9.]+' "$@" | sed -E 's/:.*v/ v/' | sort -u; }
version=$(sed -nE 's/^tag=(v[0-9.]+).*/\1/p' docs/quick-start.md)
expect "the pages that say how to get a release name the same one" "deploy/batch/job.yaml $version,docs/README.md $version,docs/container.md $version,docs/quick-start.md $version,site/index.html $version" \
  "$(named deploy/batch/job.yaml docs/README.md docs/quick-start.md docs/container.md site/index.html | paste -sd ,)"
# set-version.sh changes the address of such a link, but not its text.
expect "no link to the documentation of a release has the version in its text" "" \
  "$(grep -nE '(\[[^]]*v[0-9][^]]*\]\([^)]*|href="[^"]*)/blob/v[^)"]*/docs/[^)"]*(\)|"[^>]*>[^<]*v[0-9])' README.md docs/README.md docs/quick-start.md docs/container.md site/index.html || true)"
expect "so does the readme" "$version" "$(sed -nE 's/^tag=(v[0-9.]+).*/\1/p' README.md | sort -u)"
# People who only use Rusty Core get a release. Whoever adds a section here says in it why it needs a clone.
builds() { # page...: the sections with a command that clones or builds, in a block of any kind
  awk 'FNR == 1 {inside = 0; heading = "the beginning"} /^ *(```|~~~)/ {inside = !inside} /^## / && !inside {heading = substr($0, 4)}
    inside && /git clone|gh repo clone|cargo |target\/(release|debug)|npm |scripts\/build-|docker build .*rusty-core |compose .*--build/ &&
      !seen[FILENAME, heading]++ {print FILENAME ": " heading}' "$@" | paste -sd ,
}
page=$(mktemp)
for command in 'git clone https://example.org/a' 'cargo build --release' 'target/release/rusty-core sim a.yaml' 'npm run dev' \
  'scripts/build-site.sh' 'docker build --tag rusty-core .' 'docker compose --profile core up --build'; do
  printf '%s\n' '```sh' rusty-core '```' '## Two' '```bash' "$command" '```' >"$page"
  expect "a guide with '$command' is noticed" "$page: Two" "$(builds "$page")"
done
# shellcheck disable=SC2016 # It is Markdown.
printf '%s\n' 'To build it, run `cargo build`.' '```sh' 'rusty-core sim a.yaml' 'docker build --tag my-batch .' '```' >"$page"
expect "one that only uses a release is not" "" "$(builds "$page")"
rm "$page"
mapfile -t pages < <(sed -n '/^## Use it$/,/^## Understand it$/ s,^- \[[^]]*\](\([a-z-]*\.md\)).*,docs/\1,p' docs/README.md)
expect "the guides for users build nothing, except in these sections" \
  "docs/ai-agents.md: Build it from a clone,docs/browser.md: Build it,docs/performance.md: Repeat it,docs/performance.md: Phones that move,docs/performance.md: With limits,docs/performance.md: Packets of phones in real networks,docs/container.md: Build it yourself" \
  "$(builds README.md "${pages[@]}")"

guide=$(mktemp)
follow() { # guide, with ~~~ around its blocks
  tr '~' '`' <<<"$1" >"$guide"
  if scripts/check-quick-start.sh "$guide" >/dev/null 2>&1; then echo pass; else echo fail; fi
}
print=$'~~~sh\nx=1\n~~~\n~~~sh\nprintf "%s\\n" one "[t]*o $x" three\n~~~\n'
expect "a guide that shows what its commands print passes" pass "$(follow "$print"$'~~~text\none\n[t]*o 1\nthree\n~~~')"
expect "a guide may leave out lines" pass "$(follow "$print"$'~~~text\n...\nthree\n~~~')"
expect "a guide that shows something else fails" fail "$(follow "$print"$'~~~text\none\nto 1\nthree\n~~~')"
expect "a guide that leaves out lines without saying so fails" fail "$(follow "$print"$'~~~text\nthree\n~~~')"
expect "a guide with a command that fails is noticed" fail "$(follow $'~~~sh\nfalse\necho\n~~~')"
expect "a guide with a command that ends the shell fails" fail "$(follow $'~~~sh\nexit 0\n~~~')"
expect "a guide with another kind of block fails" fail "$(follow "$print"$'~~~bash\ntrue\n~~~')"
expect "a guide with an indented block fails" fail "$(follow "$print"$'  ~~~sh\ntrue\n  ~~~')"
expect "a guide with a block in a quote fails" fail "$(follow "$print"$'> ~~~sh\n> true\n> ~~~')"
expect "a guide cannot show a pattern of the shell" fail "$(follow $'~~~sh\necho a\n~~~\n~~~text\n@(a|b)\n~~~')"
expect "a guide with a block that does not end fails" fail "$(follow "$print"$'~~~sh\nfalse')"
expect "a guide without commands fails" fail "$(follow 'Text')"
rm "$guide"

# Releases with two presets, of which a change of the checksums may only add others.
presets=$(mktemp -d)
mkdir -p "$presets"/{scripts,crates/portable/scenario/presets}
cp scripts/check-presets.sh "$presets/scripts"
in_presets() { git -C "$presets" -c user.name=a -c user.email=a@example.org "$@"; }
in_presets init -q
in_presets commit -q --allow-empty -m "Before there were presets"
in_presets tag v0.1.0
printf '%s\n' "1a  a/1" "1b  b/1" >"$presets/crates/portable/scenario/presets/checksums.txt"
in_presets add .
in_presets commit -q -m "The first ones"
in_presets tag v0.2.0-rc.1
checksums() { # lines
  printf '%s\n' "$@" >"$presets/crates/portable/scenario/presets/checksums.txt"
  if "$presets/scripts/check-presets.sh" "$presets" 2>/dev/null; then echo pass; else echo fail; fi
}
expect "presets of a release that stay are fine" pass "$(checksums "1a  a/1" "1b  b/1")"
expect "so are new ones and new versions" pass "$(checksums "1a  a/1" "2a  a/2" "1b  b/1" "1c  c/1")"
expect "a preset of a release cannot change" fail "$(checksums "2a  a/1" "1b  b/1")"
expect "it cannot go away" fail "$(checksums "1a  a/1")"
clone=$(mktemp -d)
git clone -q "file://$presets" "$clone/all" 2>/dev/null
cp "$presets/scripts/check-presets.sh" "$clone/all/scripts"
"$clone/all/scripts/check-presets.sh"
expect "a clone keeps its history" 2 "$(git -C "$clone/all" rev-list --count HEAD)"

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

notes() { # version
  if scripts/release-notes.sh "$1" "$specs/changelog.md" 2>/dev/null; then return; fi
  echo refused
}
printf '%s\n' '# Changelog' '## [Unreleased]' '- Later' '' '## [1.1.0] - 2027-02-01' '' 'Text that' 'wraps.' '' \
  '### Added' '' '- One [file](docs/a.md)' '  and [more](docs/b.md#c), [web](https://example.com/x).' '- Two' \
  '  that runs' '' '  ```sh' '  one' '    two' '' '  # three' \
  '  [0-9](\.[0-9])' '  ```` ' '  and goes' '  on.' '' \
  '- ```sh' '  one' '  two' '      ```' "  \` \` \`" '  [0-9](a)' '  ```' '- One [file](docs/a.md)' '  more' '' \
  '~~~~' a '~~~' b b '~~~~' '- Three' '````' '```' c c '````' '~~~' d '~~~' \
  '## [1.0.0]' '- No date' '## [0.9.1] - 2027-01-02' '- One' '  ```sh' '  two' '## [0.9.0] - 2027-01-01' '### Added' '[1.1.0]: https://example.com' >"$specs/changelog.md"
files=https://github.com/aruizrab/rusty-core/blob/v1.1.0
space=' '
expect "release notes are unwrapped, with links that work" "Text that wraps.

### Added

- One [file]($files/docs/a.md) and [more]($files/docs/b.md#c), [web](https://example.com/x).
- Two that runs

  \`\`\`sh
  one
    two

  # three
  [0-9](\.[0-9])
  \`\`\`\`$space
  and goes on.

- \`\`\`sh
  one
  two
      \`\`\`
  \` \` \`
  [0-9](a)
  \`\`\`
- One [file]($files/docs/a.md) more

~~~~
a
~~~
b
b
~~~~
- Three
\`\`\`\`
\`\`\`
c
c
\`\`\`\`
~~~
d
~~~" "$(notes 1.1.0)"
expect "a release without a date is refused" refused "$(notes 1.0.0)"
expect "a release without changes is refused" refused "$(notes 0.9.0)"
expect "a release with a block of code that does not end is refused" refused "$(notes 0.9.1)"
expect "a release that the changelog does not have is refused" refused "$(notes 1.1)"

expect "the entries for the next release can go into the changelog" "" "$(scripts/changelog-entries.sh 2>&1 >/dev/null)"
mkdir -p "$specs/scripts" "$specs/changelog"
cp scripts/changelog-entries.sh "$specs/scripts/"
touch "$specs/changelog/README.md"
unreleased() { printf '%s\n' '## [Unreleased]' "$@" >"$specs/CHANGELOG.md"; }
unreleased '' '- Old' '' '## [0.1.0]' '- First'
entry() { # name, text
  printf '%b' "$2" >"$specs/changelog/$1"
  "$specs/scripts/changelog-entries.sh" 2>/dev/null || echo refused
  rm "$specs/changelog/$1"
}
expect "without entries, the changelog stays as it is" "" \
  "$("$specs/scripts/changelog-entries.sh" | diff - "$specs/CHANGELOG.md")"
expect "an entry is a list, and comes after what is not released" $'## [Unreleased]\n
- Old\n- One\n  goes on\n\n  - with more\n- Two\n\n## [0.1.0]\n- First' \
  "$(entry 1.md '- One\n  goes on\n\n  - with more\n- Two')"
unreleased '## [0.1.0]'
expect "it gets its empty lines" $'## [Unreleased]\n\n- One\n\n## [0.1.0]' "$(entry 1.md '- One\n')"
unreleased '' '[Unreleased]: https://example.org'
expect "it can be the first" $'## [Unreleased]\n\n- One\n\n[Unreleased]: https://example.org' "$(entry 1.md '- One\n')"
unreleased
expect "also in a changelog that has nothing else" $'## [Unreleased]\n\n- One' "$(entry 1.md '- One\n')"
echo '# Changelog' >"$specs/CHANGELOG.md"
expect "a changelog without a place for it is refused" refused "$(entry 1.md '- One\n' | tail -n 1)"
unreleased
for text in '' '\n- After a line' 'Text\n' '  - Too far in\n' '- One\n## Heading\n' '- One\n[a]: b\n' '- One\nText\n' '-One\n' '- \n'; do
  expect "an entry like $text is refused" refused "$(entry 1.md "$text")"
done
for name in 1.txt .1.md '1 2.md'; do
  expect "a file with the name $name is refused" refused "$(entry "$name" '- One\n')"
done
mkdir "$specs/changelog/2.md"
expect "a directory is refused" refused "$(entry 1.md '- One\n')"
rmdir "$specs/changelog/2.md"
echo '- One' >"$specs/entry"
ln -s ../entry "$specs/changelog/2.md"
expect "a link is refused" refused "$(entry 1.md '- One\n')"
rm "$specs/changelog/2.md"

root=$PWD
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

# A gh that knows the releases in $repo/releases and notes what it is asked to change.
mkdir "$repo/bin" "$repo/files"
cat >"$repo/bin/gh" <<'EOF'
#!/usr/bin/env bash
if [[ $1 == api && $2 == --paginate ]]; then cat releases; else echo "$*" >>calls; fi
EOF
chmod +x "$repo/bin/gh"
printf '%s\n' '## [1.0.0-rc.1] - 2027-01-01' '- One' '## [1.0.0] - 2027-01-02' '- Two' >CHANGELOG.md
git add CHANGELOG.md
git commit -q -m release
release=$(git rev-parse HEAD)
git init -q --bare origin
git remote add origin origin
git tag v1.0.0-rc.1 # One tag is an object of its own, and one is not.
git tag --annotate --message release v1.0.0
git push -q origin v1.0.0 v1.0.0-rc.1
: >CHANGELOG.md # The notes come from the commit, and not from here.
touch bundle files/a
draft() { # tag, releases that exist
  echo "$2" >releases
  : >calls
  PATH=$repo/bin:$PATH GITHUB_REPOSITORY=o/r scripts/publish-release.sh "$1" "$release" files bundle 2>/dev/null || echo refused
  sed -E 's/ --notes-file [^ ]+//' calls
}
created='release create v1.0.0 files/a files/rusty-core-v1.0.0.sigstore.json --draft --verify-tag --title Rusty Core v1.0.0 --repo o/r
release edit v1.0.0 --draft=false --repo o/r'
expect "a release is published after its files are there" "$created" "$(draft v1.0.0 '[{"id": 1, "tag_name": "v0.9.0", "draft": false}]')"
expect "a new draft replaces the old one" "api --method DELETE repos/o/r/releases/2
$created" "$(draft v1.0.0 '[{"id": 2, "tag_name": "v1.0.0", "draft": true}]')"
expect "a published release stays as it is" refused "$(draft v1.0.0 '[{"id": 2, "tag_name": "v1.0.0", "draft": false}]')"
rm files/*.json
expect "a release candidate is a prerelease" 1 "$(draft v1.0.0-rc.1 '[]' | grep -c -- ' --draft .* --prerelease')"
rm files/*.json
git commit -q --allow-empty -m other
git tag --force v1.0.0 >/dev/null
git push -q --force origin v1.0.0
expect "a tag that moved is not published" refused "$(draft v1.0.0 '[]')"
git push -q --force origin "$release:refs/tags/v1.0.0"
moved=$(git rev-parse HEAD)
# shellcheck disable=SC2016 # The fake gh expands it.
echo '[[ $2 != create ]] || git -C origin update-ref refs/tags/v1.0.0 '"$moved" >>"$repo/bin/gh"
expect "nor one that moves during the upload" "refused
$(head -n 1 <<<"$created")" "$(draft v1.0.0 '[]')"
expect "which it did" "$moved" "$(git -C origin rev-parse v1.0.0)"

# The nightly fuzzing, with a cargo whose target "b" finds what is in $repo/finding, and an
# age that only marks what it would encrypt.
mkdir -p fuzz crates/pure/codec/tests/fixtures
for name in ngap nas sm pfcp; do printf 'a\t00\t00\t00\n' >"crates/pure/codec/tests/fixtures/$name.tsv"; done
cat >bin/cargo <<'EOF'
#!/usr/bin/env bash
case "$1 $2" in
  'fuzz list') printf '%s\n' a b ;;
  'fuzz run')
    echo 'stat::number_of_executed_units: 21'
    if [[ $5 == a && -e killed ]]; then exit 1; fi
    if [[ $5 == b && -s finding ]]; then
      echo 'panicked at secret'
      mkdir -p fuzz/artifacts/b
      cp finding fuzz/artifacts/b/crash-1
      # More names than a pipe holds.
      if [[ -e many ]]; then (cd fuzz/artifacts/b && seq -f 'crash-%0100g' 5000 | xargs touch); fi
      exit 1
    fi ;;
  'fuzz cmin')
    echo 'INFO: secret'
    touch merged
    [[ ! -e broken ]] ;;
esac
EOF
printf '#!/usr/bin/env bash\necho ENCRYPTED; base64 -w 0\n' >bin/age
chmod +x bin/cargo bin/age
night() { # writes the log to $repo/log, and prints whether it worked and wrote a report
  rm -rf fuzz/artifacts report merged
  PATH=$repo/bin:$PATH scripts/fuzz-night.sh 1 report >log 2>&1 || echo failed
  if [[ -e report ]]; then echo report; fi
}
inside() { tail -n +2 report | base64 -d | tar -xzO "./$1"; }
expect "a night without a finding writes no report" "" "$(night)"
expect "it merges the inputs" yes "$([[ -e merged ]] && echo yes)"
expect "it says how much it tried" "Nothing found with 42 inputs." "$(cat log)"
echo octets >finding
expect "a finding makes a report" report "$(night)"
expect "the log says no more than that" "Something was found." "$(cat log)"
expect "it keeps all inputs" "" "$([[ ! -e merged ]] || echo merged)"
expect "the report has the finding" octets "$(inside b/crash-1)"
expect "the report has what the target printed" 1 "$(inside b/log | grep -c 'panicked at secret')"
expect "older findings are not mixed in" failed \
  "$(PATH=$repo/bin:$PATH scripts/fuzz-night.sh 1 again >/dev/null 2>&1 || echo failed)"
touch many
expect "very many findings make a report too" report "$(night)"
rm many
head -c 60000 /dev/urandom >finding
expect "a finding that is too long is left out" report "$(night)"
expect "the report then fits into an issue" yes "$( (($(wc -c <report) < 60000)) && echo yes)"
expect "the report says what was left out" 1 "$(inside log | grep -c '^b: left out')"
rm finding
for failure in killed broken; do # while it looks for findings, and while it merges the inputs
  touch "$failure"
  expect "a target that is $failure without a finding is reported too" report "$(night)"
  expect "the report names the target that is $failure" "a: failed" "a: $(inside a/log | grep -x failed)"
  expect "the log does not show that it is $failure" "Something was found." "$(cat log)"
  rm "$failure"
done

# A gh that knows the open issues in $repo/issues and notes what it is asked to write.
cat >bin/gh <<'EOF'
#!/usr/bin/env bash
if [[ $3 == --jq && $2 == *'?state=open&creator=github-actions%5Bbot%5D&'* ]]; then jq -c "$4" issues; else { echo "$*"; cat; } >calls; fi
EOF
echo SECRET >report
announce() { # open issues
  echo "$1" >issues
  : >calls
  PATH=$repo/bin:$PATH GH_REPO=o/r scripts/report-fuzzing.sh report https://example.com/run >log </dev/null
  head -n 1 calls
}
written() { tail -n +2 calls | jq -r "$1"; }
title='Nightly fuzzing found a problem'
create='api --silent -X POST repos/o/r/issues --input -'
expect "a report opens an issue" "$create" "$(announce '[]')"
# shellcheck disable=SC2016 # The backquotes belong to the text.
expect "the issue has the report and a status" "true status:triage" \
  "$(written '"\(.body | contains("```text\nSECRET\n```")) \(.labels[1])"')"
expect "another issue does not count" "$create" "$(announce '[{"number": 4, "title": "Other", "body": ""}]')"
expect "a later report goes into the issue that is open" "api --silent -X PATCH repos/o/r/issues/5 --input -" \
  "$(announce "$(jq -nc --arg title "$title" '[{number: 5, $title, body: "First"}]')")"
expect "it keeps the first one" true "$(written '.body | startswith("First\n") and contains("SECRET")')"
expect "an issue that is full stays as it is" "" \
  "$(announce "$(jq -nc --arg title "$title" '[{number: 5, $title, body: ("x" * 65000)}]')")"
for line in '```' 'Do this' 'SECRET!'; do
  printf '%s\n' SECRET "$line" >report
  expect "a report with the line $line is refused" "" "$(announce '[]' 2>/dev/null || true)"
done

# A gh whose latest release is v0.1.0. It knows the open issues in $repo/issues, and notes what it is asked to write.
cat >bin/gh <<'EOF'
#!/usr/bin/env bash
case $2 in
  */releases/latest) echo v0.1.0 ;;
  *'?state=open&creator=github-actions%5Bbot%5D&'*) jq -c "$4" "$ANSWERS/issues" ;;
  */issues/7/labels?per_page=100) jq -r "$4" <<<'[{"name": "type:chore"}, {"name": "status:ready"}]' ;;
  *) echo "$*" >>"$ANSWERS/calls"; [[ $* != *--input* ]] || cat >>"$ANSWERS/calls" ;;
esac
EOF
git init --quiet --initial-branch=main due
mkdir due/scripts
cp "$root/scripts/release-due.sh" "$root/scripts/commits-since.sh" "$root/scripts/track-issue.sh" due/scripts/
landed() { # title, days ago
  local date
  date="$(date --utc --date="$2 days ago 1 minute ago" +%FT%TZ)"
  GIT_COMMITTER_DATE=$date git -C due -c user.name=a -c user.email=a@example.com commit --quiet --allow-empty -m "$1"
}
due() { # open issues
  echo "$1" >issues
  : >calls
  git -C due update-ref refs/remotes/origin/main main
  PATH=$repo/bin:$PATH ANSWERS=$repo GH_REPO=o/r due/scripts/release-due.sh >log 2>&1 || echo failed
  head -n 1 calls
}
# The pull request with the next release is by the same account.
due_issue='[{"number": 6, "title": "chore: release 0.2.0"}, {"number": 7, "title": "A release is due"}]'
close_due='api --silent -X PATCH repos/o/r/issues/7 -f state=closed -f state_reason=completed'
landed 'feat: released' 9
git -C due tag v0.1.0
landed 'fix(amf): a fix' 5
landed 'docs: say what a feat: is' 5
landed 'feat(ue): new today' 1
expect "a feature of yesterday is not due, nor is a fix" "" "$(due '[]')"
due "$due_issue" >/dev/null
expect "the issue is closed without a status when nothing is due" \
  "api --silent -X DELETE repos/o/r/issues/7/labels/status%3Aready,$close_due" "$(paste -sd , calls)"
git -C due reset --quiet --hard v0.1.0
landed 'fix(amf): a fix' 5
git -C due switch --quiet --create side
landed 'feat: a part of a branch' 5
git -C due switch --quiet main
GIT_COMMITTER_DATE=$(date --utc +%FT%TZ) git -C due -c user.name=a -c user.email=a@example.com merge --quiet --no-ff -m 'docs: a branch' side
landed 'refactor(sim)!: change a file' 2
git -C due tag v0.2.0 # Its release failed.
landed 'feat!: change more' 1
landed 'feat(ue): new today' 0
expect "a change that has waited for two days opens an issue" "$create" "$(due '[]')"
expect "it lists what waits" "refactor(sim)!: change a file,feat!: change more,feat(ue): new today" \
  "$(written .body | sed -n 's/^- [0-9-]*: //p' | paste -sd ,)"
expect "it has the labels of a complete issue" "type:chore status:ready priority:high area:ci" "$(written '.labels | join(" ")')"
expect "an issue that is open is kept current" "api --silent -X PATCH repos/o/r/issues/7 --input -" "$(due "$due_issue")"
git -C due reset --quiet --hard v0.1.0
git -C due switch --quiet --create release
landed 'feat: picked (#5) (#6)' 3
git -C due tag --force v0.1.0 >/dev/null # The release came from a branch.
git -C due switch --quiet main
landed 'feat: picked (#5)' 4
expect "a feature that was picked into the release does not wait for one" "$close_due" "$(due "$due_issue" >/dev/null; tail -n 1 calls)"
landed 'feat: too late for it (#7)' 3
due "$due_issue" >/dev/null
expect "what landed beside it does" "feat: too late for it (#7)" "$(written .body | sed -n 's/^- [0-9-]*: //p')"
git -C due tag --delete v0.1.0 >/dev/null
expect "without the tag of the release, it fails and closes nothing" failed "$(due "$due_issue")"

# An apt-get whose mirrors in the pattern $bad are too slow for the command $broken, or do $how.
printf '#!/bin/sh\nexec "$@"\n' >bin/sudo
cat >bin/apt-get <<'EOF'
#!/usr/bin/env bash
mirror=$(head -n 1 "$APT_MIRRORS" | cut -f 1)
echo "$mirror $*" | sed 's/ -o APT.*//' >>calls
if [[ $mirror == $bad && " $* " == *" $broken "* ]]; then eval "$how"; fi
EOF
chmod +x bin/sudo bin/apt-get
packages() { # pattern of bad mirrors, command that is broken, what it does then, arguments
  printf 'slow\tpriority:1\ngood\tpriority:2\nlast\tpriority:3\n' >mirrors
  : >calls
  PATH=$repo/bin:$PATH APT_MIRRORS=$repo/mirrors APT_SECONDS=1 bad=$1 broken=$2 how=$3 \
    scripts/apt-get.sh "${@:4}" 2>log || echo failed
  cut -d ' ' -f 1,2 calls | paste -sd ,
}
expect "a good mirror is kept" "slow update,slow install,slow install" "$(packages none update "" install x)"
expect "a slow update goes to the next mirror" "slow update,good update,good install,good install" \
  "$(packages slow update "sleep 60" install x)"
expect "so does a slow download, before anything is installed" "slow update,slow install,good install,good install" \
  "$(packages slow --download-only "sleep 60" install x)"
expect "so does a mirror that fails" "slow download,good download" "$(packages slow download "exit 100" download x)"
expect "the slow mirror comes last then" "good last slow" "$(cut -f 1 mirrors | paste -sd ' ')"
# shellcheck disable=SC2016 # The apt-get above reads it.
expect "so does an update that fails and says so only when asked" "slow update,good update,good install,good install" \
  "$(packages slow update '[[ $* != *" -o APT::Update::Error-Mode=any"* ]] || exit 100' install x)"
expect "the last mirror gets the time it needs" "slow download,good download,last download" \
  "$(packages "*" download "sleep 2" download x)"
expect "a package that no mirror has is an error" failed "$(packages "*" download "exit 100" download x | head -n 1)"

# Cargo with two crates, of which the second has what $files says.
crates=$(mktemp -d)
export crates
mkdir "$crates"/{a,b}
echo "Text one" >"$crates/a/LICENSE"
# shellcheck disable=SC2317,SC2329 # The script under test calls it.
cargo() {
  if [[ $1 == metadata ]]; then
    jq -n --arg crates "$crates" '{packages: [("a", "b") | {name: ., version: "1.0.0", source: "registry", manifest_path: "\($crates)/\(.)/Cargo.toml"}]}'
  else
    printf '%s\n' "ours v1.0.0 (/here)" "a v1.0.0" "b v1.0.0 (proc-macro)" "a v1.0.0"
  fi
}
export -f cargo
licenses() { "$root/scripts/crate-licenses.sh" target ours 2>&1 | grep -E '^(  [ab] |Text|error)' | paste -sd , || true; }
expect "a crate without a license is refused" "error: b v1.0.0 has no license text" "$(licenses)"
mkdir "$crates/b/tests"
echo "Notice" | tee "$crates/b/NOTICE" "$crates/b/COPYRIGHT" >"$crates/b/tests/LICENSE"
echo " " >"$crates/b/LICENSE"
expect "a notice, an empty file and the license of a part are no license" "error: b v1.0.0 has no license text" "$(licenses)"
rm -r "$crates/b/"{COPYRIGHT,LICENSE,tests}
cp "$crates/a/LICENSE" "$crates/b/LICENSE-MIT"
mkdir "$crates/b/c" "$crates/b/.licenses"
echo "Text five" >"$crates/b/.licenses/Somebody-MIT"
echo "Text six: Permission is hereby granted" >"$crates/b/THANKS.md"
echo "Text two" >"$crates/b/c/COPYING"
echo "Text three" >"$crates/b/NOTICE"
echo "Text four" >"$crates/b/ThirdPartyNotices.txt"
expect "each text is there once, below all that have it" \
  "  a v1.0.0: LICENSE ,  b v1.0.0: LICENSE-MIT ,Text one,  b v1.0.0: .licenses/Somebody-MIT ,Text five,  b v1.0.0: NOTICE ,Text three,  b v1.0.0: THANKS.md ,Text six: Permission is hereby granted,  b v1.0.0: ThirdPartyNotices.txt ,Text four,  b v1.0.0: c/COPYING ,Text two" "$(licenses)"
printf '// Copyright (c) A\n// All of it.\n\n// What it does.\nfn f() {}\n' >"$crates/b/one.rs"
printf '#![no_std]\n/* Portions\n * copyright B */\nint f;\n' >"$crates/b/two.c"
cp "$crates/b/one.rs" "$crates/b/three.rs"
printf '%s\n' '# Copyright 2015, C' 'code;' >"$crates/b/four.pl"
printf 'About it.\n\nCopyright 2017 D\n\nRead the copyright.\n' >"$crates/b/README.md"
expect "comments that name who has the copyright are there once" \
  "  b v1.0.0:,Copyright 2017 D,,  b v1.0.0:,# Copyright 2015, C,,  b v1.0.0:,// Copyright (c) A,// All of it.,,  b v1.0.0:,/* Portions, * copyright B */" \
  "$("$root/scripts/crate-licenses.sh" target ours | sed '1,/^Comments in the code/d' | sed '1{/^$/d}' | paste -sd ,)"
unset -f cargo

# A gh that knows runs on main, given as: workflow, commit, conclusion, event if it is not a push. The newest comes
# first. Instead of a conclusion, "first" is a run that is not finished, and "again" one that runs again.
state() {
  export runs
  runs=$(printf '%s\n' "$@")
  # shellcheck disable=SC2317,SC2329 # The script under test calls it.
  gh() {
    if [[ $2 == */issues/938 ]]; then
      printf '%s\n' "${order:-# Order}" "1. Next"
      return
    fi
    jq -Rn --arg path "$2" '{workflow_runs: [inputs | split(" ") | (.[2] | IN("first", "again")) as $runs
      | {name: .[0], head_sha: .[1], conclusion: (if $runs then null else .[2] end), event: (.[3] // "push"),
        status: (if $runs then "in_progress" else "completed" end), run_attempt: (if .[2] == "again" then 2 else 1 end),
        created_at: "2027-01-0\(9 - input_line_number)", head_commit: {message: "t\n\nmore"}, html_url: "u"}
      | select(.name as $name | $path | contains("/\($name | ascii_downcase).yml/"))] | reverse}' <<<"$runs"
  }
  export -f gh
  { "$root/scripts/main-state.sh" 2>&1 || echo refused; } | grep -oE 'passes.*|[A-Za-z]+ fails.*|no run of CI|refused|STOP.*|Only this|Next' | paste -sd ,
  unset -f gh
}
expect "main passes while newer checks run" "passes. Checks still run for 2 of its commits." \
  "$(state "CI c first" "Security c first" "CI b first" "CI a success" "Security a success")"
expect "a later commit that passes repairs main" "passes. Checks still run for 0 of its commits." \
  "$(state "CI c success" "CI b failure" "CI a success")"
expect "the first commit that fails is named, for each workflow" "CI fails since b t,Security fails since c t,refused" \
  "$(state "CI d first" "CI c failure" "Security c timed_out" "CI b failure" "Security b success" "CI a success")"
expect "a cancelled run does not count as passed" "CI fails since b t,refused" "$(state "CI b cancelled" "CI a success")"
expect "a failed run that runs again does not hide the failure" "CI fails since b t,refused" "$(state "CI b again" "CI a success")"
expect "Cluster counts too" "Cluster fails since a t,refused" "$(state "CI b success" "Cluster a failure")"
expect "and a run that somebody started can repair it" "passes. Checks still run for 0 of its commits." \
  "$(state "Cluster b success workflow_dispatch" "CI b success" "Cluster a failure")"
expect "a weekly run counts too" "CI fails since b t,refused" "$(state "CI b failure schedule" "CI a success")"
expect "a pull request from a branch called main says nothing about main" "passes. Checks still run for 0 of its commits." \
  "$(state "CI f failure pull_request" "CI a success")"
export order=$'# STOP: wait\n\nOnly this.\n\n# Order'
expect "a stop is shown without the order below it" "passes. Checks still run for 0 of its commits.,STOP: wait,Only this" \
  "$(state "CI a success")"
unset order
expect "without a finished run nothing is known" "no run of CI,refused" "$(state "CI a first" "Security a success")"
