# Speed and memory

This page compares a run with the scale target: 100,000 phones on 50 gNBs register and open
a data session within 60 seconds, on one processor core and in 1 GiB of memory.

**All targets hold with the default settings and nothing recorded.** With everything
recorded, a run **misses two of them**: it needs 5% more than 1 GiB, and took 65 s instead of 60
on this machine. On the runners of CI it took 48 to 75 s, depending on the runner.

| Target | Measured | Holds |
|---|---|---|
| At most 60 s for 100,000 phones | 26 to 34 s | Yes |
| At most 1 GiB of memory | 0.92 GiB | Yes |
| At least 50,000 messages per second | 138,000 to 177,000, or 72,000 to 92,000 without the calls between core functions | Yes |
| At least 2 million scheduler events per second (inputs that reach a node) | 3.7 to 4.4 million | Yes, for the scheduler alone |

Measured on 25 December 2026 on a shared cloud machine with an Intel Xeon at 2.3 GHz. Equal
runs differed by 20%, so do not read more into the times. A run uses one thread. It ends as
soon as it can and does not wait for the 60 seconds of virtual time.

## Repeat it

```sh
cargo build --release --example measure
target/release/examples/measure phones 100000            # Nothing recorded
target/release/examples/measure phones 100000 runs/scale # Everything recorded
target/release/examples/measure concealment profile_b 100000
target/release/examples/measure messages 100000
target/release/examples/measure scheduler 100000
```

This needs Linux. The run that records everything also writes its scenario, which
`rusty-core sim` can run. The phones arrive at random times over 57 seconds and open a data
session half a second later. They send no traffic. `scripts/measure-scale.sh` runs all of
these but `concealment`, and counts instructions, for which it needs `valgrind`.

CI does the same for every pull request and every commit on `main`. The summary of the CI
run has a table with this run and the last ones on `main`. The job fails

- if a run that is not recorded misses a target;
- if messages, the memory of a recorded run or the instructions that it takes grow by more than a
  few percent;
- if a recorded phone takes more than 3.5 times as long as one that is not recorded.

Until 25 December 2026, a recorded phone also had the target of 600 microseconds as its limit. The
event tables brought it close to that: the runners need 480 to 750, so the job passed or failed by
chance. The target stays, and the job says when a run misses it. Valgrind counts nearly the same
instructions on every runner, 6.3 million for each of 1,000 phones, and the limit is 6.8 million.
That finds code that does more, but not code that waits for memory or the disk, or that only many
phones make slower. The last limit in the list is for those. A recorded phone took 1.7 to 2.3 times
as long so far, but equal runs differ by 20%, so chance alone can make that 3.4.

## Per phone

The target leaves 600 microseconds and about 10 KiB for each phone, with its share of the
core and the radio.

| | Time | Memory | 100,000 phones |
|---|---|---|---|
| Nothing recorded | 260 to 345 µs | 9.7 KiB | 26 to 34 s, 0.92 GiB |
| Everything recorded | 550 to 650 µs | 11.0 KiB | 65 s, 1.05 GiB, and 3.5 GB of files |

Everything means the event tables, N2, N3, N4 and the keys. The tables take about 200 µs of
that and nearly all of the space: 2.9 GB as JSONL and 0.2 GB as Parquet. Of the memory, 4.2 KiB is there before the run
starts.

Two things change the time:

- **How phones hide their identity.** This is more than half of the work. With `profile_a`,
  the default, a profiler counts two thirds of all instructions in Curve25519. Without it
  (`none`), 100,000 phones take 13 s. With `profile_b`, they took 61 to 64 s in four runs,
  so they **just miss the target**.
- **The build.** The static binaries of a release use another memory allocator (musl). With
  it, two runs took 34 and 39 s, and the memory is 0.99 GiB.

## Messages

| Between | Messages per phone |
|---|---|
| Phone and gNB | 9 |
| gNB and AMF (N2) | 11 |
| SMF and UPF (N4) | 4 |
| **Without calls between core functions** | **24** |
| Core functions: UDM 12, AUSF 4, SMF 4, AMF 2 | 22 |
| **All** | **46** |

Setting up the gNBs adds less than 0.01 to these numbers. A phone causes 51 inputs to nodes (messages,
timers and commands) and 156 events in all.

The scheduler was measured with nodes that only ask each other, answer, and set and cancel a
timer. In a real run, the nodes need most of the time, so it delivers about 150,000 to
200,000 inputs per second.

## What would have to change

**Memory:** little room is left. A recorded run is about 50 MiB over the target, and features that
store more for each phone will add to that. The parts that are there before the run starts,
4.2 KiB per phone, are the next candidates.

**Time:** a recorded run has to get a fifth faster on the slowest runner that we saw. Without
recording, nothing for the default. For `profile_b`, the calculations on its curve would have to
get a little faster.

A `BTreeMap` reserves room for eleven entries as soon as it has one. For the few things that
each phone has, use `SmallMap` from the crate `types` instead. That took a run from 1.78 GiB
to 0.92 GiB.
