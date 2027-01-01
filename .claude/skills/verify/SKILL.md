---
name: verify
description: "Check a change to Rusty Core by running the program and trying to break it: sim, validate, scenarios and recorded datasets. Use for any change to what the program does, prints or records, but not for docs, tests or CI alone. For the command run use verify-run, for the command serve verify-serve, for pages in a browser verify-web."
---

Tests show that the code does what its author thought of. This is about the rest: use the program as a stranger would.
[docs/trying.md](../../../docs/trying.md) says who does this and when.

## 1. Build and run

From the root of the repository. Write only to a temporary directory:

```sh
cargo build --release
core=$PWD/target/release/rusty-core
out=$(mktemp -d)
"$core" sim scenarios/one-ping.yaml "$out/ping" | tail -n 5
"$core" validate scenarios/one-ping.yaml                                 # Says that it is valid, and exits with 0.
sed 's/^format: 2/format: 99/' scenarios/one-ping.yaml >"$out/bad.yaml"
"$core" validate "$out/bad.yaml"                                         # Says what is wrong and where, and exits with 2.
```

`sim` prints one line for each event, and a summary at the end. It exits with 0 if the run did what the scenario
expects, 3 if it did not, 2 if the command or the scenario is wrong, and 1 if something else was in the way. With faults it exits with 0 also when things go
wrong, unless a step never began or was cut short. Then the last lines say what would be wrong without them. Take the scenario in `scenarios/` that is closest to
the change, copy it to `$out`, and change the copy. [scenarios.md](../../../docs/scenarios.md) describes the format.

`play`, `restore` and `fork` take commands from standard input, so a script can use them too:
`printf 'to 1.5\nsave %s/s.json\nend\n' "$out" | "$core" play scenarios/one-ping.yaml`. See
[playing.md](../../../docs/playing.md).

## 2. Look at what it did

Read the lines, not only the exit status. Is each one true, in order, and clear to somebody who did not write it?
Then look at the same thing from another side:

```sh
tshark -r "$out/ping/n2.pcapng"                                          # apt-get install tshark
tshark -r "$out/ping/n2.pcapng" -Y '_ws.malformed'                       # Should print nothing.
python3 -c "import duckdb, sys; print(duckdb.sql(sys.argv[1]))" \
  "SELECT time_ns / 1e9 AS s, node, name, data FROM '$out/ping/events.parquet' WHERE kind = 'reported' ORDER BY id"  # pip install duckdb
```

[datasets.md](../../../docs/datasets.md) lists the files and columns.

## 3. Try to break it

Start with what the change is about, and take what fits:

- **Values:** none, zero, one, the largest, one more than that, negative, a wrong type, an unknown name, the same name
  twice.
- **`validate` and `sim`:** give both the same broken scenario. What `validate` accepts, `sim` runs, or says why it cannot.
- **Files:** empty, binary, a directory, missing, a directory for the recording that exists or cannot be written.
- **Timing:** two things at the same moment, the opposite order, something again while it still goes on, an end in the
  middle of it.
- **Faults:** lose, delay or repeat each message that the change needs, with steps of the timeline. Restart a node halfway. To hit
  one message, take its time from a run without faults, and write `at: 10400ms, for: 1ms` and `interface`, `from` and
  `to` in `who`. gNBs and the core do not repeat or reorder messages on N2 by themselves, so say so if a problem needs that.
- **At the worst moment:** `scripts/random-scenarios.py "$core" --first 90000 --count 3000`, with the new step as `--step`.
- **Together:** the change with groups, traffic, moving phones and misbehaving phones, as in
  `scenarios/first-dataset.yaml` and `scenarios/moving-phones.yaml`. A step can name
  a group or one of its phones, such as `meters-3`.
- **Off:** without the new option, everything is as before.
- **Interrupted:** `timeout --preserve-status -s INT 0.1 "$core" sim ...` with a run that takes longer, and output
  into a closed pipe, such as `| head -n 1`.
- **Twice:** the same scenario gives the same bytes. `cmp` the two `manifest.json`.

An error must say what is wrong and where, in words that help. A panic is always a bug.

## 4. Report

Say what you ran and what it showed, with the commands, so that others can repeat it. Say what looked wrong or was
hard to understand, and what you did not try. If it did not build or start, give the error. Never call something tried
that you only read.

## Compare with before

To see whether a problem is new, or that nothing changed, build the commit before the change next to this one. It
takes some minutes:

```sh
git fetch origin main
git worktree add --detach "$out/before" "$(git merge-base HEAD origin/main)"
(cd "$out/before" && cargo build --release)
for scenario in scenarios/*.yaml; do                                     # Add your own, if none of these uses the change.
  name=$(basename "$scenario" .yaml)
  "$out/before/target/release/rusty-core" sim "$scenario" "$out/old/$name" >"$out/old.log" 2>&1; echo "exit $?" >>"$out/old.log"
  "$core" sim "$scenario" "$out/new/$name" >"$out/new.log" 2>&1; echo "exit $?" >>"$out/new.log"
  diff <(grep -v '^recorded in' "$out/old.log") <(grep -v '^recorded in' "$out/new.log") | head -n 5
  for file in events.parquet metrics.txt; do cmp "$out/old/$name/$file" "$out/new/$name/$file"; done
done                                                                     # Prints nothing if all is the same.
git worktree remove --force "$out/before"
```

The two files hold every event and message. Captures and the manifest always differ, because they name the version.

Code that only `run` uses is not reached this way. Start the old and the new program as
[verify-run](../verify-run/SKILL.md) says, and compare what they do.
