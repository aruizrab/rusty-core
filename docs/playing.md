# Playing

`play` runs a scenario like [`sim`](scenarios.md#run), but you say when it goes on:

```sh
rusty-core play scenarios/one-ping.yaml runs/played
```

[Limits](scenarios.md#limits), such as `--max-events 1000000`, end a run that goes beyond them.
Without a directory, nothing is recorded until you [say so](#record-a-part). Enter commands, one on each line:

| Command | Does |
|---|---|
| `step 5` | Makes five steps. In a step, one node handles one input (its start, a message or a timer) with everything that follows at once, or the [timeline](scenarios.md#steps) begins or undoes a step or tells one node what to do |
| `message 5` | Goes on until five messages have arrived. What the timeline tells a node to do is a message too |
| `event 100` | Goes on until event 100 has happened, as `id` in [the event tables](datasets.md#events). It ends with the step that the event is part of, or, for a [measurement](datasets.md#measurements), with the interval that it is about |
| `to 1.5` | Goes on until everything up to 1.5 s of virtual time has happened. `1.5s` and `1500ms` are the same |
| `play 2` | Plays twice as fast as real time. Speeds go from 0.001 to 1000, and without a number it is real time. The next line that you enter pauses it, and is then carried out |
| `end` | Goes on until the scenario ends |
| `record runs/one` | Records what happens from here on, in a new directory. See [Record a part](#record-a-part) |
| `stop` | Ends the recording. The run stays where it is and can go on |
| `save run.json` | Writes a [snapshot](#save-and-restore) in a new file |
| `where` | Says where the run is |
| `help` | Lists the commands |
| `quit` | Stops here |

`step` and `message` do one without a number, and an empty line repeats the last of them. The program ends with the
scenario, or when standard input does, unless it is playing: then it plays to the end. Ctrl+C stops it like `quit`, and
a second one ends it at once, without completing the recording. While a program that reads the output does not go on
reading, such as a pager, the first one has to wait for it.

Each command is an action of the [control API](control-api.md), and the same code carries it out. So a run goes on, is saved,
recorded and forked in the same way here, over gRPC and REST, and with [`call`](control-api.md#command-line). Only here can you choose
where a recording goes.

Messages take no time in a simulation, unless a [limit](scenarios.md#limits-of-the-network) or a fault delays them. So a phone registers in a single moment, also in real
time. Use `message` to watch how.

Standard output has the same lines as with `sim`, and answers to commands go to standard error. Pausing and the speed
change nothing: a run that gets to its end gives the same bytes as with `sim`. If you stop
earlier, the dataset is complete up to there, and its [manifest](datasets.md#repeat-a-run) says so with `stopped`.

## Record a part

A recording can start and end at any moment, for example around a fault:

```sh
printf 'to 2\nrecord runs/part\nto 3.5\nstop\nend\n' | rusty-core play scenarios/one-ping.yaml
```

Such a dataset has everything from there on, and [says what there was](datasets.md#a-part-of-a-run) when it started. One recording
goes on at a time, and any number can follow each other. A directory after the scenario records from the start, and `stop`
ends that recording too. One that goes on when the program ends is completed then.

If a recording cannot be written, for example because the disk is full, the run goes on without it, and the program says so and
fails at its end, with [exit code 1](command-line.md#what-they-have-in-common) unless the run itself failed. If the list of what there is alone is larger than `--max-recording-mib`, `record` does not start. It has about
400 octets for each phone, and 750 more for each data session.

Names of files are taken as they are, also `~` and quotes, because no shell reads these lines.

## Save and restore

```sh
printf 'to 1.5\nsave run.json\nquit\n' | rusty-core play scenarios/one-ping.yaml
rusty-core restore run.json runs/restored
```

`restore` takes the same commands as `play`. A snapshot holds the scenario and the place in its run. To
restore it, the program runs the scenario again up to that place, as fast as it can, and
compares the state with a checksum. It prints only what comes after, but records everything. So the dataset is the
same as that of a run that never stopped, to the last byte. If it cannot get to that place, or is interrupted before,
nothing is recorded and there is no directory.

- **Only the same version** of Rusty Core, built from the same commit, restores a snapshot. Another one refuses it. Builds without
  Git, or of changed source, cannot always be told apart ([ADR 17](adr/0017-snapshots.md)).
- **A snapshot is as secret as its scenario.** It holds the seed, from which all test keys of the run follow.
- **It can come from a stranger.** It can do no more than a scenario can, which includes to run for long or
  to need much memory. A damaged one, or one that somebody edited, is refused. But the checksum does not say who made it:
  whoever knows how can change the scenario or the named parent, and make a checksum that fits.
- **It holds changes.** The [control API](control-api.md) can add phones and faults to a run. `restore` repeats what was added
  at the same places, and [the dataset](datasets.md#runs-that-somebody-changed) has it too.

## Fork

```sh
rusty-core fork run.json runs/one
rusty-core fork run.json runs/other
```

`fork` does the same as `restore`, but as a new run. The manifest of its dataset names the snapshot
as its [`parent`](datasets.md#repeat-a-run). Several can run at the same time, each on its own. You can save a fork and fork it
again.

Nothing can be changed in a run of `play`, so a fork goes the same way as its parent. The [control API](control-api.md) can
add phones and faults to a fork.

`run` cannot be paused or saved, because the radios outside would go on
([Architecture](architecture.md#modes)).
