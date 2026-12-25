# Speed and memory

This page compares a run with the scale target: 100,000 phones on 50 gNBs register and open
a data session within 60 seconds, on one processor core and in 1 GiB of memory.

**The speed targets hold. The memory target does not: a run needs 1.8 GiB.** About 56,000
phones fit in 1 GiB.

| Target | Measured | Holds |
|---|---|---|
| At most 60 s for 100,000 phones | 29 to 34 s | Yes |
| At most 1 GiB of memory | 1.78 GiB | **No** |
| At least 50,000 messages per second | 138,000 to 165,000, or 72,000 to 86,000 without the calls between core functions | Yes |
| At least 2 million scheduler events per second | 3.7 to 4.4 million | Yes, for the scheduler alone |

Measured on 25 December 2026 at commit 698e43c, on a shared cloud machine with an Intel Xeon
at 2.3 GHz. Three equal runs differed by 20%, so do not read more into the times. A run uses
one thread. It ends as soon as it can and does not wait for the 60 seconds of virtual time.

## Repeat it

```sh
cargo build --release --example measure
target/release/examples/measure phones 100000            # Nothing recorded
target/release/examples/measure phones 100000 runs/scale # Everything recorded
target/release/examples/measure messages 100000
target/release/examples/measure scheduler 100000
```

This needs Linux. The second command also writes the scenario, which
`rusty-core sim` can run. The phones arrive at random times over 57 seconds and open a data
session half a second later. They send no traffic. `scripts/measure-scale.sh` runs all four.

CI does the same for every pull request and every commit on `main`. The summary of the CI
run has a table with the last 30 commits. The job fails if a phone takes more than
600 microseconds, if the scheduler misses its target, or if memory or messages grow by more
than a few percent.

## Per phone

The target leaves 600 microseconds and about 10 KiB for each phone, with its share of the
core and the radio.

| | Time | Memory | 100,000 phones |
|---|---|---|---|
| Nothing recorded | 290 to 345 µs | 18.6 KiB | 29 to 34 s, 1.78 GiB |
| Everything recorded | 380 µs | 19.7 KiB | 38 s, 1.88 GiB, and 340 MB of files |

Everything means N2, N3, N4 and the keys. Of the memory, 5.5 KiB is there before the run
starts.

Two things change the time:

- **How phones hide their identity.** This is about half of the work: half of all
  instructions are for Curve25519 (`profile_a`, the default). With 20,000 phones, `sim` took
  4.1 s without it, 7.2 s with `profile_a` and 14.2 s with `profile_b`. At that rate,
  100,000 phones with `profile_b` take 71 s and **miss the target**.
- **The build.** The static binaries of a release use another memory allocator (musl). With
  it, one run took 39 s and 1.93 GiB.

## Messages

| Between | Messages per phone |
|---|---|
| Phone and gNB | 9 |
| gNB and AMF (N2) | 11 |
| SMF and UPF (N4) | 4 |
| **Without calls between core functions** | **24** |
| Core functions: UDM 12, AUSF 4, SMF 4, AMF 2 | 22 |
| **All** | **46** |

Setting up the gNBs is not in these numbers. A phone causes 51 inputs to nodes (messages,
timers and commands) and 156 events in all.

The scheduler was measured with nodes that only ask each other, answer, and set and cancel a
timer. One event is one input that reaches a node. In a real run, the nodes need most of the
time, so it delivers about 150,000 to 180,000 inputs per second.

## What would have to change

**Memory:** 59% of it is in small maps that reserve room for eleven entries and hold one or
two, such as the rules of a data session in the UPF. Storing only what is there would save
about half of all memory. We estimate 0.9 GiB for a run, or about 1 GiB with everything
recorded. That leaves little room, and nobody has tried it yet:
[#262](https://github.com/aruizrab/rusty-core/issues/262) has the details.

**Time:** nothing for the default. For `profile_b`, the calculations on its curve would have to
get faster.
