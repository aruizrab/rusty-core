# 17. A snapshot is a place in a run

Date: 2026-12-27. Status: accepted.

## Context

A run can be paused, saved, restored and forked ([#51](https://github.com/aruizrab/rusty-core/issues/51)).
A restored run has to continue with the same bytes, a fork needs a dataset of its own, and a damaged or
hostile file must end in an error and never in a crash.

All state serializes ([ADR 2](0002-deterministic-state-machines.md)), so the obvious file is the state. But a
state machine relies on what it did before: a counter that is never at its maximum, a session that is in both
of two maps, a timer that belongs to something. A file can break any of that, in each kind of node, and with
each new feature there is more of it. Nobody can show that no node then panics.

A recorder has state too. It knows the keys that make N1 readable, the numbers of packets and the values of
metrics, and it has a half-written Parquet file. A dataset that starts in the middle has none of that.

## Decision

- **A snapshot holds the scenario and a place in its run**: how many steps were made, the virtual time, and
  whether everything that belongs to that time has happened. It also has the version of the program and a
  SHA-256 of all of that together with the state.
- **Restoring runs the scenario again** up to that place, and compares the hash. If it differs, the file was
  changed or another program made it, and it is refused.
- **Only the same version restores it.** The [version](../datasets.md#repeat-a-run) has the commit, and the promise of
  the same bytes covers nothing else. Two builds can have the same one if they were made without Git, or from
  source that somebody changed. Then only the hash tells them apart, and only by what happened before the snapshot.
- **A fork in memory copies the state.** It takes no replay, and no file is involved.
- **What was added to a run belongs in the snapshot.** Phones and steps can be
  [added](../control-api.md#calls) while it runs. The snapshot lists the text of each addition and the place where the run was, and
  restoring adds it there again. A recorder learns the new nodes and steps right after each addition, and
  [the dataset](../datasets.md#runs-that-somebody-changed) holds a snapshot of its end, because the scenario alone gives another
  run.

## Consequences

- A hostile snapshot can do what a hostile scenario can, and nothing else.
- Whoever watches a restored run sees it from the start. So its dataset is complete, and the same as that of a run
  that never stopped, to the last byte.
- Restoring takes as long as running up to that place, as fast as the machine can: less than a second for most
  examples, and up to a minute for 100,000 phones. It can be done in slices, so that a program stays
  responsive.
- The file is small and can be read by people.
- It holds no keys as such, but the seed, from which all test keys follow. It is as secret as the scenario.
- State still has to serialize, for the hash. It never has to be loaded from a file.

## Alternatives

- **The serialized state, with checks.** Restoring would be faster for a long run. The checks would have to know
  every invariant of every node, and one that is forgotten is a crash. The dataset would start in the middle.
- **The serialized state with a signature.** Then nobody could share a snapshot, or everybody would need the
  key.
- **Catching panics.** On wasm, a panic ends the program.
