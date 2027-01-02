# Speed and memory

This page compares a run with the scale target: 100,000 phones on 50 gNBs register and open
a data session within 60 seconds, on one processor core and in 1 GiB of memory.

**All targets hold with the default settings, also with everything recorded.** But a recorded
run has little room: on a slow or busy machine it can miss 60 s, as in one of seven runs here.

| Target | Nothing recorded | Everything recorded |
|---|---|---|
| At most 60 s for 100,000 phones | 19 to 31 s | 42 to 48 s in five of seven runs, 56 and 63 s in the others |
| At most 1 GiB of memory | 0.84 GiB | 0.86 GiB |

The other two targets are measured without recording:

| Target | Measured |
|---|---|
| At least 50,000 messages per second | 150,000 to 250,000, or 80,000 to 130,000 without the calls between core functions |
| At least 2 million scheduler events per second (inputs that reach a node) | 4.7 to 5.0 million, for the scheduler alone |

Measured on 25 December 2026, the memory on 31 December, on a shared cloud machine with an Intel Xeon at 2.3 GHz. What else
runs there can make a run half as long again, so the short times are those that say what the
program needs, and a slower or busy machine can miss 60 s. A run uses one thread, and a second one if it is [recorded](#a-thread-for-the-recording). It ends as
soon as it can and does not wait for the 60 seconds of virtual time.

## Repeat it

These measurements have a program of their own, which is not in the releases, so this needs [a clone](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/CONTRIBUTING.md#build-and-run):

```sh
cargo build --release --example measure
target/release/examples/measure phones 100000            # Nothing recorded
target/release/examples/measure phones 100000 runs/scale # Everything recorded
target/release/examples/measure concealment profile_b 100000
target/release/examples/measure messages 100000
target/release/examples/measure scheduler 100000
target/release/examples/measure traffic 1000 runs/traffic # Phones that send and get packets
```

This needs Linux. The run that records everything also writes its scenario, which
`rusty-core sim` can run. The phones arrive at random times over 57 seconds and open a data
session half a second later. They send no traffic, except with `traffic`. `scripts/measure-scale.sh` runs all of
these but `concealment`, and counts instructions, for which it needs `valgrind`.

CI does the same for every pull request and every commit on `main`. The summary of the CI
run has a table with this run and the last ones on `main`. The job fails

- if a run misses a target of time or memory, recorded or not;
- if messages or the instructions of a recorded run grow by more than a few percent;
- if the same happens to the instructions for each packet of a recorded run with traffic, or if 1,000 phones with
  traffic need more than 60 MiB.

The limits of time are for the runners of CI. A slower machine can miss them although nothing got
worse.

The runners differ and share their machines, so the same program can take 34 s on one of them and
much longer on another. Instructions do not have that problem: Valgrind counts nearly the
same on every runner, 5.0 million for each of 1,000 recorded phones, and the limit is 5.1 million.
About 2.25 million of these are for SHA-256, which Valgrind counts without the instructions that
processors have for it. With them it takes only about 5% of the time.
With traffic it is about 144,000 for each packet that one of 100 recorded phones sends or gets, and the limit is 148,000. That is for the way
through the network, from the phone over gNB and UPF to the host or back, and for writing the events and the captures.
That finds code that does more. It does not find code that waits for memory or the disk, or that
only many phones make slower. For those there is the time.

## Per phone

The target leaves 600 microseconds and about 10 KiB for each phone, with its share of the
core and the radio.

| | Time | Memory | 100,000 phones |
|---|---|---|---|
| Nothing recorded | 190 to 305 µs | 8.8 KiB | 19 to 31 s, 0.84 GiB |
| Everything recorded | 425 to 635 µs | 9.0 KiB | 42 to 63 s, 0.86 GiB, and 3.6 GB of files |

Everything means the events in both formats, N1, N2, N3, N4 and the keys. The tables take most of the time that
recording adds, and nearly all of the space: 2.9 GB as JSONL and 0.2 GB as Parquet. A run
only writes JSONL if its scenario [asks for it](datasets.md#events), so by default all files together take 0.7 GB. Of the memory,
2.9 KiB is there before the run starts.

The table is older than [#927](https://github.com/aruizrab/rusty-core/issues/927), which took 5 to 10% from the
time of recorded runs: with 100,000 phones on one machine, 518 to 528 µs for each instead of 576 to 581, and on
the slowest processor of CI, an AMD EPYC 7763, 558 to 564 µs instead of 573 to 604.

A [decrypted copy of N1](datasets.md#encrypted-messages) is off by default and not in these numbers. With
20,000 phones it adds 0.3 KiB for each phone, for the keys, and less than a tenth to the time.

Two things change the time:

- **How phones hide their identity.** This is about half of the work. With `profile_a`,
  the default, 100,000 phones take 19 s. Without it (`none`), they take 10 s, and with
  `profile_b` 47 s.
- **The build.** The static binaries of a release are built with musl. Its memory allocator lets only one
  thread at a time allocate, so these binaries use [mimalloc](https://github.com/microsoft/mimalloc) instead.
  On another machine than above, 100,000 phones took 29 s and 0.94 GiB with it, and 35 s and 0.96 GiB
  without it.
  musl also copies memory more slowly on x86-64: with one call for each copy, in steps of eight octets, and far
  slower if the copy overlaps what it copies from. So messages between nodes are at most 80 octets, which the
  compiler copies without a call, and the queue of a run holds only pointers to them. What is due at once
  waits in a list, because a map moves its entries whenever the first one leaves. So runs with traffic take
  about as long as with a plain `cargo build` ([#1089](https://github.com/aruizrab/rusty-core/issues/1089)).
  `scripts/compare-release-build.sh` measures both, and each release does so.
  Compare a release only with another release, and your own build only with another one of your own.

## Phones that move

Phones [with a place](scenarios.md#movement) measure all cells five times per second unless the scenario says
otherwise. This is the scenario from above, but the gNBs are 500 m apart and the phones walk between them, so
that they are also handed over. A phone is there for half of the run on average, and measures
50 cells 140 times. On 27 December 2026, on a shared cloud machine that needs 21 s for phones
without a place, this took:

| | Time | Per phone | Memory |
|---|---|---|---|
| Nothing recorded | 121 to 127 s | 1.2 to 1.3 ms | 1.03 GiB |
| Everything recorded | 170 s | 1.7 ms | 1.07 GiB, and 13 GB of files |

**The targets of time and memory do not have to hold for phones that move.** They are about phones that register and
open a data session. The maintainer accepted about 2 minutes for 100,000 moving phones on 28 December 2026
([#409](https://github.com/aruizrab/rusty-core/issues/409)), until large runs of this kind matter more. A longer
`measure_every` makes a run faster nearly in proportion.

About half of the added time goes into the levels of the cells, although the map of the radio works out all obstacles
of the area before the run, with at most 64 MiB. The rest goes into waking up the phones: each one waits in
memory that the processor has long forgotten. CI does not measure this scenario. In the clone [from above](#repeat-it), repeat it with

```sh
target/release/examples/measure moving 100000            # Nothing recorded
target/release/examples/measure moving 100000 runs/moving # Everything recorded
```

## With limits

[Limits](scenarios.md#limits-of-the-network) make each message ask when it may go on. The scenario with 100,000 phones, everything
recorded, on 31 December 2026, on a shared cloud machine, two runs of each kind:

| | Time | Memory | Files |
|---|---|---|---|
| No limits | 43 and 49 s | 1.01 GiB | 3.6 GB |
| Limits for all cells, links and functions, but nothing gets full | 57 and 60 s | 1.03 GiB | 3.7 GB |
| The same, but each cell takes only 1,200 of its 2,000 phones | 36 and 40 s | 0.78 GiB | 2.5 GB |

So limits take about a quarter more time, which is just within the target of 60 s here, and may not be on a slower machine. In the last
line, there is less to do, because 40,000 phones do not get in, although they are turned away 90,000 times. The memory is that of
`rusty-core batch`, which needs a little more than the program [from above](#repeat-it), and goes beyond the target of 1 GiB. CI does not
measure this. To repeat it, let that program write its scenario, add this to a copy of it, and run the copy:

```yaml
limits:
  cell: {downlink: 400Mbps, uplink: 50Mbps, delay: 4ms, queue: 1MB, phones: 10000} # Or 1200
  links:
    n2: {rate: 1Gbps, delay: 5ms}
    n3: {rate: 1Gbps, delay: 5ms, queue: 2MB}
    n4: {rate: 1Gbps, delay: 1ms}
    sbi: {delay: 1ms}
  functions:
    amf: {at_once: 8, time: 100us}
    smf: {at_once: 8, time: 100us}
    ausf: {at_once: 8, time: 100us}
    udm: {at_once: 8, time: 100us}
    upf: {at_once: 8, time: 100us}
```

```sh
target/release/examples/measure phones 100000 runs/scale
cp runs/scale/scenario.yaml limited.yaml                  # And add the limits
target/release/rusty-core batch --record runs/limited limited.yaml
```

## A run with everything

The numbers above are for phones that send no traffic. In
[`first-dataset.yaml`](../scenarios/first-dataset.yaml), 1,000 phones on 4 gNBs also send
traffic for a minute, with faults and with phones that misbehave:

| | Time | Per phone | Memory | Per phone |
|---|---|---|---|---|
| Nothing recorded | 0.34 to 0.43 s | 0.34 to 0.43 ms | 20 MiB | 20 KiB |
| Everything recorded | 0.87 to 1.18 s | 0.87 to 1.18 ms | 38 MiB | 39 KiB, and 134 KB of files |
| The same without JSONL, the default | 0.89 to 1.00 s | 0.89 to 1.00 ms | 40 MiB | 41 KiB, and 24 KB of files |

This is the whole program, measured from outside in five runs of each kind,
on 25 December 2026, on another machine than the numbers above. It includes what does not
depend on the number of phones, which counts for more with only 1,000 of them. So do not
multiply it. The run has 332,000 events, 332 for each phone. The last line is from 27 December, on yet another
machine, where the run had 376,000 events and took 1.03 to 1.23 s with JSONL. Repeat it with GNU time:

```sh
/usr/bin/time -v rusty-core sim scenarios/first-dataset.yaml runs/first-dataset >/dev/null
```

## Many runs at once

[`batch`](scenarios.md#many-at-once) runs scenarios side by side, one on each processor. These are 24 runs of
[`first-dataset.yaml`](../scenarios/first-dataset.yaml) with different seeds, and 12 when recorded. Each has 1,000 phones
for 60 s of virtual time:

| At a time | Nothing recorded | Recorded |
|---|---|---|
| 1 | 8.5 to 9.0 s, 165 times real time | 9.7 to 9.8 s, 74 times real time |
| 2 | 4.4 to 5.2 s, 300 times real time | 4.7 to 5.2 s, 147 times real time |
| 4 | 2.3 to 2.7 s, 570 times real time | 2.5 to 2.8 s, 277 times real time |

So four processors do three and a half times the work of one, and the memory grows with the runs that go on at the same time,
here by about 35 MiB for each recorded one. With the allocator of [a release](#per-phone), the 24 runs took 2.9 s on four processors. With
that of musl they took 15.5 s, more than on one.

Since then, `batch` also waits until each recording is on the disk, so that it survives a power failure. That adds
0.1 to 1.6 s to the 12 recorded runs on four processors, as the disk allows.

Measured on 27 December 2026 on a shared cloud machine with 4 processors, an Intel Xeon at 2.1 GHz. To
repeat it:

```sh
rusty-core batch --seeds 1-24 --jobs 4 scenarios/first-dataset.yaml | tail -n 1
rusty-core batch --seeds 1-12 --jobs 4 --record runs/many scenarios/first-dataset.yaml | tail -n 1
```

## Runs per hour

How many runs a machine makes in an hour follows from the scenario and the machine:

> **Runs per hour = 3600 × runs at once ÷ seconds of one run**
>
> **Runs at once** = the processors, or the memory ÷ the memory of one run if that is less

**The seconds of one run** are a sum. Count how often each of these happens in the run, multiply by its microseconds, add
all up and divide by a million:

| Microseconds for each | `batch` | `batch`, recorded | The same with N2, N3 and N4 | `sim` | `sim`, recorded |
|---|---|---|---|---|---|
| The run itself, once | 3,500 | 8,200 | 8,600 | 5,200 | 11,600 |
| Phone that registers and opens a data session | 210 | 380 | 400 | 300 | 480 |
| Packet of traffic, in either direction | 3.6 | 11.5 | 14 | 7.5 | 17 |
| Burst of traffic, in addition to its packets | 3 | 11 | 10 | 7 | 13 |
| Phone that wakes up after it was [quiet](scenarios.md#quiet-phones) | 75 | 145 | 155 | 120 | 195 |
| Measurement of a phone with a [place](scenarios.md#movement) | 0.9 | 2.9 | 2.9 | 0.9 | 3.0 |
| The same, for each gNB in the scenario | 0.05 | 0.06 | 0.06 | 0.05 | 0.06 |
| Handover | 65 | 135 | 140 | 105 | 175 |

- **Phones:** one that registers again counts again, for example after a restart of the AMF.
- **Quiet phones:** each time one wakes up, and once more for each of them. They have hardly any handovers.
- **Packets:** all that phones and hosts send. Phones that [`real_packets`](scenarios.md#traffic) leaves out, such as all of a group with
  `"0%"`, send one for each burst and direction instead, however large it is. Without that key, no phone is left out.
- **Measurements:** phones × seconds that they are there × 5, or whatever `measure_every` says. Each gNB costs three to five times
  as much if the phones share a large area: if gNBs × km² are more than 1.25 × phones, or more than 10,000.
- **Handovers:** about one for each 60 m that a phone goes, plus five times the way between two measurements. That is for
  many gNBs about 500 m apart. It is up to 40% more often at 200 m, and half as often at 2 km or with only two gNBs.
- **Movement is for `urban_macro`.** In one test with movement, a run took 1.6 times as long with `urban_micro` and 1.3 times with
  `rural_macro`, and phones had twice and 0.6 times as many handovers.

**The memory of one run** is 10 MiB with `batch` and 20 MiB with `sim`, or 75 and 105 MiB if recorded, and 12 KiB for each
phone, or 16 with a recorded `sim`. The map of the radio adds up to 64 MiB if phones move.

**What makes little difference:** gNBs, if no phone has a place: 200 of them took 2 to 3% longer than one. Time in which nothing
happens: an hour took as long as a minute, or a quarter longer if recorded. The size of packets, unless they are recorded: with 100
octets instead of 1,200, a run took a tenth less, or a quarter to a third less if recorded. The table is for large ones.

**An example:** 1,000 phones on 10 gNBs for 10 minutes, each with a burst of 20 packets every 10 seconds, recorded with `batch`. That is
about 58,000 bursts and 1.16 million packets. So 8,200 + 1,000 × 380 + 1,160,000 × 11.5 + 58,000 × 11 microseconds are 14.4 seconds, and
four processors make 3600 × 4 ÷ 14.4 = 1,000 runs per hour. Measured: 14.3 seconds. Each run needs 87 MiB, so 350 MiB in all.

**How exact it is:** the script below made up 66 scenarios that the numbers were not fitted to, with 100 to 3,300 phones, 2 to 40
gNBs, traffic, movement or both. Half of them took at most 7% more or less than it said, 58 at most 20%, and the worst one
was off by 54%, with fast phones between only two gNBs. The [reference batch](https://github.com/aruizrab/rusty-core/issues/1048) of our
weekly trial, with faults and a restart of the AMF, took 4 to 5% less.

- **Your processors have another speed.** Make two runs of yours for each processor, such as `batch --seeds 1-8` on four, and
  correct the seconds by how far off they are: the time of the batch × processors ÷ runs. Don't time a single recorded run, because
  it [uses a second processor](#a-thread-for-the-recording) and ends sooner. A processor of a cloud is often only half a core,
  which this machine does not show.
- **Runs side by side do not slow each other down** here, with up to four on four processors. We have not measured larger machines.
- **The disk can be the limit.** The events take about 190 octets for each packet, 220 MB for each run of the example. With N3, the packets
  themselves [come on top](#recording-traffic). `batch` waits until all of it is on the disk.
- **`batch` needs less than `sim`,** because `sim` prints a line for each message, also if nobody reads them.
- Not in the formula: `jsonl`, `profile_b`, [limits of the network](scenarios.md#limits-of-the-network), and what [contracts and policies](scenarios.md#policies-that-change) do.

Measured on 31 December 2026 with the downloaded v0.5.0 for x86-64, on a shared cloud machine with 4 processors, an Intel Xeon. For
v0.4.0, phones, packets and movement cost the same within 10%. To measure another version or machine, in
[a clone](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/CONTRIBUTING.md#build-and-run):

```sh
scripts/measure-runs.py path/to/rusty-core --only batch,batch-events
```

## A thread for the recording

If there is a second processor, `sim`, `play` and `run` write the recording on a thread of its own, and
[`batch`](#many-runs-at-once) does so if there are two processors for each run that goes on at the same time. The files are the same. The numbers
above and in the next section are for one thread. These are for the whole program `sim`, on the same machine before and after:

| Recorded run | One thread | Two threads | Memory |
|---|---|---|---|
| 100,000 phones as above, everything recorded | 52 s | 33 s | 995 and 1,001 MiB |
| [`first-dataset.yaml`](../scenarios/first-dataset.yaml) | 0.9 s | 0.7 s | 42 and 60 MiB |
| 200 cameras as below, Parquet | 6.0 to 6.7 s | 4.2 to 5.0 s | 46 and 69 MiB |
| 200 cameras as below, Parquet, N2, N3 and N4 | 7.9 to 8.2 s | 5.4 to 5.5 s | 46 and 68 MiB |

With much traffic, the recording takes longer than the run, which then waits for it. Copying the packets for the other
thread also costs something: both together need up to a third more processor time. With one processor there is no second thread.

Measured on 28 December 2026 on a shared cloud machine with 4 processors, an Intel Xeon at 2.3 GHz, the first line once and
the others twice. To get the numbers for one thread, start the program with `taskset -c 0`.

## Recording traffic

Phones that send much make a recording large, because every packet is in the event table. This is 200 cameras on
4 gNBs for 30 s of virtual time. They exchange 0.58 million packets of up to 1,358 octets.

| Recorded | Time | Events | Captures | Memory |
|---|---|---|---|---|
| Nothing | 2.3 to 2.6 s | | | 12 MiB |
| Parquet | 6.1 to 6.2 s | 0.11 GB | | 42 MiB |
| Parquet, the default, N2, N3 and N4 | 7.9 to 8.1 s | 0.11 GB | 0.80 GB | 42 MiB |
| JSONL, N2, N3 and N4 | 10.9 to 11.2 s | 5.10 GB | 0.80 GB | 12 MiB |
| Both, N2, N3 and N4 | 14.5 to 15.3 s | 5.21 GB | 0.80 GB | 43 MiB |

So Parquet alone, [the default](datasets.md#events), saves 85% of the space and almost half of the time of both here. Every packet is in the
events three times, because three nodes send it on its way, and JSONL has each of its octets as two digits. The data
in simulated packets is zeros, which Parquet compresses to almost nothing. That is why it is smaller than the capture
of N3, too.

Measured on 27 December 2026 in two runs of each kind, on a shared cloud machine with 4 processors. To repeat it, change
[`traffic.yaml`](../scenarios/traffic.yaml): four gNBs, and as its only group `count: 200`, all four in `gnbs`,
a profile with `{preset: simple_camera/1, open_session_after: 500ms}` and
`real_packets: "100%"`. Its phones register at `0s` with `over: 1s`.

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

**Memory:** 14% is left when recording, which features that store more for each phone will need. Until 31 December 2026
it was nothing: a phone took 10.46 KiB when recorded, and 9.00 since
[#1171](https://github.com/aruizrab/rusty-core/issues/1171). The largest maps of the AMF, the SMF, the UPF and the run
hold pointers now, because half of each map stays empty when phones come one after the other. The parts that are there
before the run starts, 2.9 KiB per phone, are the next candidates.

**Time:** nothing for the default on the machines that we saw. When a run is recorded, most of the
rest goes to checksums, to the operating system, and to the Parquet file.

## What helped

Until 25 December 2026, a recorded run took 64 s and 1.05 GiB on this machine, for the same files:

- The compiler optimizes the whole program at once (`lto` in `Cargo.toml`). This takes a tenth off
  every run.
- Curve25519 uses tables that are computed in advance. This takes another tenth off a run without
  recording.
- The program writes the lines of `events.jsonl` itself instead of through Serde.
- It writes `keys.json` during the run instead of keeping all keys until the end.

One day later, less copying took another tenth off a recorded run, again for the same files: memory for
captured packets is used again, hexadecimal digits are written many at a time, and a message
on N2 is read once for the capture and the tables.

The `BTreeMap` of the standard library reserves room for eleven entries as soon as it has one. A map with
room for what it holds, for the few things that each phone has, took a run from 1.78 GiB to 0.92 GiB.

An enum is as large as its largest variant. The one for all kinds of nodes was as large as the AMF,
for each phone too. Now the large ones have memory of their own, which saves 0.9 KiB per phone.

## A map of our own

The compiler writes the code of a `BTreeMap` again for each pair of types, and the core has about 150. This was 27% of
the code that everybody downloads who opens the core in a browser. So all code uses the `BTreeMap` and `BTreeSet` in
[`collections`](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/crates/pure/types/src/collections/mod.rs) of the crate `types`. They do the same with a third of the code:
a vector of parts with up to 64 entries, and an index of where each part begins. On 31 December 2026 we compared them with
those of the standard library, in the same code:

| | Standard library | Ours |
|---|---|---|
| Download of the core for browsers, compressed | 1,640,012 octets | 1,502,236 octets |
| Memory for each of 100,000 phones | 8.80 KiB | 8.16 KiB |
| Time for each of 100,000 phones, median of 4 runs | 206 µs | 194 µs |
| Instructions for each recorded phone, which CI limits | 5.046 million | 5.059 million |
| Scheduler with 100,000 nodes | 5.5 million inputs per second | 5.3 million |
| Scheduler with a million nodes | 5.2 million inputs per second | 4.7 to 5.0 million |
| Scheduler with three million nodes | 4.9 million inputs per second | 3.2 million |
| 1,500 recorded phones in Node.js, median of 5 runs | 7.72 s | 7.78 s |

Three things helped the speed. The first part is in the map itself, so a small map needs one allocation. And the index has copies of
the keys next to each other. Without them each step of a search read another place of the memory, and a run with 100,000
phones took 12% longer. When a part becomes empty at the front, as in a queue, its place in the index stays until half of
the index is like that. Otherwise each part that goes moves the whole index.

With more entries it falls behind, because an entry in the middle of the index moves half of it.

A map that shrinks gives its memory back: two parts next to each other are joined once both are less than a quarter full, and
a vector with much more room than entries gets a smaller one.

## Packets of phones in real networks

With [`run`](run.md#real-networks), one TCP connection of a phone, through the tunnel of the gNB, the core and N6 to a host:

| Way | From the phone | To the phone |
|---|---|---|
| Ordinary sockets | 1.7 to 2.1 Gbit/s | 1.4 to 1.7 Gbit/s |
| A TUN device | 1.8 to 2.3 Gbit/s | 1.5 to 1.7 Gbit/s |

One thread of the core handles the packets of all phones and all signaling. It is busy nearly all the time at these speeds, so
all phones share them, and more connections do not make it faster. Threads that read and write add up to 90% of another processor core.

Measured on 27 December 2026 with a release build, with the radio, the phone and the host on the same machine with four processor cores
(Intel Xeon at 2.1 GHz), in six runs with sockets and four with a TUN device. Such a machine varies much: the version before, which put every
packet into words also when it did not [print](run.md) them, had 1.4 to 1.7 and 1.0 to 1.3 Gbit/s with sockets in runs in between, about a fifth
less. A real radio is much slower, so usually it sets the limit. Recording needs more time for each packet and is not in these numbers.

If a phone sends much at once, the kernel drops what the socket of N3 has no room for, and a connection can fall from Gbit/s to
less than 10 Mbit/s. So the program asks for 4 MiB, and gets at most what `net.core.rmem_max` allows. The usual 208 KiB were enough on
this machine, because Linux gives twice of what is asked for. With 64 KiB they were not. `run` warns at the start if it gets less than usual. If a phone is far slower than you expect,
allow more:

```sh
sudo sysctl net.core.rmem_max=4194304
```

This is one of our tests, so it needs [a clone](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/CONTRIBUTING.md#build-and-run). To repeat it on a machine whose kernel has no SCTP loaded:

```sh
cargo test --release -p rusty-core --test speed --no-run     # Prints the name of the program.
sudo target/release/build/.../speed-... --ignored --nocapture tcp_of_a_phone

# Also with a recording, and phones that register:
sudo RECORD=yes CAPTURE="capture: {interfaces: [n2, n3, n4]}" target/release/build/.../speed-... --ignored --nocapture tcp_of_a_phone
sudo RECORD=yes PHONES=10000 WITHIN=0 target/release/build/.../speed-... --ignored --nocapture many_phones

# With a TUN device, and a host at an address of this machine:
sudo ip tuntap add rusty0 mode tun
sudo ip link set rusty0 up
sudo ip route add 10.0.0.0/9 dev rusty0
sudo ip address add 192.0.2.9/32 dev lo
sudo ACCESS="access: tun, device: rusty0" HOST=192.0.2.9 target/release/build/.../speed-... --ignored --nocapture tcp_of_a_phone
sudo ip link delete rusty0
sudo ip address delete 192.0.2.9/32 dev lo
```

### Recording in real time

The same connection with ordinary sockets, on another machine than above:

| Recorded | From the phone | To the phone | Events that are missing |
|---|---|---|---|
| Nothing | 2.3 to 2.6 Gbit/s | 2.3 to 2.6 Gbit/s | |
| The events | 1.8 to 1.9 Gbit/s | 1.8 to 2.0 Gbit/s | None |
| The same with `allow_gaps: true` | 1.9 to 2.0 Gbit/s | 1.9 to 2.0 Gbit/s | None to 13% |
| The events, N2, N3 and N4 | 1.3 to 1.6 Gbit/s | 1.3 to 1.6 Gbit/s | None |
| The same with `allow_gaps: true` | 1.7 to 1.9 Gbit/s | 1.6 to 2.1 Gbit/s | 10 to 30% |
| The events on the thread of the core, as with one processor | 1.1 Gbit/s | 1.1 Gbit/s | None |
| The same on that thread with N2, N3 and N4 | 0.9 to 1.0 Gbit/s | 0.9 Gbit/s | None |

So at the highest speed, writing the recording takes longer than what the core does. The core then waits, or [events are
missing](run.md) with `allow_gaps: true`. That gains little with the events alone, and about a quarter with the captures. More than half of the
time of the second thread goes to the Parquet file.

Tried with an earlier version: with the allocator of [a release](#per-phone) and `allow_gaps: true`, up to 7% of the events were missing, and
about 30% with the captures. When the disk stopped for three seconds, also with `allow_gaps: true`, the connection kept its speed, and what
happened then was missing. Without the second thread, it fell to a quarter.

### Phones that register

These phones conceal their identity with `profile_b`, register and open a data session. All of them are at one gNB, over our own SCTP:

| Phones | Recorded | All have a session after | One phone needs (median, 99%) |
|---|---|---|---|
| 10,000 at once | Nothing | 3.5 to 3.6 s | 0.07 s, 0.09 s |
| 10,000 at once | The events, N2, N3 and N4 | 3.4 to 3.7 s | 0.07 s, 0.08 to 0.09 s |
| 10,000 at once | The same on the thread of the core | 3.5 s | 0.09 to 0.10 s, 0.19 to 0.22 s |
| 1,000 in each second | Nothing, or the events, N2, N3 and N4 | | 0.01 s, 0.01 s |

"At once" is as fast as the simulated radio of the test can: about 2,800 phones in a second. So it sets the limit here. The thread
with the functions of the core needs 0.23 ms for a phone, with or without a recording beside it, and 0.34 ms if it also writes it. So
it would be busy all the time at about 4,300 and 3,000 phones in a second. On slower machines, the core comes to its limit earlier.

Measured on 28 December 2026, mostly in two runs of each kind, on a shared cloud machine with 4 processors, an Intel Xeon at 2.3 GHz.
