#!/usr/bin/env bash
# Fuzz every target for long, on all processors. If nothing is found, drop the inputs that add nothing.
# If something is found, write it encrypted to a file. The log only says that there is
# something, because everybody can read it. See docs/fuzzing.md.
# Usage: scripts/fuzz-night.sh <seconds for each target> <file for the report>
set -euo pipefail
cd "$(dirname "$0")/.."
seconds=$1
report=$2
# Who can read reports. docs/fuzzing.md says how to replace it.
recipient=age1s9638qhx9vntrqkz2d45erxdnndhk9jfksa8jt7ud50g6c3tqpkq9zzvka
# GitHub takes 65,536 characters in an issue, and the text around the report needs some.
max_report=60000

if [[ -n $(find fuzz/artifacts -type f 2>/dev/null) ]]; then
  echo "fuzz/artifacts has older findings. Move them away first." >&2
  exit 1
fi
# Not hidden, because a target that does not compile is no secret.
cargo fuzz build --sanitizer none
targets=$(cd fuzz && cargo fuzz list)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
FUZZ_JOBS=$(nproc)
export FUZZ_JOBS
failed=
scripts/fuzz.sh "$seconds" >"$work/log" 2>&1 || failed=1
# Not after a finding, because this also drops each input that fails now, and those that led to it.
if [[ -z $failed ]]; then
  # shellcheck disable=SC2016 # The inner shell expands it.
  xargs -P "$FUZZ_JOBS" -I{} bash -c '
    set -o pipefail
    cargo fuzz cmin --sanitizer none "$1" -- -max_len=20000 -timeout=5 2>&1 | sed -u "s/^/$1: /" || {
      echo "$1: failed"
      exit 1
    }
  ' _ {} <<<"$targets" >"$work/cmin" 2>&1 || failed=1
fi

if [[ -z $failed && -z $(find fuzz/artifacts -type f 2>/dev/null) ]]; then
  awk '/stat::number_of_executed_units/ { sum += $NF } END { printf "Nothing found with %d inputs.\n", sum }' "$work/log"
  exit
fi

# For each target that failed, its smallest finding and the end of what it printed. The system
# can end one without a finding, for example if there is no memory left.
mkdir "$work/report"
git rev-parse HEAD >"$work/report/commit"
touch "$work/cmin"
for log in log cmin; do tail -n 40 "$work/$log" | cut -c1-400; done >"$work/report/log"
for target in $targets; do
  mkdir -p "fuzz/artifacts/$target"
  # Not with head, which would end the script here if there are very many findings.
  finding=$(find "fuzz/artifacts/$target" -type f -printf '%s %p\n' | sort -n | sed -n 1p | cut -d' ' -f2-)
  [[ -n $finding ]] || grep -qx "$target: failed" "$work/log" "$work/cmin" || continue
  mkdir "$work/report/$target"
  [[ -z $finding ]] || cp "$finding" "$work/report/$target/"
  # The messages about its progress would push out the panic.
  sed -n "/^$target: #[0-9]/d; s/^$target: //p" "$work/log" "$work/cmin" |
    tail -n 80 | cut -c1-400 >"$work/report/$target/log"
done
encrypt() { tar -C "$work/report" -cz . | age --armor --recipient "$recipient" >"$report"; }
encrypt
for target in $targets; do
  (($(wc -c <"$report") > max_report)) || break
  [[ -d $work/report/$target ]] || continue
  rm -r "$work/report/${target:?}"
  echo "$target: left out, because the report was too long" >>"$work/report/log"
  encrypt
done
echo "Something was found."
