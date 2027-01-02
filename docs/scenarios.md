# Scenarios

A scenario is one YAML file that describes a whole experiment. The same
scenario, seed and version of Rusty Core give the same bytes in simulation.

## Run

```sh
rusty-core sim scenarios/one-ping.yaml [directory]
```

This prints the hash of the scenario, its seed, and one line for each thing that
happens: virtual time in seconds, the node, and what it did. Of a message it
shows only the name and length, because some messages carry keys.

- **Another seed** than that of the file: `rusty-core sim --seed 7 scenarios/one-ping.yaml`. The recording has the scenario
  with the seed that was used, so it gives the same again without the option.
- **The directory** gets its name only once the [recording](datasets.md) is complete. Until then, that of `runs/7` is
  `runs/.7.unfinished`, where you can watch the files grow, with a file `runs/.7.lock`. If the run is killed, both stay, and
  the next `sim` with the same directory deletes them. For a name with more than 200 characters, these two have a number in its place.
  If several machines may record for the same directory at the same time, their shared file system must
  [pass on file locks](#several-machines).
- **The exit code** is 0 if the run did what it should, and 3 if it failed. The [others](command-line.md#what-they-have-in-common)
  mean that there was no run, or no recording of it.

A run fails if, at the end:

- a gNB is not connected to the core, or not over [Xn](#movement) to another gNB, although it should be;
- a phone is not registered, although the timeline makes it register, does not make it
  leave after that, and its `subscription` is `valid`. So it also fails if a phone never hears a gNB that it may use, also if it is told to leave later. But [one that reached a gNB before](#phones-that-go-out-of-range) does not;
- a phone is registered, although the core should not know it or has a wrong key, or
  although the timeline makes it leave;
- a phone with a `valid` subscription does not have a data session that the timeline
  makes it open and does not close, or a phone has any other data session. One that the network ended while the phone
  [slept](#quiet-phones) does not count, although the phone hears of it only when it connects again;
- a phone with a `valid` subscription did not get an answer to each `ping` in a data
  session that is open before that moment and that no step ends at that moment, or a phone got any other answer. Links or
  cells with a delay can lose a ping while the gNB [lets the phone go](#quiet-phones), but then this does not fail the run;
- a phone in a group did not get all the [traffic](#traffic) that it asked for, apart from packets that
  were lost while it went to another gNB, dropped because too many waited while it [slept](#quiet-phones) or had just opened its data session, or waited in
  vain because it was at a gNB that its [UPF](#upfs-and-servers) does not reach. The last line says how many these were;
- a step that is not `optional` never began, because what it [waited for](#waiting-for-something-to-happen) did not happen, or
  the run ended before everybody had done it.

#### Phones that go out of range

Nobody can say how it ends for a phone that reached a gNB, even if that turned it away, and then heard none that it may use. So this does not fail the
run:

- that it is not registered, or has other data sessions than it should, if it is out of range at the end, or was less than 30
  seconds before and still registers or opens or closes sessions. A phone whose gNB was [switched off](#gnbs-that-come-and-go)
  has the same 30 seconds;
- the same, if a step told it something else than a ping while it was out of range, or while it still did such things
  afterwards. That stays so if it was switched off and on again meanwhile, and
  until a step makes it `register` again. Until then, whatever later steps do to its sessions does not fail the run either;
- that it did not hear what the network ended, if it was out of range some time before and had no active connection then;
- pings without an answer that were under way at that time, and those that were sent up to 10 seconds after it, because the
  network may still catch up with what it could not do meanwhile;
- pings that it could not send because its data session was not open yet, also later, until a step makes it `register` again.
  If it has to register anew, it may do so only 10 seconds after it is back (T3511, TS 24.501 §10.2);
- traffic that it did not get, at any time of the run. The last line does not count that.

[`play`](playing.md) runs a scenario step by step or in real time instead.

With steps that interfere with messages or nodes, as [faults](#faults) do, nobody can say what should happen. So the run
succeeds even then, and its last line names what would be wrong without them. That is also true with `fault: false`. Only
the last point of the list makes such a run fail too.

A recording says in [`validation.json`](datasets.md#is-the-dataset-valid) whether the dataset is valid, which
is more than whether the run failed.

A phone can `register` several times. It then drops its connection, whatever it is
doing, and starts again with the temporary identity and the keys that it has. If a
registration fails, the phone tries again by itself like a real one, for example ten
seconds after the core did not answer. For that, `stop` has to leave enough time. A phone that
is refused before its signaling is protected, such as one with a `wrong_key`, tries again after
30 to 60 minutes, because anyone could have sent the refusal (TS 24.501 §5.3.20.2).

A phone can only open a data session once it is registered (TS 24.501 §6.1.1). If it is told to before, for example
because a fault delays its registration, it does so as soon as it is registered. That holds only while it is registering
or going to try again by itself, also in another tracking area, and until it has to `register` anew or to leave. A
`close_session` in the meantime ends the wait for the session that it names, and the phone does not open it.

A phone can leave by itself (`deregister`, `switch_off`) or be removed
(`network_deregister`), which also ends its data sessions. After that it stays away until
it has to `register` again, with one exception below. A phone
that left by itself then uses the keys that it has. One that was removed forgets them and is
authenticated again (TS 24.501 §5.5.2.3.2), unless it had no connection when it was removed:
the core cannot call it yet, so it does not learn of it. That is the exception: when an
`open_session`, `close_session` or `ping` makes it ask the core for a connection, or it says that it is
[still there](#quiet-phones), the core tells it to register from the start, and it does so by
itself. So with the usual time, a phone that was removed while it slept is registered again
after an hour at most, and `sim` reports that at the end. A `register` at the same time as a
`network_deregister` wins, because the core hears of the removal first.

Every slice leads to one data network, `internet`. **Only IPv4 data sessions with it
work so far.** A phone that asks for `ipv4v6` gets an IPv4 session. The core refuses the
other types and other data networks, and then the run fails, unless the timeline closes the
session again. A scenario cannot change what the core uses:

| What | Value |
|---|---|
| Phones | 10.0.0.1 to 10.127.255.254, [a part of it](#upfs-and-servers) for each slice and UPF |
| gNBs, towards the UPFs | From 10.128.0.1 on |
| SMF | 172.16.0.1 |
| UPFs | From 172.16.0.2 on, in the order of their names |
| Hosts that answer pings and traffic | 198.51.100.1 is `internet`, then the [servers](#upfs-and-servers) in the order of their names |
| Quality of service | 5QI 9, up to 100 Mbit/s to the phone and 50 Mbit/s from it. A session is only [held to these rates](#rates-that-are-kept) if the scenario has `contracts` or a step that sets a rate, and [cells, links and core functions](#limits-of-the-network) can have limits |

With a directory, the run is also [recorded](datasets.md) there.

You can check any scenario without running it:

```sh
rusty-core validate scenarios/one-phone.yaml
```

This prints the hash, or each problem with its line and column.

### Limits

A small file can describe a run that takes days or all of the memory. So give a run limits if its scenario comes from somebody else:

```sh
rusty-core sim scenario.yaml runs/limited --max-phones 1000 --max-events 10000000 --max-time 10min \
  --max-memory-mib 1024 --max-recording-mib 1024
```

They work with `sim`, `batch`, `play`, `restore` and `fork`, in any order, and without them nothing is limited. With `batch`, each
run has all of them for itself, so with `--jobs 8` the memory can be eight times as much.

- `--max-phones` refuses the file before it takes any memory, and `--max-memory-mib` does if the phones with their streams of traffic, the gNBs or the text alone
  need more. Each octet of the text counts as 185, because many short steps and profiles need so much. Each gNB in a list
  counts as 110, because the name of a [group](#groups-of-gnbs) stands for all of its gNBs.
- `--max-time` is real time, such as `90s` or `2h`. The limits of events and memory end the same run at the same place, and that of
  the recording does not, because its size depends on when it is written.
- `--max-memory-mib` limits an estimate of what the phones and everything on its way need. The program itself needs 20 to 40 MiB more.
  A recording needs up to about 60 MiB, and its measurements can need as much as the limit again, because they stay in memory until
  the end. They only get that large with a short `measure_every`, and a run that ends because of them ends at another place each time.
- A recording can get larger than `--max-recording-mib` by what waits to be written: about 30 MiB more were the most in tests, with
  `jsonl` and large packets.
- `--max-time` counts from the start of the run. Before that, the network is made, which takes about 2 seconds for
  500,000 phones, or 5 for 4,000 gNBs if phones move between all of them. `--max-phones` and `--max-memory-mib` bound that.
- A run that reaches a limit ends there, says which limit it was, and fails with [exit code 3](command-line.md#what-they-have-in-common).
  Its recording is complete up to there, and [says so too](datasets.md#runs-with-limits). A file that is refused gives 2, or in a
  batch 3 like a run that failed. In `play`, a full recording ends and the run goes on.
  If `restore` or `fork` reaches a limit before the run is where it was saved, it records nothing
  and gives 2, or 1 for `--max-time`, because the same command can be faster on a machine that has less to do.

### Many at once

`batch` runs a list of scenarios side by side in one process, each file with each of the seeds:

```sh
rusty-core batch --seeds 1-100 --record runs/many scenarios/first-dataset.yaml scenarios/one-ping.yaml
```

| Option | Says | If absent |
|---|---|---|
| `--seeds` | The first and the last seed, or only one | Each file runs once, with its own seed |
| `--jobs` | How many runs go on at the same time | As many as there are processors |
| `--part` | Which part of the runs to do, such as `0/50`, see [Several machines](#several-machines) | All of them |
| `--record` | Where to make a [directory](datasets.md) for each run, such as `runs/many/one-ping-seed-7`, and [a line about it](#which-runs-there-are) | Nothing is recorded |
| `--then` | A program that gets each recording, see [A program of your own](#a-program-of-your-own) | |
| `--then-delete` | That a recording is deleted once this program had it | They stay |

It prints a line for each run once it and all before it are done, in the order of the list, or by name with `--part`:
what `sim` says at the end, and the checksum of the recording. The last line says how many succeeded, and how fast that
was. If any failed, the [exit code](command-line.md#what-they-have-in-common) is 3, or 1 if starting the batch again can help.
With `--record`, one more line names the [invalid datasets](datasets.md#is-the-dataset-valid), if there are any.
The exit code does not depend on them.

- **Each run is the same as alone.** The runs share nothing, so neither the others nor `--jobs` change a byte. A
  recording has the scenario with the seed that was used, and `sim` makes the same recording from it. For that,
  `seed` has to be a plain number in the file.
- **A run that fails does not stop the others.** That is also true for a file that cannot be read or is not
  valid, and for a bug that ends a run. But the system ends all of them if the memory runs out. Each run needs as much
  [memory](performance.md) as alone, so use `--jobs` if they are large.
- **It goes on where it was.** Start the same command again after an interrupt or a crash: finished runs stay, and the
  others are made. A directory gets its name only once it is complete. Until then it is in `.unfinished`, and the next
  `batch` there deletes what a killed one left.
- **Nothing is overwritten.** The same `--record` with other seeds or files adds to what is there. A run fails if its
  name is taken by another scenario, seed or version, or by something else.
- **Runs are called like their files**, so two files in one list need different names. The empty
  file `.lock` in the directory belongs to `batch`.

#### Which runs there are

Next to each directory, `batch` writes a file such as `runs/many/one-ping-seed-7.json`, with one line of JSON:

| Key | Says |
|---|---|
| `name` | The name of the run and its directory |
| `scenario`, `seed`, `version` | As in the [manifest](datasets.md#repeat-a-run) |
| `succeeded` | Whether it ended as it should |
| `valid` | Whether the [dataset is valid](datasets.md#is-the-dataset-valid) |
| `result` | The text that `batch` prints about it |
| `sha256` | The checksum of the recording |
| `handed_over` | Which [programs of yours](#a-program-of-your-own) had the recording |
| `deleted` | Whether `--then-delete` applied to it |
| `cut_by` | Only if it reached one of its [limits](#limits): the options with all of them |

A run that has this file is finished, and `batch` does not make it again. So once the file is there, you can move the
directory away or delete it, also while the batch goes on. To make a run again, delete both. A run that ended wrong counts as finished too, because it
would end the same way. If it reached one of its [limits](#limits), it is only finished for a batch with the same limits, which are in
`cut_by`, and others say what to delete. One that could not be recorded, for example because the disk was full, has no file and is tried again.

All these files together are the table of the batch: `cat runs/many/*.json` puts them into one, and
[DuckDB](https://duckdb.org) reads them, and also the events of all runs, as they are:

```sql
SELECT name, seed, result FROM 'runs/many/*.json' WHERE NOT succeeded;
SELECT filename, count(*) FROM read_parquet('runs/many/*/events.parquet', filename = true) GROUP BY ALL;
```

#### A program of your own

`--then` starts a program for each recording as soon as it is complete, for example to compress it and send it away:

```sh
cat >send.sh <<'END'
#!/bin/sh
set -e
name=$(basename "$1")
part=$ARCHIVE/$name.$$.part
tar -czf "$part" -C "$(dirname "$1")" "$name"
mv "$part" "$ARCHIVE/$name.tar.gz"
END
chmod +x send.sh
mkdir -p archive
ARCHIVE=$PWD/archive rusty-core batch --seeds 1-100 --record runs/many --then ./send.sh --then-delete scenarios/one-ping.yaml
```

- **What it gets:** the directory, with its whole path, as its only argument. Everything else, such as addresses and
  passwords, it can take from the environment, which is that of `batch`. It is started directly and not through a shell, so no name of a file becomes
  a command. The [line about the run](#which-runs-there-are) is next to the directory, in `"$1.json"`, and says
  whether the run succeeded. The program gets the runs that failed too.
- **If it fails**, which it says with an exit code other than 0, the recording stays, also with `--then-delete`. The batch goes on, names these
  recordings at the end, and its exit code is 1. Start it again, and it calls only the program for them.
- **If it is slow**, the batch waits: as many programs run at the same time as `--jobs` allows runs, and each has to end before the next run starts in its place.
  So no more than that many recordings wait on the disk.
- **It can get a recording twice**, for example if the machine dies before `batch` could write down that it had it. If only
  `batch` was killed, the first call may even still go on. So it should put its result in place only when it is whole, and
  replace what is there, as above.
- **Another program gets the recordings too.** `batch` remembers each program as you wrote it after `--then`. So you can first
  try one, or call several, one command after the other. Use `--then-delete` only for the last.
- **It has only one recording at a time** and should change nothing but this one. No run reads the files of another, so it cannot change what they record.
- **What it prints** goes to the standard error of `batch`, so that the standard output has only the lines of the runs.
- A recording that is gone is given to nobody, and that is no failure. One that was made without `--then` is handed over when you add it later.

[In a container](container.md#a-program-for-each-recording), the program has to be in the image.

#### Several machines

Give each machine the same version, the same files in any order, the same seeds, and another part. Parts count from 0, so with
three machines they are `0/3`, `1/3` and `2/3`:

```sh
rusty-core batch --seeds 1-100 --part 0/3 --record runs/many scenarios/first-dataset.yaml
```

Each finds its runs by itself, without a queue or any contact. Together the parts are the whole batch, each run once, with the
same bytes. If a machine dies, start its part again.

- **Directories:** the machines can share one, or each has its own, and you copy them together afterwards. A machine that
  goes on with the part of another needs the `.json` files of that part, or it makes all its runs again.
- **The same part twice at the same time** costs only time: the first to finish a run keeps its place, and the other sees that it is the same.
- **A shared file system** must pass on file locks between the machines, as NFS does unless it is mounted with `nolock`
  or `local_lock`. Otherwise a machine takes the unfinished runs of another for left behind and deletes them, and those fail.
- **On a server or in Kubernetes**, take the files in [On servers and clusters](clusters.md).
- **More parts than runs** leave some without any, which then succeed.

## Format

Start from [`one-phone.yaml`](../scenarios/one-phone.yaml).
[`scenario.schema.json`](scenario.schema.json) describes every key. Editors
that support JSON Schema use it for completion when the file starts with:

```yaml
# yaml-language-server: $schema=../docs/scenario.schema.json
```

| Section | Says |
|---|---|
| `format` | Version of the file format, always 2. For older files, see [Files in format 1](#files-in-format-1) |
| `seed` | Start of all random streams |
| `network` | Identity of the network, its slices, its [UPFs and servers](#upfs-and-servers), how it protects signaling, and its [equipment register](#devices-that-are-not-allowed) |
| `radio` | How well phones hear the gNBs, for phones that have a place or [move](#movement). Can be absent |
| `limits` | What cells and links [can carry](#limits-of-the-network), and how much time core functions need. Can be absent, and then nothing has a limit |
| `gnbs` | Simulated base stations, by name |
| `gnb_groups` | [Groups of base stations](#groups-of-gnbs) that are alike. Can be absent |
| `phones` | Simulated phones, by name, and what is [special about each one](#single-phones) |
| `contracts` | What the network lets phones do, by the name of the [contract](#contracts). Can be absent |
| `profiles` | What phones are and do by themselves, by the name of the [profile](#profiles). Can be absent |
| `groups` | [Groups](#groups) of phones that belong together. Can be absent |
| `timeline` | What happens and when, as [steps](#steps) with names: what phones do, what goes [wrong](#faults) on purpose, and what the operator of the network changes |
| `capture` | Interfaces to record, whether to export the test keys, whether to add a [decrypted copy](datasets.md#encrypted-messages) of N1, how often to [measure](datasets.md#measurements), and in which [formats](datasets.md#events) to write the events |
| `starts_at` | The time of day at which the run starts, such as `"06:00"`, for [habits](#habits). Can be absent if no time of day is used |
| `stop` | When the run ends |

Quote identifiers that consist only of digits, such as `"1"` or `"000001"`.
`validate` also reads them without quotes, but an editor takes them for numbers
and marks them as wrong.

Every section but `radio`, `limits`, `gnb_groups`, `contracts`, `profiles`, `groups` and `starts_at` is required, and
unknown keys are errors, so a file never relies on something that this version ignores.

Everything needs a name of its own, because steps and the output only have that to tell things apart. So a gNB, a
phone, a group of either, a UPF and a server cannot share a name. Nor can one be called `amf`, `ausf`, `udm`, `smf`, `internet` or
`timeline`, nor `nssf`, `pcf`, `eir` or `nsacf` if the network has one, or like a phone or gNB of a group, such as `sensors-1`. Only a UPF can
be called `upf`.

Subscriber keys are not in the file. They are generated from the seed. Every
phone may use all slices of the network, at most 16, unless it, its group or its profile has a `slice`. The
lowest one is its default, which it gets when it does not ask for a slice.

[Slices](#slices) says how a phone asks for others.

A phone or group can have `authentication: eap_aka_prime`. The core then asks these phones to prove who they
are with EAP-AKA' instead of 5G-AKA, `5g_aka`, the default (TS 33.501 §6.1.3.1). The home network makes that choice for each
subscriber. Of EAP-AKA', fast re-authentication, protected result indications and asking for an
identity are left out, because the core never uses them.

A scenario must also make sense as a whole. For example, a phone must connect to
a gNB that exists, and no step may come after the end of the run. After each
`register`, the phone can leave once and the network can remove it once. Both may
happen, so that they can collide. A phone can open a data session only while it is
registered. After each `open_session`, the phone and the network can each close the session
once. The schema cannot express these rules, so use `validate` to be sure.

## UPFs and servers

User plane functions (UPFs) forward the packets of phones between gNBs and the data network. A network has one called
`upf`, unless the section `network` lists others. It can also have servers besides `internet`, for example one near some
gNBs. Try [`several-upfs.yaml`](../scenarios/several-upfs.yaml).

```yaml
network:
  plmn: 999-70
  slices: ["1"]
  upfs:
    central: {servers: [internet], weight: 3}
    edge: {gnbs: [west], servers: [cache, internet], upfs: [central]}
    spare: {servers: [internet], weight: 0}
  servers:
    cache: {}
```

| Key of a UPF | Says | If absent |
|---|---|---|
| `gnbs` | The gNBs that it reaches (N3) | All |
| `servers` | The servers that it reaches (N6), among them `internet`, the host in the center that is always there | All |
| `upfs` | Other UPFs to which it is connected (N9). It is enough if one of the two says so | None |
| `slices` | The slices whose data sessions it takes. It gets none if it reaches no server | All |
| `weight` | Its share of the data sessions, 0 to 65,535 | 1 |
| `limits` | What its links can [carry](#limits-of-the-network), where that is not as in the section `limits` | As in the section |

A server has no keys, so write `{}`. A network has at most 256 UPFs and 253 servers besides `internet`.

- **The core chooses the UPF when a data session opens** (TS 23.501 §6.3.3.3), among those that reach the gNB of the
  phone and a server, serve the slice, work, and have an address left. It takes the nearest one, which is the one that
  reaches the fewest gNBs.
  Equally near ones share the data sessions by `weight`: the next one goes where, counted with it, there are the fewest open
  ones of the slice for the weight, and to the first name if that is equal. So with the same weights, they take turns.
- **If that UPF has just lost its state, or does not answer, the core chooses again**, but not later than 15 seconds after
  the first time. The phone asks anew after 16 seconds, which replaces what the core is still trying. If the only ones
  left have lost their state, the data session waits until one works again, which the SMF reports as `DataSessionWaits`.
  Until the core has noticed after 12.5 seconds that a UPF does not answer, other data sessions can still go there
  ([#868](https://github.com/aruizrab/rusty-core/issues/868)).
- **`upf_choice: weighted`** in the section `network` makes all of them share, however near they are. The default is
  `nearest`.
- **A UPF with `weight: 0` is a spare.** It only gets data sessions if no other UPF can take them, even if it is nearer.
- **If no UPF is left, the core refuses the data session.** That also happens in a slice that no UPF near the phone serves,
  which `validate` does not report if the slice has a UPF elsewhere.
- **The events say what was chosen and why.** In a scenario with more than one UPF, the SMF reports `UpfChosen` with a
  `reason`, such as `Nearest` or `OnlyOneWorking`, or `NoUpf`. [Events](datasets.md#events) lists them.
- **The core does not know which server a phone is going to use**, so give a UPF near the phones all that they need.
- **A phone reaches the servers of its UPF.** The key `server` of a `ping` or of a [group](#groups) names one, and is
  `internet` if absent, also for a `ping` of a group that exchanges its traffic with another one. `validate` refuses it
  if no UPF reaches both the gNB and the server, but if the core chooses another UPF than you expect, it drops the
  packets with the reason `NoRoute`. It also goes by the slice if the [group](#groups) has the key `slice`. The core
  decides on the slice of other phones during the run, so only `sim` finds out that no UPF near them serves it.
- **A data session keeps its UPF.** A phone is not handed over to a gNB that none of its UPFs reach. It stays at its gNB
  and keeps its data session, however bad the signal is. If only some of its data sessions have a UPF that reaches the
  gNB, the phone goes there, and the others carry nothing until it is back. The same happens to all of them if it has no
  connection when it gets there
  ([#737](https://github.com/aruizrab/rusty-core/issues/737)). There, a phone with something to send asks for its
  data session again after 10 seconds, then after 20 and 40, and then once a minute, and at once at another gNB. For
  packets that come for it, the SMF waits as long before it tries again, and the UPF drops them in the meantime. The
  core ends this wait when it learns that the phone is at another gNB, which is when it is handed over, connects or
  registers again. It does not learn where an idle phone is, so one that is back can miss packets for up to a
  minute. The same holds whenever a gNB cannot set up a session again. These times are our
  choice (TS 24.501 §5.6.1.4.1, NOTE 1, leaves it to the phone). `validate` gives a hint if phones whose `mobility`
  says so can move to a gNB that their UPF does not reach. The [traffic](#traffic) that they miss there is no failure of
  the run, whoever sends it: the last line says how many phones were at such a gNB, and
  [`validation.json`](datasets.md#is-the-dataset-valid) names them. A `ping` there gets no answer,
  and that is still a failure.
- **Each UPF has a fixed number of addresses for phones**, also if nobody uses it. Count the slices of
  each UPF that reaches a server, and add them up. If that is at most 16, it is 524,286 for each slice of a UPF, and half
  as many each time that this sum doubles. With 256 UPFs, it is 32,766 with one slice and 2,046 with 16. More data
  sessions go to other UPFs, or are refused if none is left.
- **The core does not send packets from one UPF to another yet**
  ([#736](https://github.com/aruizrab/rusty-core/issues/736)). So `upfs` has no effect so far, and `validate` refuses
  a gNB that would need it to get to a server.

Phones at different UPFs have addresses from different ranges. [Steps](#steps), captures, tables and
[measurements](datasets.md#measurements) have the name or the address of each UPF. A UPF that loses its state only takes the
data sessions of its own phones along.

## Slices

A phone asks for the slices in `requested_slices`, a key of `phones` and `groups`, for example `["1", "2"]`.
It gets those that it may use, or else its default one. The core tells it which it may not use and
why, and the phone reports them as `SlicesRefused` in the events of a run. It does not ask for a refused
slice again before it is switched off with `switch_off`. If only its area lacks the slice, it may also ask again
in another area or after it left the network, and if the slice was only [full](#slices-that-are-full), the phone asks again by
itself. A phone that the core rejects for a reason that is not about slices
forgets all refusals. [`slices.yaml`](../scenarios/slices.yaml) shows this. Its data
session goes to the default slice if it got that one, and otherwise to the lowest one that it got.

### Slices that go away

By default, the AMF decides which slices a phone gets. With `nssf` in the section `network`, it asks a network slice
selection function (NSSF, TS 29.531), and [steps](#steps) can take slices away during the run:

```yaml
network:
  plmn: 999-70
  slices: ["1", "2", "3"]
  nssf: {}
# and so on
timeline:
  no-slice-2: {at: 3s, for: 4s, who: nssf, do: withdraw_slice, slice: "2"}
  no-slice-3: {at: 0s, who: nssf, do: withdraw_slice, slice: "3", tracking_areas: ["000002"]}
```

| Key of `withdraw_slice` | Says | If absent |
|---|---|---|
| `slice` | The slice that goes away, one of the network | Required |
| `for` | After how long it comes back | It stays away |
| `tracking_areas` | Where it goes away | Everywhere |

If several steps take a slice away at the same time, it comes back in an area once the last of them there is over.
Without such a step, phones get the same slices as without an NSSF.

The core says that a slice that went away is not available in the area of the phone, so the phone may ask again in
another one. This is what happens to phones:

- A phone that registers while a slice is away gets the slices that are left. If it finds none, it is not registered. With
  `requested_slices`, it tries again every 12 minutes until it gets one (TS 24.501 §5.2.2.3.3) or is told something else, and without, it does not try
  again by itself.
- A registered phone with a connection learns at once that a slice goes away or comes back, and its data sessions in
  a slice that goes away end. It does not open them again by itself, also not when the slice is back. In the events of a run, this is `SlicesChanged`
  of the phone and the AMF. A slice that comes back can also end sessions: a phone that asks only for slice 2 gets its
  default slice while 2 is away, and loses that again when 2 is back.
- If the core gets no answer from such a phone, it asks five times in 30 seconds, and then again when the phone next sends
  something. The gNB learns the new slices together with the phone.
- One without a connection learns it when it connects again, and one that is being handed over learns it after that.
  A handover into another tracking area can change its slices too.
- A registered phone that loses all its slices also loses its connection. It registers again at once, and the core
  rejects that as long as there is no slice for it. A phone with `requested_slices` tries again every 12 minutes, and
  others wait until they are told to `register`. One that [moves](#movement) also tries again as soon as it uses a
  gNB in another tracking area. With `requested_slices`, it can come back to the area without its slices and be rejected
  there again, and without, it [keeps away](#quiet-phones).
- Until a phone with `requested_slices` tries again, it sends nothing and opens or closes no data session (TS 24.501
  §5.1.3.2.1.4.4), also if the slice is back already. A data session that it is told to open meanwhile is opened then. A `ping`
  and its traffic are not sent, because its sessions end when it registers again.
- A phone with `requested_slices` that was rejected and is told to `register` before the 12 minutes are over may not ask
  for the slices that it was refused (TS 24.501 §5.5.1.2.5). It gets its default slice, and if it was registered before,
  nothing tells the core that it wants others. It asks for them again in another tracking area, or after it was told to
  `deregister` or `switch_off`. If its default slice is away too, as always in a network with one slice, the core rejects it with
  `NoSuitableCells`. Then it does not try again by itself, except in [another area or after 12 hours](#quiet-phones) if it moves. So
  do not tell phones to `register` that wait for a slice.
- A phone whose `requested_slices` are all unknown to the network has only its default slice. If that goes away, it
  waits like a phone without `requested_slices`, after one more try.

Each step is a change of its own, also if two begin at the same moment. A phone can then learn of one after the other.

The NSSF does not repeat what it tells the AMF. If that is lost, because of a fault for example, the AMF learns of the
change with the next one, or when a gNB comes or goes.

A phone opens its data sessions in one slice: its default if it gets that one, or else the lowest one that it asks for.
If this slice goes away at any time, a run does not fail because the phone is not registered, has no data session,
or gets no answer to a ping. [`slice-outages.yaml`](../scenarios/slice-outages.yaml) shows phones that register before,
while a slice is away and after it is back.

### Slices that are full

An operator can sell a slice for so many devices. With `nsacf` in the section `network`, a network slice admission control
function (NSACF, TS 29.536) counts who uses a slice, and lets nobody in once it is full:

```yaml
network:
  plmn: 999-70
  slices: ["1", "2"]
  nsacf:
    slices:
      "2": {phones: 6, sessions: 8}
```

| Key of a slice | Says | If absent |
|---|---|---|
| `phones` | How many phones can be registered in it at the same time, at least 1 | Any number |
| `sessions` | How many data sessions can be open in it at the same time, at least 1 | Any number |

A slice needs one of the two. This is what happens when it is full:

- A phone gets the other slices that it asked for, or its default slice if there are none. The core tells it that the slice is
  full (`TooManyPhones` in `SlicesRefused`), and how long to wait, between 32 and 62 seconds. That time is another
  one for each phone. Then the phone asks again by itself, as often as needed. Before that it does not get the slice, also
  not in another tracking area. The same happens if a slice that [went away](#slices-that-go-away) comes back and others
  take all the places.
- A phone that got no slice at all stops waiting if it registers before its time is over, because it is told to `register` or
  [moves](#movement) to another tracking area. It may not name the full slice yet (TS 24.501 §5.5.1.2.5, cause 62), so the
  core rejects it with `NoSuitableCells` if it has no default slice for it. Then the phone has to keep away from that
  area (cause 15 there), also when its time is over. It comes back if it is told to `register` after that, or if it moves
  to an area that has not rejected it so. One that moves also tries the others again [after 12 hours](#quiet-phones).
- A default slice with a limit for `phones` is only for phones that ask for it in `requested_slices` (TS 24.501 §5.5.1.2.4).
  The core rejects a phone that could get nothing else. If it has no `requested_slices`, `validate` says so, and it does not
  come back by itself.
- If the phone asked for `requested_slices` and gets one of them later, it can lose the default slice that it had meanwhile,
  and its data sessions there end. It [asks for them again](#sessions-that-a-phone-asks-for-again), and gets them in the
  other slice.
- A data session that finds no room is refused with `InsufficientSliceResources`. The phone
  [asks for it again](#sessions-that-a-phone-asks-for-again) later.
- Phones without a connection count as long as the core has them registered, so one that vanished keeps its place until
  the core gives it up.

If the function does not answer, phones get in after 10 seconds and data sessions after 3. If it restarts, it has forgotten
who is there, and counts only those that come or register again after that. So for a while, there can be more than the limit.

These numbers are not in the section `limits`, so [`scale`](#limits-of-the-network) leaves them as they are.

Once a slice was full for a phone, nobody can say in advance what it gets. So a run does not fail because that phone
is not registered, has no data session, or gets no answer to a ping. [`full-slice.yaml`](../scenarios/full-slice.yaml)
shows phones that wait for others to leave.

### Policies that change

By default, a data session may do what the `subscriber` or its slice says. With `pcf` in the section `network`, the
SMF asks a policy control function (PCF, TS 29.512) about each data session. A [step](#steps) can change the answer for a
slice during the run, also for the data sessions that are open:

```yaml
network:
  plmn: 999-70
  slices: ["1", "2"]
  pcf: {}
# and so on
timeline:
  limit: {at: 3s, for: 4s, who: pcf, do: change_policy, slice: "2", session_rate: {uplink: 1Mbps, downlink: 5Mbps}}
  urgent: {at: 5s, who: pcf, do: change_policy, slice: "1", five_qi: 8}
```

| Key of `change_policy` | Says | If absent |
|---|---|---|
| `slice` | The slice whose data sessions change, one of the network | Required, but see `phone_rate` and `flows` below |
| `for` | After how long the change ends | It stays |
| `session_rate` | The most that each data session may send as `uplink` and receive as `downlink`, or one of them. Each is a number up to 65535 with `kbps`, `Mbps`, `Gbps` or `Tbps`, and at most `4Tbps` | As before |
| `five_qi` | How urgent its traffic is and how much of it may get lost, as a 5QI without a guaranteed rate from TS 23.501 table 5.7.4-1: 5 to 10, 69, 70, 79 or 80 | As before |
| `serving_priority` | What goes first in a [full cell](#who-goes-first-in-a-full-cell), 1 to 127. Lower goes first | As before |

A change needs `session_rate`, `five_qi` or `serving_priority`, or several of them. If several changes of a slice overlap, the one that began last counts for
what it says, and the others for the rest. When one is over, data sessions may do what the others say.
Without such a step, they may do the same as without a PCF.

- A data session that opens during a change has it from the start.
- The core changes an open one with its phone, its gNB and the UPF. In the events of a run, this is `PolicyChanged` or
  `PolicyReverted` of the PCF, `SessionChanged` of the phone and `DataSessionChanged` of the SMF.
- The core does not call a phone without a connection for this. The data session changes when the phone uses it again.
- During a handover through the AMF, the data session changes once that is over, or after 16 seconds if the AMF refused
  it at once. A new `phone_rate` stops the handover instead, and the gNB begins another one.
- If a fault loses what the PCF tells the SMF, the PCF repeats it after 2 seconds, and then after pauses twice as long.
  After more than eight minutes without an answer it gives up and reports `ChangeUnanswered`. Then the data session
  keeps what it has until the next change.
- Another `five_qi` only changes what goes first in a [full cell](#who-goes-first-in-a-full-cell).
- A step with [`flows`](#flows-of-their-own) leaves all of that as it is, and gives some streams a flow of their own.

The AMF also asks the PCF about each phone that registers (TS 29.507): how much all its data sessions may use together.
That is 1 Gbit/s each way, or what a step with `phone_rate` says, which can be less or more:

```yaml
  slow-phones: {at: 2s, for: 2s, who: pcf, do: change_policy, phone_rate: {uplink: 20Mbps, downlink: 50Mbps}}
```

`uplink` and `downlink` mean the same as in `session_rate`, and at least one of them has to be there. Such a step
has no `slice`, and of several at the same time the newest counts for what it says. It counts for all phones, and their gNB learns it: with the first data
session, with a phone that moves to it, or at once if it changes in between. In the events of a run, a change is
`PhonesLimited` or `LimitEnded` of the PCF, and for each phone that uses its data session then, `PhoneLimited` of the
gNB and `LimitChanged` of the AMF. A limit that comes with a data session or a move has no event of its own, but is in
the message. Without a PCF, the limit is always 1 Gbit/s each way. If a fault loses what the PCF tells the AMF, the
PCF repeats it in the same way, and reports `LimitUnanswered` if it gives up. If a fault loses the question of the
AMF, the PCF does not know the phone, which then keeps the 1 Gbit/s of its subscription until it registers again.

#### Rates that are kept

**As soon as a scenario has a [contract](#contracts), or a step with `session_rate`, `phone_rate` or `flows`, phones,
gNBs and UPFs keep to all rates in the whole run**, and drop what is more. That includes the time before and after the
step, and rates that neither a contract nor a step says, such as the usual 50 Mbit/s from a data session and 100 Mbit/s to it. In
other runs, nobody drops anything because of a rate. If a contract or such a step [is added to a live
run](control-api.md#calls), that counts from then on.

| Rate | Who drops what is more |
|---|---|
| Of a data session | The phone for what it sends, and the UPF in both directions |
| Of all data sessions of a phone together | The gNB in both directions |
| Of all data sessions of a phone in one slice, if its contract has a `slice_rate` | The gNB in both directions |
| `highest` of a [flow of its own](#flows-of-their-own) | The gNB and the UPF in both directions |

- **A rate is an average over two seconds.** After a quiet time, a phone can use what two seconds allow at once. So it
  can too at a gNB that begins to count, which is after each handover and whenever a sleeping phone connects again.
  In two seconds, 1 Mbit/s are 250,000 octets of IP packets.
- **A higher rate counts from now on.** A phone that has used up a rate has also used it up right after it rises, so a
  burst in the first two seconds can still lose packets. The same goes for the rate of the whole phone when another data
  session opens.
- **The gNB never lets more through than all open data sessions of a phone may use together**, also if `phone_rate` is
  higher.
- **What is more is dropped at once** and never waits, unlike in a [cell or link](#limits-of-the-network) with a limit. Nobody sends it
  again. Of a burst that stands for many packets, those that fit go on.
- Such a loss is no fault. Each has a [row in the dataset](datasets.md#limits), and once there is one, nobody expects that
  every ping is answered and all traffic arrives.

[`policy-changes.yaml`](../scenarios/policy-changes.yaml) shows data sessions that open before and during a change.

## Devices that are not allowed

A network can check the device of a phone and not only its subscription, for example to keep stolen ones out. With
`eir` in the section `network`, it has an equipment identity register (5G-EIR, TS 29.511). `prohibited` lists the phones
and groups whose devices the register does not allow. One phone of a group cannot be listed by itself, and a group that
a live run adds, also as a copy of a listed one, is not on the list:

```yaml
network:
  plmn: "999-70"
  slices: ["1"]
  eir: {prohibited: [phone-2]}
```

Each simulated phone has a device of its own, which follows from its SUPI. When a phone registers, the AMF asks it for
the identity of its device (IMEISV) and asks the register about it (TS 23.502 §4.2.2.2.2). The core rejects a phone
whose device is not allowed with cause 6, illegal ME, and `sim` does not expect it to get in. If the register does not
answer within 10 seconds, the phone gets in, so that a failing register does not take the network down. The event tables
have the question and its answer on the interface `neir`, and the AMF reports `DeviceChecked` with the answer, or
`DeviceNotChecked`. `eir: {}` checks every device and forbids none. Without `eir`, no phone is asked.

## Steps

Everything that happens in a run by plan is a step of the `timeline`. Each one has a name of your choice, which the
output and the [event tables](datasets.md#events) show:

```yaml
timeline:
  join: {at: 1s, who: phone-1, do: register}
  crowd: {at: 5s, who: sensors, do: register, over: 30s}
  lossy: {at: 20s, for: 10s, who: {interface: n2}, do: drop, chance: "10%"}
  crash: {at: 40s, who: amf, do: restart}
```

| Key | Says | If absent |
|---|---|---|
| `at`, `after`, `with`, `each_after`, `when` | [When it begins](#when-a-step-begins) | One of them is required |
| `who` | Who does it, or to whom it happens: a name, a list, or [some of many](#who-does-a-step) | Required, except with `each_after`: then it is everybody who did that step |
| `do` | What happens | Required |
| `for` | After how long it is undone: a time, or a range such as `{from: 1s, to: 5s}`. Only for messages, slices, policies, limits, phones that [vanish](#phones-that-vanish), those with [other traffic](#other-traffic-during-a-run), and gNBs that are [switched on or off](#gnbs-that-come-and-go), [fail](#gnbs-that-fail), [get weaker](#gnbs-that-get-weaker) or lose their link | At the end of the run, except that phones and gNBs stay as they are |
| `over`, `gap`, `stages` | How the step [spreads](#many-phones-in-one-step) over many phones or gNBs | All at once |
| `every`, `times` | How often it [repeats](#steps-that-repeat) | It happens once |
| `fault` | Whether it is a fault, which the [labels](datasets.md#labels) of the event tables mark | `true` for what goes [wrong](#faults) and for phones that [misbehave](#misbehaving-phones), otherwise `false` |

What `do` can say depends on `who`:

| `who` | `do` |
|---|---|
| A phone, such as `phone-1`, a group, or a phone of a group, such as `sensors-7` | [What phones do](#what-phones-do) |
| A link, such as `{interface: n2, from: amf}` | `drop`, `delay`, `change`, `duplicate`, see [Faults](#faults) |
| A gNB, a [group of gNBs](#groups-of-gnbs), or one of its gNBs, such as `masts-3` | `switch_on` and `switch_off`, see [gNBs that come and go](#gnbs-that-come-and-go), and `restart`, `fail`, `disconnect` and `weaken`, see [Faults](#faults) |
| A core function, such as a UPF | `restart`, see [Faults](#faults) |
| A gNB, a core function, or a link | `change_limits`, see [Limits](#limits-that-change) |
| `nssf` | `withdraw_slice`, see [Slices that go away](#slices-that-go-away) |
| `pcf` | `change_policy`, see [Policies that change](#policies-that-change) |

- **The order in the file means nothing.** At the same moment, a step comes after the one that it names in `after`,
  `with` or `each_after`. Others go in the alphabetical order of their names.
- **What is undone at a moment comes before what begins then.**
- **At `0s`, the network starts first**, so a phone can register then. Only what is wrong with links is so from the start.
- **A step does not wait** for what the one before leads to. Leave some time in between, or say with `when` what it
  has to wait for.

### When a step begins

| Key | The step begins |
|---|---|
| `at` | At this time since the start of the run, or at a random one in a range, such as `{from: 10s, to: 20s}` |
| `after` | When another step is over: the last phone of a group had its turn, all rounds of `every` are done, and `for` has passed. Without `for`, the step is over at once, and what it did stays |
| `with` | Together with another step |
| `each_after` | For each phone on its own, when its part of another step is over. Not for slices that go away and policies that change, where `after` says the same |
| `when` | When something [happens](#waiting-for-something-to-happen) |
| `wait` | This much later than the keys above say, or a random time in a range later. Not with `at` alone |
| `within` | Only if `when` happens before this much has passed |
| `optional` | `true` if it is fine that it never begins |

```yaml
timeline:
  join: {at: 1s, who: sensors, do: register, gap: 10ms}
  open: {each_after: join, wait: 2s, who: sensors, do: open_session}
  crash: {after: open, wait: {from: 1s, to: 5s}, who: amf, do: restart}
  noise: {with: crash, for: 3s, who: {interface: n2}, do: drop, chance: "10%"}
```

- **A step begins once.** If it names another one, it counts from there.
- **`after` is about the time that the file gives**, and not about what comes out of it. A `register` is over once all
  phones were told, whether or not they are registered by then.
- **The seed decides a random time**, once for the step. The end of the range is not in it. The same seed gives the same
  time, whatever else is in the file.
- **For steps that name one with `each_after`**, that one begins when the step before it does, plus `wait`, and is over
  when the step before it is over, plus `wait` and its own time. When the phones have their turns does not matter.
- **`validate` refuses** steps that wait for each other in a circle, for one that repeats without an end, or longer than
  the run.

### Waiting for something to happen

`when` describes a row of the [event tables](datasets.md#events) in the words of their columns. Try
[`crash-at-handover.yaml`](../scenarios/crash-at-handover.yaml), in which the AMF restarts in the middle of the first
handover:

```yaml
timeline:
  walk: {at: 1s, who: walkers, do: register, over: 5s}
  crash: {when: {kind: sent, interface: xn, name: HandoverRequest}, within: 5min, who: amf, do: restart}
```

| Key | Says | If absent |
|---|---|---|
| `kind` | `sent` or `received` for a message, `reported` for what a node says about itself, or `limit` for a [limit](#limits-of-the-network) that got full | Required |
| `name` | What the message or report is called | Any |
| `node` | Who sent it, got it or reported it: a node, `timeline`, or a group for any phone in it | Any |
| `peer` | The other side of a message, in the same way | Any |
| `interface` | Where the message is, such as `n2` or `xn` | Any |
| `limit` | Which limit it is, only for the kind `limit` | Any |
| `nth` | How many times it has to happen | Once |

- **It looks from the start of the run**, or from the moment that `at`, `after` or `with` gives. What happened before
  does not count.
- **The step begins at the same moment**, right after what it waited for, or `wait` later. Its `Began` row says which
  event that was.
- **To find the words**, run the scenario without the step and look at its event tables. `validate` refuses an event that
  the nodes in the file can't have, and lists those that they can. Encrypted messages have no name there, so wait for
  a report instead, such as `{kind: reported, node: phone-1, name: Registered}`.
- **For a [limit](#limits-of-the-network)**, `limit` is `downlink`, `uplink` or `phones` for a cell, `n2`, `n3`, `n4`,
  `n6` or `xn` for a link, `function` or `user_plane` for a core function, `session_rate` or `phone_rate` for a
  [rate](#rates-that-are-kept), `flow_rate` for that of a [flow of its own](#flows-of-their-own), `slice_rate` for that
  of a phone in a slice, and `included_data` for a phone that is stopped because its [data](#included-data) is used up.
  `{kind: limit, node: town, limit: downlink, name: Full}` waits until the cell of `town` is full.
  [Datasets](datasets.md#limits) lists the names. The rows `Full` and `Free` of a cell or function and
  `Refused` of a cell have no `peer`. A message that only waits has no row, so no step can wait for it. `validate` also refuses a limit that nothing in the
  file sets. Each direction of a link counts for itself: `node` is who sends, `peer` who gets it.
- **Only the simulation counts**, never a real clock. The same file and seed always give the same run.

If it never happens, the step never begins, nor do those that name it. The event tables then have a row `NeverBegan` with
the reason, the last lines of the output list these steps, and the run fails. With `optional: true`, that is fine, also
for the steps that wait for this one. It is also fine then that a [fault](#faults) strikes nothing.

If it happens so late that the run ends before everybody has done the step, in all its stages and `times`, the run fails
in the same way. So does a run with a step that begins at a time, but for so many that not all have their turn. The row is then called `CutShort`, and says how many times somebody would still have done it. For a
fault of messages, it counts its rounds. A phone that misbehaves repeats that by itself, so its `times` don't count here.

### What phones do

| `do` | The phone |
|---|---|
| `register` | registers, as described under [Run](#run) |
| `deregister` | leaves the network and stays on |
| `switch_off` | leaves the network because it is switched off |
| `vanish` | is gone without a word, as with an empty battery. See [Phones that vanish](#phones-that-vanish) |
| `network_deregister` | is removed by the network, because it may not use it |
| `open_session` | asks for a data session |
| `close_session` | asks to release a data session |
| `network_close_session` | loses a data session, because the network releases it |
| `ping` | sends one ping to a [server](#upfs-and-servers) in the data network |
| `move` | goes to another place, or moves in another way. See [Moving phones during a run](#moving-phones-during-a-run) |
| `hand_over` | is handed over to another gNB that it hears above the `lowest_level`, however weak that one is otherwise |
| `change_traffic`, `resume_habits` | sends and gets something else, or goes on with its own traffic. See [Other traffic during a run](#other-traffic-during-a-run) |
| `add_data`, `use_up_data`, `renew_data` | gets or loses [included data](#included-data) |
| `add_second_gnb`, `release_second_gnb` | uses another gNB too from now on, or only one again. See [Two gNBs at once](#two-gnbs-at-once) |
| `replay`, `flood`, `malformed`, `wrong_keys`, `take_over` | [misbehaves](#misbehaving-phones) |

A step about a data session has more keys, all optional:

| Key | Says | If absent |
|---|---|---|
| `session` | Number of the data session, from 1 to 15 | 1 |
| `session_type` | What it carries: `ipv4`, `ipv6`, `ipv4v6`, `ethernet` or `unstructured`. Only for `open_session` | `ipv4` |
| `dnn` | Name of the data network, such as `internet`. Only for `open_session` | The core chooses |
| `server` | The [server](#upfs-and-servers) that has to answer. Only for `ping`, and for `change_traffic`, whose traffic is with it | `internet` |

```yaml
timeline:
  join: {at: 1s, who: phone-1, do: register}
  connect: {at: 2s, who: phone-1, do: open_session, session: 2, dnn: internet}
  finish: {at: 5s, who: phone-1, do: close_session, session: 2}
```

A `ping` is a real packet, which goes through the gNB and the UPF. The phone waits ten
seconds for the answer. Leave some time
between `open_session` and `ping`, and between `ping` and a step that ends the session,
because a phone drops the answer once it gives up the session. If such steps come at the same
moment, the ping has to stay without an answer. So does one without a data session, which a phone
may also send.

Either side can release a session (`close_session`, `network_close_session`), or both at
once. Afterwards its address is free, and the phone may open another one right away. A phone
without a connection does not learn that the network released its session until it connects
again, because the core cannot call it yet. Until then it takes the session for open, so an `open_session` is refused
because the session is in use, and the run can fail.

`network_close_session` does nothing if the phone only asks for the session at the same time, because
there is none yet. Nor does `close_session`, unless the phone still waits to be registered, or for a connection
because it [slept](#quiet-phones). Then it has not asked yet, and does not any more. But if the core
[refuses the session for a while](#data-sessions-that-the-core-refuses) after a phone asked, the phone does not ask again. A phone that
still has a session does not open it again at the moment when it ends. And an `open_session` right before
a `register` of the same moment is lost. So leave some time between these steps too.

A phone only does this while it is registered. If it has lost its connection, it first asks the
core for a new one, also to send a `ping` or traffic in a session that it has. What it wants to send
waits until the core has connected the session again, but [not for long without a gNB](#gnbs-that-fail). If a step is not possible, the phone reports
that it could not. The same happens if the session is in use already, or if the network told
the phone to wait before it asks again. A phone that a step registers again starts without data
sessions.

### Other traffic during a run

With `change_traffic`, phones have other [traffic](#traffic) from one moment on, and with `resume_habits`, they go on with
their own. Their data sessions stay open. Try [`show.yaml`](../scenarios/show.yaml), in which most guests start to
stream at the same moment.

```yaml
timeline:
  goal:
    at: 10min
    who: {of: visitors, share: "80%"}
    do: change_traffic
    for: 2min
    traffic:
      replay: {every: 1s, first: random, uplink: {packets: 1, octets: 100}, downlink: {rate: 5Mbps}}
  pause: {at: 20min, who: visitors, do: change_traffic, traffic: none}
  over: {at: 25min, who: visitors, do: resume_habits}
```

| Key | Says | If absent |
|---|---|---|
| `traffic` | What the phones send and get from then on, written as for a [group](#traffic), or `none` | `behavior` is required |
| `behavior` | The name of one of their [behaviors](#habits), in place of `traffic` | `traffic` is required |
| `server` | The [server](#upfs-and-servers) that they exchange this `traffic` with | `internet` |
| `for` | After how long each phone goes on with what it had before, counted from its own turn | Until another step says so |

- **It replaces all of the traffic**, not single streams. To keep one, write it again. It then draws other random numbers.
- **What is hidden goes on.** Afterwards, a phone is where it would be without the step: its next burst comes at the same
  time and with the same size as in a run without it. What it did not send or get meanwhile is not made up for.
- **The newest change counts.** If it ends, the one before shows again, if that still lasts. `resume_habits` ends all of
  them, and nothing is left for `for` to undo.
- **It belongs to the phone**, not to its registration. So it can come before the phone registers, and stays if the phone
  leaves, vanishes or loses its session. Like all traffic, it only flows while the phone has the `session` that the
  stream uses. `validate` refuses a stream whose session nobody ever opens.
- **`behavior` needs everybody whom `who` can choose to have it** in the profile or group. What each phone drew once for
  it is the same as in its habits.
- **A phone without traffic of its own** can get some in this way, also one in `phones`. That sends every packet. Phones of a
  group with [`real_packets`](#traffic) keep to what the seed chose for them.
- **No packet is lost or counts twice** because of a change. What was asked for before still arrives and counts. If a host
  sends by itself, the phone tells it to stop, and what comes until then counts too.
  One thing is different: a phone has 256 ports for all its streams. If so many changes come so quickly that there is no
  free one left, for example every 100 ms with 32 streams each and a far server, late packets of the oldest ones are lost,
  and the phone reports `PacketDropped`.
- A phone without a connection asks for one to tell the host that. If it can't, or if what it says gets lost, it says it
  again when it still hears that stream more than a second later, or when it opens the session anew.
- **If nothing comes of a stream that the server begins** within 10 s after its first burst was due, the phone orders it
  again. That can be because the order got lost, the phone could not send it, or its [included data](#included-data) had
  run out. What was due until then is lost. If the way there and back takes longer than that, it orders a few times
  too often, and some bursts come twice.
- **A stream that a step gives has no [flow of its own](#flows-of-their-own) yet**, also if it has the name of one that has.
  It shares the rest of the session ([#1183](https://github.com/aruizrab/rusty-core/issues/1183)). The phone's own streams
  are in their flows again afterwards.
- **At the very moment of a change**, what is due then in the traffic of before may still be sent. What a host is late
  with then, because the phone had no connection to order it, is not. What the phone was about to send while it had no
  connection goes out as soon as it has one, but no more than 32 bursts, and [without a gNB](#gnbs-that-fail) only the newest. It reports the others as not sent. If a change
  of a host's stream is shorter than the way to that host, a burst in between can come twice.
- **`validate` does not check whether each of these phones opens the session.** Those without
  `open_session_after` only do so if a step says so.
- The [event tables](datasets.md#traffic-that-changes) say when each phone changed.

#### Sessions that a phone asks for again

A phone that wants a session and does not have it asks for it again by itself, and says so with `WillOpenAgain`. That is
so after the network did not answer, refused the session for a reason that passes, such as too little room, or lost it, for
example in a [restart](#faults), after it got a slice that had been [full](#slices-that-are-full), and after the phone had to register anew because the core did not know it any more.

- **It waits longer each time**: a random time between 5 and 10 seconds, then between 10 and 20 seconds, and so on up to
  between 5 and 10 minutes. Once it has the session, that starts anew. If the network says how long to wait, this time comes
  first. These waits are our choice: 3GPP says when a phone gives up after five requests, 80 seconds in all (TS 24.501
  §6.4.1.6), but not what it does later.
- **It stops** when a step closes the session (`close_session` or `network_close_session`), or has the phone register,
  leave or vanish, and when the network removes the phone. If a step closes the session while the phone is asking, it
  finishes this attempt of up to 80 seconds, which can succeed, but makes no other, also if it loses that session later. For the two steps of the network, the
  phone gets the command `StopWanting` too, because without a connection it could not tell them from a failure. It also
  gets that after an `open_session` at the moment when a step ends the session that it has.
- **It does not ask again** if the network says that it may not have the session, for example because its subscription does
  not include the data network. And it waits as long as it may not ask at all, for example after the network refused to
  update its registration.
- **A phone that leaves or vanishes and comes back** still may not ask until the time that the network gave is over (TS 24.501
  §6.4.1.4.2). If it is told to open the session before that, by `open_session_after` or a new `open_session`, it says so with
  `SessionNotOpened`, and asks some seconds after that time. If nothing tells it, it does not ask.
- **A later `open_session`** for the same number does not wait, unless the network gave the phone such a time. As long as the
  phone waits, the number is not in use. While it still closes the session, it is: the phone refuses the step (`SessionNotOpened`), and does not come back to it.

### Phones that vanish

With `vanish`, a phone is gone from one moment to the next, whatever it is doing. It tells nobody, and hears nothing.
Try [`dead-battery.yaml`](../scenarios/dead-battery.yaml), in which a crowd arrives, stays and leaves little by little.

```yaml
timeline:
  arrive: {at: 1s, who: visitors, do: register, over: 10min}
  dead: {at: 20min, for: {from: 1min, to: 10min}, who: {of: visitors, share: "10%"}, do: vanish, over: 5min}
  leave: {at: 40min, who: visitors, do: deregister, over: 20min}
```

| Key | Says | If absent |
|---|---|---|
| `for` | After how long each phone is back, counted from its own turn. It then registers again. If it is a range, the time is chosen once, for all of them | It stays away until another step tells it to `register` |
| `keeps_keys` | Whether it still has its keys when it is back, as after a time without coverage | `false` |

- **The network finds out by itself.** The gNB lets a phone go that it has not heard for five seconds, and reports
  `PhoneReleased` with the reason `PhoneSilent`. The core waits longer: it gives the phone up when it has been
  [silent for too long](#quiet-phones), which takes over two hours with the usual `periodic_update`. If the phone had no
  connection, nobody misses it before that. Five seconds is our choice, because 3GPP only defines how the phone detects a
  failed radio link (TS 38.331 §5.3.10.3), and not how the gNB does. There is one gap: if the last message of the phone
  was still on its way on a slow radio, and a fault then loses the answer to it, the gNB never notices.
- **A phone that comes back registers from the start**, at the gNB that it then hears best. If the network still counts it
  as registered, the AMF reports `StillRegistered` and ends what was left: the old connection and the data sessions (TS
  24.501 §5.5.1.2.8 f). Sessions that a step had opened stay closed, and what phones do by themselves, such as
  `open_session_after`, happens again.
- **It knows its temporary identity, but not its keys**, unless it had left the network before or `keeps_keys` is `true`:
  a phone stores its keys as valid only when it leaves (TS 24.501 §4.4.2.1). So the core authenticates it again. A phone
  that vanishes during its very first registration has neither.
- **Only who was registered, was registering or was about to try again by itself comes back with `for`.** If another
  step tells the phone meanwhile to `register`, `vanish`, leave or misbehave, that one counts, and `for` does nothing
  for this phone any more. Not so with `network_deregister`, which such a phone does not hear. A phone that is away
  cannot leave, so a step that tells it to makes the dataset [invalid](datasets.md#is-the-dataset-valid). To spare those
  who vanished, use `except`, as the example file does.
- **A phone that floods is not registered**, so it does not come back by `for`.
- **It is not a fault**, because it is everyday life. `fault: true` makes it one.
- A phone that is due back only after the end of the run stays away.

### gNBs that come and go

Try [`stadium.yaml`](../scenarios/stadium.yaml), in which gNBs of a stadium are on for a match only.

```yaml
gnb_groups:
  stadium:
    on_at_start: false
    # and everything else that a group needs
timeline:
  match: {at: 1h, for: 3h, who: stadium, do: switch_on}
  night: {at: 6h, for: 5h, who: [mast-2, mast-3], do: switch_off, over: 10min}
```

gNBs are on from the start, unless they have `on_at_start: false`. `for` undoes either word after that time.

- **`switch_on` starts a gNB.** It connects to the core and to its neighbors, and from then on phones hear it, as after
  [a failure](#gnbs-that-fail).
- **`switch_off` lets the phones go first.** The gNB asks the AMF to end the connection of each phone, which stays registered
  (TS 38.413 §8.3.2), and turns away those that want to connect or come from another gNB. It calls phones that rest
  first, so that they hear it. A phone that is on its way to this gNB is let go once it has arrived. Once all are gone,
  the gNB waits for 100 ms more, so that they get what it sent last. If the AMF does not answer, or a phone that rests
  does not hear the call, it waits for 5 seconds, and then for the same 100 ms. Then it is off, and the AMF knows that
  at once. All these times are our choice.
- **What a phone asks for around that time can take longer.** The gNB takes no new data sessions while it lets its phones go,
  and what is on its way to a gNB that is off gets lost. The phone still wants it, and asks again once it is connected,
  often at once, but after up to 30 seconds if an answer got lost (T3580 and T3511, TS 24.501 §10.2 and §10.3). Only a
  phone that wanted to close a session can still have it, and one that wanted to leave is gone.
- **Phones look for another gNB at once**, and connect there if they still have something to send. Without one they report `NoCell`,
  stay registered and wait, as after a failure. They have no connection then, so a phone that `network_deregister` removes
  before it connects again [does not learn of it](#run) and can register again by itself.
- **The gNB does not hand phones over first**, as a real one may (TS 38.300 §15.4.2.1), and does not tell its neighbors. Some
  packets on their way get lost.
- **It is no fault**: `sim` still checks at the end that phones have what the steps promise. It leaves out what nobody can
  say, such as pings that got lost from the beginning of the `switch_off` until 10 seconds after it, phones that hear no gNB any more, and
  phones that are [still busy](#phones-that-go-out-of-range) with what they were told before. If a phone is told something else than a ping while it
  hears no gNB or is still busy, or if the network removes it or ends its session right before the gNB lets it go, nothing is
  checked until it is told to register again. It does not count the packets of [traffic](#traffic) any more of phones whose gNB went
  off or came on again, for the rest of the run. A phone that is told to register and never reaches a gNB at all fails the run.
- **The newest step counts.** When its `for` is over, the gNB is again what the other steps want that still last, or else what
  it was before all of them. So a gNB that fails for five seconds during a `switch_on` is back after them, and still goes off when the
  `switch_on` ends. One that a `switch_on` repairs for a while during a `fail` is off again after that, until the failure is over.
- **Of steps with the same word, only the newest lasts.** A second `switch_on` moves the end of the first one, to its own `for` or to
  never.
- **If a gNB is wanted again while it lets its phones go**, it goes off and starts again at once. Phones that it
  turned away meanwhile do not wait any longer then, and what it said before does not count any more.
- **A `switch_on` with `for` leaves a gNB alone that is on for good.** It is not switched off after that time.
- **A gNB that is off on purpose** cannot fail, restart or lose its link. If it fails or restarts while it lets its phones go, it is off
  at once, and stays off for as long as the `switch_off` says.

### Who does a step

`who` can name one, several or some of many. Try [`crowd.yaml`](../scenarios/crowd.yaml).

| `who` | Means |
|---|---|
| `fans-7`, `fans`, `gnb-2`, `masts` | One phone, a whole group, one gNB, a whole [group of gNBs](#groups-of-gnbs) |
| `[fans, meters-1]` | All of these, which can be phones and groups, or gNBs and core functions |
| `{of: fans, share: "80%"}` | A share of them |
| `{of: fans, count: 20}`, `{of: masts, count: 2}` | Exactly so many of them. More than the group has are refused |
| `{of: village, profile: resident}` | Those of them who have this [profile](#profiles). With a list, one of these |
| `{contract: basic}` | The phones with this [contract](#contracts). With a list, one of these |
| `{at_gnb: north}` | The phones that are registered and use this gNB, or one of this group, at the moment when the step begins. With a list, one of these |
| `{step: stream}` | Those who have begun the step `stream` by then |
| `{of: fans, except: stream}` | Those who have not. Both keys take the name of one step |

The keys of a choice work together: `{of: fans, at_gnb: north, share: "50%"}` is about half of the fans that are there.
`share` and `count` choose last, from those who are left by the others.
With `profile`, `contract`, `at_gnb` or `step` alone, all phones and groups count. To choose from gNBs or core functions, always say `of`.
`share`, `count` and `except` need one of the other keys.

- **A `share` is the chance of each one**, so a small group can miss it: 80% of 200 fans were 154 in the example.
  `count` is exact, unless only the run shows that there are fewer to choose from, such as at a gNB. Then all of them
  do it, and the run goes on.
- **The seed and the name of the step decide who it is.** So two steps with the same share are for different phones,
  and `step` is for the same ones again. If the group gets more phones, a share stays the same except for the new
  ones. With `count`, a new one can take the place of another.
- **They are chosen once**, when the step begins, also if it repeats or has stages.

Whether a phone could do what it was told is often up to the run, for example if it is one of a share. The run then
does not fail because it was not registered or had no data session.

### Many phones in one step

If a step is for many, all do it at once. One of these keys changes that:

| Key | Says |
|---|---|
| `gap` | They do it one after the other, in the order of the list and their numbers, with this time in between |
| `over` | Each does it at a random time of its own, before this much has passed. The seed decides |
| `stages` | They do it in parts, such as a few first and then the others |

```yaml
timeline:
  leave:
    at: 40min
    who: fans
    do: deregister
    stages: [{share: "10%"}, {share: "50%", wait: 2min, over: 1min}, {share: "100%", wait: 2min, gap: 100ms}]
```

| Key of a stage | Says |
|---|---|
| `share` or `count` | How many have done it after this stage, so it has to be more than in the one before. All stages of a step use the same key. If the last one does not reach everybody, the others never do it |
| `wait` | How long after the stage before this one begins, which can be a range such as `{from: 1min, to: 5min}`. Required except for the first. The stage before has to be over by then. With a `share` and a `gap`, only its likely length counts, so a long queue can go on into the next stage |
| `gap` or `over` | How this stage spreads. If absent, all of it at once |

The last one has to be done before the end of the run.

### Steps that repeat

With `every`, the whole step happens again after this time: `every: 15min`. `times` says how often it happens in all,
and without it, it repeats until the run ends. Each round is for the same ones, and with `over`, each has a new random
time in it. The end of the run can cut the last round short.

- `over`, `for` and the whole queue of a `gap` have to fit into `every`, so that one round is over before the next.
  For phones that [vanish](#phones-that-vanish), `for` comes on top of the others, because each one is away for so long.
  If only the run decides who is in the queue, as with `at_gnb`, nobody checks that, and rounds can overlap.
- Links, `withdraw_slice` and `change_policy` need `for` too, because otherwise nothing would end between two rounds.
- `stages` and `every` exclude each other.
- A phone that [misbehaves](#misbehaving-phones) is told so once, and then does its rounds by itself.

### Misbehaving phones

A phone can also do what no honest one does, as a step says or by [habit](#attacks-as-a-habit). Try
[`misbehaving-phones.yaml`](../scenarios/misbehaving-phones.yaml).

| `do` | The phone sends |
|---|---|
| `replay` | messages that it sent before, octet for octet, picked at random from its last 32 |
| `flood` | requests to be registered, each on a new connection, without ever answering |
| `malformed` | messages with random damage or of random octets, most of them with valid protection (but then never a request to leave), and such packets if it has a data session |
| `wrong_keys` | messages that make sense, but are protected with keys that the core does not have |
| `take_over` | claims that it comes from another gNB, to get the connection of a phone that is [handed over](#movement) at this moment. It tries every identity that the gNB can have given such a phone, but does not have its key |

| Key | Says | If absent |
|---|---|---|
| `every` | The time from one message to the next | It sends only one |
| `times` | How many it sends. Needs `every` | Until the end of the run |

```yaml
timeline:
  join: {at: 1s, who: phone-1, do: register}
  break: {at: 5s, who: phone-1, do: malformed, every: 20ms, times: 500}
  join-again: {at: 20s, who: phone-1, do: register}
```

Without [limits](#limits-of-the-network) and faults, messages take no time, so a phone that is handed over arrives in the same instant in which the gNB
expects it. For `take_over` to meet it on its way, a fault has to delay it, as in
[`stolen-handover.yaml`](../scenarios/stolen-handover.yaml). A gNB that refuses a claim to a connection because of the
key reports `ArrivalRefused`.

A phone can misbehave at any time, also before it registers. It stops early when it has to
`register`, `deregister` or `switch_off`, or misbehave in another way. If it sent
something at the moment of the `register`, it registers 1 ns later, so that no answer to its
last message gets in the way.

While it misbehaves, and after that until it has to `register`, nobody can say in which state it
is. So the run does not check that, nor the number of its answered pings if it sent any in this
time, or at the moment when it started to misbehave. If it has traffic in this time, the run does not
check either how much of its traffic arrives, also after it registered again. All other phones have to get what they ask
for, or the run fails.

## Quiet phones

A gNB with an `inactivity_timer` ends the connection of each phone that has neither sent nor got anything
for that long, at least one second. The phone sleeps then, as real ones do most of the time. It stays registered
and keeps its data sessions.

```yaml
gnbs:
  gnb-1:
    id: 000001/24
    tracking_area: "000001"
    inactivity_timer: 10s
```

It connects again when it has something to send. If a packet for it arrives, the core calls it through the gNBs of its
tracking area, and the UPF keeps the packet meanwhile. That happens with [traffic](#traffic) that the host begins,
as in [`apps.yaml`](../scenarios/apps.yaml). Without an `inactivity_timer`, a phone stays connected until it leaves.

Real networks let a phone rest first (`RRC_INACTIVE`, TS 38.300 §9.2.2). With `rest_after`, a gNB does that after such a
time without anything to send. It has to be at least one second, and less than the `inactivity_timer` if there is one.

```yaml
gnbs:
  gnb-1:
    id: 000001/24
    tracking_area: "000001"
    rest_after: 2s
    inactivity_timer: 1min
```

A phone that rests has no radio, but for the core it stays connected. When it has something to send, it only asks its gNB, so
that it is back at once and the core has nothing to do. If something comes for it, the gNB keeps that and calls the phone.
[`resting-phones.yaml`](../scenarios/resting-phones.yaml) shows both.

- Up to 32 packets wait at the gNB for each phone. The last line of a run says how many it dropped.
- A phone that moves can rest on at the gNBs that are connected to its own over [Xn](#movement) and belong to the area
  where it is registered. It goes there without a word, and all of them call it. When it has something to send or hears
  a call, the gNB where it is gets what the last one knows of it, also the packets that wait. The core only learns where
  the phone is now, as after a handover (TS 23.502 §4.8.2.2).
- If it comes to a gNB in another area, it says so and rests on. At one that is not connected to its last gNB, it
  connects anew, and what waited for it is lost.
- A phone that does not answer three calls, or does not say now and then that it is still there, loses its connection.
- A phone that rests still counts in the [limit](#limits-of-the-network) `phones` of its cell.
- A phone without a data session, or whose sessions gave their radio back, does not rest (TS 38.331 §5.3.8.2).
- A phone does not rest while it uses a second gNB, or while a handover goes on.
- With `report_rests: true` in the section `network`, each gNB tells the core whenever a phone starts or stops resting (TS
  38.413 §8.3.5).

The core can do something similar for a single data session, while the phone stays connected. In the section `network`,
`session_inactivity_timer` says after how many seconds without a packet a session gives its radio back (TS 23.502
§4.3.7). It comes back when the phone or somebody else sends something in it. If the key is absent, a session keeps its
radio as long as the phone is connected.

```yaml
network:
  plmn: "999-70"
  slices: ["1"]
  session_inactivity_timer: 5s
```

A phone that moves tells the core when it comes to a gNB in another tracking area, asleep or not. It connects for that
and updates its registration, so that the core knows where to call it. Until the core has accepted that, a
phone without a connection sends nothing else, also if it takes several attempts or the phone goes back.

If none of its slices is in the area, the core rejects it. It then looks for a gNB in another tracking area and
registers there at once, and opens the data sessions that it lost by that [again](#sessions-that-a-phone-asks-for-again)
some seconds later. It does not come back to the area for 12 hours (TS 24.501 §5.3.13), also not in a handover. If its group has no gNB in another area, it waits for the 12 hours,
or until it is told to `register`. A phone with `requested_slices` gets another answer from the core, and [may come
back](#slices-that-go-away) to the area at any time.

If the network does not answer a sleeping phone, it asks again every 15 s. After five requests without an
answer it asks for nothing for a minute (TS 24.501 §5.6.1.7). A step that opens or closes a data session in that minute
fails at once, and pings and traffic are not sent. The phone still registers or leaves when a step says so, and it
answers if the core calls it. After the
minute, a single request without an answer brings the next minute of silence.

What a phone sends at the very moment when the gNB lets it go, or one of its sessions, can be lost. It repeats a request
to open or close a data session at once, on a new connection, and one for the radio of a session that it needs to send
something. A packet that is already on its way to the gNB is gone. That takes links with a delay. A phone that was leaving has left, but
the core takes it for registered until it comes back or was silent for too long. A packet that comes for the phone at
this moment can be lost too, because the core does not yet wait until the UPF has stopped sending
([#381](https://github.com/aruizrab/rusty-core/issues/381)). When only a session goes quiet, that takes slow links. With
traffic that a host begins, the run fails then. If the `inactivity_timer`, `open_session_after` and `every` are all the
same, change one of them a little.
With `rest_after`, the gNB still takes what comes within 60 ms after its command to rest. If the cell has a
[`delay`](#limits-of-the-network) of more than 30 ms, a phone can send something that comes later. That is lost too,
and the phone connects anew.

A phone without a connection connects every hour to say that it is still there. If the core hears nothing for four
minutes longer than that, it does not call the phone any more. After the same time once more, it gives the phone up and
ends its data sessions. In the section `network`, `periodic_update` sets another time. Phones can only be told 1 to 31
times `2s`, `30s`, `1min`, `10min`, `1h`, `10h` or `320h` (TS 24.008 §10.5.7.4a).

If a fault loses the message that ends a connection or lets a phone rest, the phone goes on as if nothing had
happened. It notices when it has something to send. After the core has let it go, refused what it asked for or told it
to register again, it ends the connection itself after 10 seconds, or after 5 if it was switched off. It does not do
that if it only has to register again and has a data session that can carry packets (TS 24.501 §5.3.1.3 e). A phone
that says nothing until then does not report that it is still there, and the core gives it up.

A phone that hears nothing, for example because of a fault, does not learn that the core gave it up. At the end of
a run, `sim` does not count it as registered, and does not count its data sessions. The same holds for a phone that has
said nothing since the AMF lost its state in a [restart](#faults).

```yaml
network:
  plmn: 999-70
  slices: ["1"]
  periodic_update: 10min
```

## Groups

A group stands for many phones, so that a file does not have to list each one. Try
[`two-groups.yaml`](../scenarios/two-groups.yaml).

```yaml
groups:
  sensors:
    count: 200
    first_supi: imsi-999700000001001
    gnbs: [gnb-1, gnb-2]
    slice: "3"
    open_session_after: 1s

timeline:
  sensors-start: {at: 1s, who: sensors, do: register, over: 30s}
```

| Key | Says | If absent |
|---|---|---|
| `count` | How many phones it has. All groups together have at most 500,000 | Required |
| `first_supi` | Permanent identity of the first phone. Each other one is one higher than the one before | Required |
| `gnbs` | The gNBs that the phones connect to, in turn. With `area` or `points`, each phone can use all of them and takes the one that it hears best | Required |
| `area`, `points` | Where the phones are, see [Movement](#movement) | They always hear their gNB |
| `profile` | The [profiles](#profiles) or [presets](presets.md) of its phones | The group itself has the keys that are marked with P |
| `subscription` P | What the core knows about the phones, as in `phones` | `valid` |
| `authentication` P | How they prove who they are, as in `phones` | `5g_aka` |
| `slice` P | The only slice in their subscription | All slices of the network |
| `requested_slices` P | The slices that each phone asks for, up to 8. They need not be in the subscription or the network | The core chooses |
| `contract` P | The [contracts](#contracts) of the phones. Does not go with `slice` | The usual rates |
| `open_session_after` P | Time from when a phone starts to register until it opens data session 1, with IPv4, each time that the timeline makes it register. More than zero. If it is not registered by then, it opens the session as soon as it is. If the timeline makes it register again or leave before, it does not | No data session by itself |
| `traffic` P | What the phones [send and get](#traffic) | Nothing |
| `behaviors`, `habits`, `early_or_late` P | What the phones do one after the other, in place of `traffic`. See [Habits](#habits) | They do the same all the time |
| `server` P | The [server](#upfs-and-servers) that the phones exchange this traffic with | `internet` |
| `mobility` P | How the phones [move](#movement) | They stay where they are |
| `two_gnbs` | Which share of the phones can use [two gNBs at once](#two-gnbs-at-once), such as `50%` | `0%` |
| `real_packets` | Which share of the phones sends every packet, such as `"10%"` | `"100%"` |

The phones have the name of the group and a number: `sensors-1`, `sensors-2` and so on. They do nothing before the
timeline tells them to `register`, all of them with one [step](#many-phones-in-one-step) or each with one of its own. All
steps of phones work for them too.

Large groups need memory: a release build used about 4.9 GB for 500,000 phones with a data
session each, and nothing recorded. [Speed and memory](performance.md) has more numbers.

What a phone is and when it does something depends only on the seed, its group and its own
SUPI. So changing a group, or adding phones to it, leaves the other phones as they were.
What the core gives a phone, such as its IP address, can still change, because all phones
share the core.

### Groups of gNBs

`gnb_groups` stands for many gNBs that are alike, such as those of a stadium or a city:

```yaml
gnb_groups:
  masts: # masts-1 to masts-12, in three rows of four.
    count: 12
    first_id: 000101/24
    tracking_area: "000001"
    grid: {from: {x: 800, y: 0}, spacing: 300, columns: 4}
groups:
  fans:
    gnbs: [masts, town]
    # and everything else that a group needs
timeline:
  crash: {at: 10min, who: {of: masts, count: 3}, do: restart}
```

| Key | Says | If absent |
|---|---|---|
| `count` | How many gNBs it has. All groups together have at most 1000 | Required |
| `first_id` | gNB ID of the first one. Each other one is one higher than the one before | Required |
| `tracking_area` | The tracking area of all of them | Required |
| `grid` | Where they are: the place of the first one, the `spacing` between neighbors in whole meters, and how many `columns` are in a row. The first row goes to the east, and each further one is north of the one before | Required with the section `radio`, and only possible then |
| `inactivity_timer`, `rest_after`, `height`, `channel`, `limits`, `cannot_protect`, `on_at_start` | The same as in `gnbs`, for each of them | As in `gnbs` |
| `xn` | To which gNBs each of them is connected over Xn, as in `gnbs`. The name of a group, also of this one, stands for all others in it to which phones can go, and `[]` for no connection | All gNBs that share a group of moving phones |

- **They are called like the group**, with a hyphen and their number from 1, and behave like gNBs in `gnbs`.
- **In a list of gNBs, the group stands for all of them.** That is so in `gnbs` of groups, [single phones](#single-phones)
  and UPFs, and in `xn`. Where only one gNB can be, such as in `gnb` of a phone or `to` of `hand_over`, name one.
- **Steps can name the group or one of its gNBs**, and so can `node` and `peer` of [`when`](#waiting-for-something-to-happen).
- **More gNBs take more time.** Phones that move or stay at a place measure all gNBs that they can use, so list only those
  that are near.
- **Many gNBs that share moving phones make many connections over Xn**: with 1000, about half a million, which fill the
  recording. `xn: []` leaves them out. Handovers then go through the AMF.
- `gnbs` stays required. If all gNBs are in groups, write `gnbs: {}`.

### Profiles

A profile says what a phone is and does by itself. The phones of a group can have different ones, so that all kinds of
phones come and go together, with numbers in a row. Try [`mixed-group.yaml`](../scenarios/mixed-group.yaml).

```yaml
profiles:
  resident:
    open_session_after: 1s
    traffic:
      web: {every: 20s, uplink: {packets: 20, octets: 100}}
    mobility: {model: random_waypoint, speed: 5km/h}
  meter:
    slice: "3"

groups:
  village:
    # and everything else that a group needs
    area: {from: {x: -500, y: -500}, to: {x: 2000, y: 500}}
    profile: {resident: "90%", meter: "10%"}

timeline:
  start: {at: 1s, who: village, do: register}
  bedtime: {at: 1h, who: {profile: resident}, do: switch_off}
```

| `profile` of a group | Its phones |
|---|---|
| `resident` | All have this one |
| `[resident, meter]` | Each profile has the same number of phones, or one more than others |
| `{resident: "90%", meter: "10%"}` | Each profile has its share. All shares together are 100% |

- **How many phones have a profile is exact**, and never off by a whole phone. Which ones these are is random, and
  depends only on the seed and their SUPIs. If a group gets one more phone, few others change their profile.
- **A share can be too small for a group.** 1% of 20 phones is none. `validate` then prints a hint, and the file is
  valid all the same. It also does that for a step that is for a profile that none of its phones got. A group can have up to 100 profiles.
- **A profile can have the keys that are marked with P** in the table above. A group with `profile` can't have them, with
  one exception: `subscription`, `authentication`, `slice`, `requested_slices`, `contract` and `server` can be in the group if none of
  its profiles has the same key. A group with one kind of phones needs no profile.
- **A profile can build on a [preset](presets.md)** that comes with Rusty Core, such as `preset: simple_phone/1`, and change some
  of its values. A group can also name one without a profile: `profile: simple_phone/1`.
- **Where phones are is up to the group**, and how they move to the profile. So one group can have cameras that stand
  still and people who walk, in the same `area`.
- **A [single phone](#single-phones) can have a profile too**, but only one.

The dataset says [which phone has which profile](datasets.md#phones).

### Single phones

A phone in the section `phones` has a name of its own. It can do all that a phone of a group can, so use it if you want to say
exactly where a phone is. Try [`single-phones.yaml`](../scenarios/single-phones.yaml).

```yaml
phones:
  anna:
    supi: imsi-999700000000001
    gnbs: [west, east]
    position: {x: 60, y: 30}
    profile: simple_phone/1
  bus:
    supi: imsi-999700000000002
    gnbs: [west, east]
    points: [{x: 0, y: 10}, {x: 500, y: 10}]
    mobility: {model: path, speed: 50km/h}
    open_session_after: 1s
  spare: {supi: imsi-999700000000003, gnb: west}
```

| Key | Says | If absent |
|---|---|---|
| `supi` | Its permanent identity | Required |
| `gnb` | The gNB that it connects to | `gnbs` is required |
| `gnbs` | The gNBs that it can use, in place of `gnb`. Several need one of the next three keys | `gnb` is required |
| `position` | The place where it stays, unless a [step](#moving-phones-during-a-run) sends it somewhere | It has no such place |
| `area`, `points` | Where it is or moves, as for a [group](#movement). Only one of these and `position` is possible | It has no such place |
| `two_gnbs` | With `true`, it can use [two gNBs at once](#two-gnbs-at-once) | `false` |
| `profile` | The name of its [profile](#profiles) or [preset](presets.md) | It has the keys of a profile itself |

It can also have all keys of a [group](#groups) that are marked with P. With `profile`, the same rule as for groups says which of them
it can still have. Without a place, it always hears its gNB. `real_packets` is only for groups, because it is a share of
their phones: a single phone sends every packet.

### Contracts

A profile says what a phone does, and a contract what the network lets it do. Try
[`contracts.yaml`](../scenarios/contracts.yaml).

```yaml
contracts:
  basic:
    session_rate: {uplink: 2Mbps, downlink: 10Mbps}
  fast:
    session_rate: {uplink: 100Mbps, downlink: 500Mbps}
    phone_rate: {downlink: 400Mbps}

groups:
  people:
    # and everything else that a group needs
    profile: resident
    contract: {basic: "80%", fast: "20%"}

timeline:
  leave: {at: 1h, who: {contract: basic}, do: deregister}
```

| Key of a contract | Says | If absent |
|---|---|---|
| `session_rate` | The most that each data session may use, as `uplink`, `downlink` or both | 50 Mbit/s up, 100 Mbit/s down |
| `phone_rate` | The most that all data sessions of a phone may use together | 1 Gbit/s in each direction |
| `slice_rate` | The most that all data sessions of a phone in one slice may use together, by slice, such as `{"2": {downlink: 5Mbps}}` | No such limit |
| `five_qi` | How the traffic of its data sessions is treated, with the same numbers as in [`change_policy`](#policies-that-change) | 9, or that of the subscriber |
| `serving_priority` | What goes first in a [full cell](#who-goes-first-in-a-full-cell), 1 to 127. Lower goes first | That of the 5QI, which is 90 for 9 |
| `admission_priority` | Whose flows [get in first](#who-gets-in-when-a-cell-is-full) when a cell has no room for all guaranteed rates, 1 to 15. Lower gets in first | 8 |
| `flows` | [Flows of their own](#flows-of-their-own) for some streams of the phone, by name | Everything is in one flow |
| `data` | How much data it includes, and what comes then. See [Included data](#included-data) | Nothing is counted |

- **`contract` is a name, a list for equal parts, or names with shares**, as `profile` is. A group can have it, or a
  profile, but not both for one phone. A phone in `phones` can have the name of one.
- **How many phones have a contract is exact**, among the phones that this `contract` is for: those of the group, or all
  phones with the profile together. Which ones these are is random and has nothing to do with their
  profiles. `validate` prints a hint if a share is too small for anybody. Phones that are [added to a live run](control-api.md#calls) share a mix only with those that are added at the
  same time, so nobody gets another contract because of them.
- **With at least one contract, everybody keeps to all rates**, as [Rates that are kept](#rates-that-are-kept) says. For a phone
  without a contract, these are the usual ones.
- **A phone with a contract cannot have `slice` yet**, because contracts will say themselves which slices it may use.
- **A step `change_policy` wins over the contract**, for the time that it holds and only for what it says.
- **A phone with one data session never gets more than its `session_rate`**, also if `phone_rate` is higher. `validate`
  prints a hint about that.
- **`slice_rate` counts everything in the slice**, unlike the other two: also [flows](#flows-of-their-own) with a
  guaranteed rate (TS 23.501 §5.15.13). Such a flow always gets what it is guaranteed, and the rest of the phone's traffic in the
  slice then gets less. So all that a phone is guaranteed in a slice has to fit into this rate. The gNB
  [refuses](#who-gets-in-when-a-cell-is-full) what is too much, also in an empty cell. `validate` refuses a contract
  with a flow that fits in no slice or with rates for more than eight slices, because gNBs take no more of them
  (TS 38.413 §9.3.1.231), and prints a hint about flows that only fit alone or that a step asks for.

Prices will follow. [ADR 23](adr/0023-contracts.md) has the plan.

#### Included data

A contract can include an amount of data. When it is used up, the phone gets slower or is stopped. Try
[`included-data.yaml`](../scenarios/included-data.yaml).

```yaml
network:
  # and everything else that a network needs
  pcf: {}

contracts:
  month:
    session_rate: {uplink: 10Mbps, downlink: 50Mbps}
    data:
      included: 1GB
      renews_every: 720h
      first_renewal: random
      then: {slow_down: {session_rate: {uplink: 128kbps, downlink: 1Mbps}}}
  prepaid:
    data: {included: 100MB, used_before: 90MB, then: stop}

timeline:
  buy: {at: 1h, who: {contract: prepaid}, do: add_data, amount: 50MB}
```

| Key of `data` | Says | If absent |
|---|---|---|
| `included` | How much the phone may use before `then`, such as `500MB` or `1GB` | Required |
| `used_before` | How much of that is gone when the run starts, for a run that begins in the middle of a month. At most `included` | Nothing |
| `renews_every` | After this time, a new period begins with the full amount. At least `1s` | Never |
| `first_renewal` | When that happens first, since the start of the run. With `random`, each phone has a time of its own within one `renews_every` | After one `renews_every` |
| `then` | `stop`, or `slow_down` with at least one of `session_rate`, `phone_rate`, `five_qi` and `serving_priority` | Required |

- **The amount is one for the whole phone**, over all its data sessions and in both directions. The UPF counts whole IP
  packets that it lets pass. What it drops doesn't count. What the gNB drops or a fault loses after the UPF does.
- **`stop` drops all traffic at the UPF.** The phone stays registered, keeps its data sessions and can open new ones. It
  notices only that nobody answers.
- **`slow_down` replaces only what it names.** `validate` prints a hint if a rate is not lower than before, or if the
  phone goes no later than before in a full cell.
- **With `slow_down: {serving_priority: 100}` a phone is only less important.** It is as fast as before until there is no
  room for all, and then [goes last](#who-goes-first-in-a-full-cell).
- **[Flows of their own](#flows-of-their-own) use up the same amount**, and `stop` drops them too. `slow_down` leaves the rates
  of a flow with a guaranteed rate as they are.
- **A bit more than the amount gets through**, because the UPF reports when it is reached, and packets go on until the
  new rule arrives. A burst that stands for many packets counts as a whole.
- **Open data sessions change at once.** A phone without a connection learns its new rate when it uses its data session
  again, and the UPF keeps to the old one until then. A `stop` counts at once for it too.
- **A step `change_policy` wins over `slow_down`**, but it doesn't lift a `stop`.
- **`data` needs `pcf: {}` in `network`**, because the [PCF](#policies-that-change) decides all this.
- **For phones that are [added to a live run](control-api.md#calls)**, all times count from then on.
- **After an outage between SMF and PCF, the limit can come minutes late**, and the phone goes on as before until then.
  The SMF repeats a report that nobody answers after 2 seconds, and then after pauses twice as long. After more than
  eight minutes it gives up, and the PCF never counts what that report said.
- **Counting survives a restart** of the PCF. What a UPF or SMF had counted and not reported yet is lost when it restarts.

Three steps change the data of phones, also while they are off:

| `do` | The phone |
|---|---|
| `add_data` | may use `amount` more, which is required. That lasts until the period ends |
| `use_up_data` | loses `amount` of what is left, or all of it without `amount`, so that a short run can show what comes then |
| `renew_data` | begins a new period with the full amount. Later ones keep their times |

- Added data and a new period undo what came after the included data.
- At least one of the phones of the step has to be able to have a contract with `data`. For the others, the step does
  nothing.
- They are no faults, unless the step says `fault: true`.

In the event tables, the PCF reports `DataUsedUp`, `DataAdded`, `DataTaken` and `PeriodBegan`, and the SMF `DataUsed`
whenever the UPF told it how much a data session used. What a stopped phone loses is a row
[`Dropped`](datasets.md#limits) with `IncludedData`. Once there is one, nobody expects that every ping is answered and
all traffic arrives.

`left` in the reports of the PCF is what it knows. The UPF reports only when a part is used up or a data session ends,
so more can be gone already.

#### Flows of their own

Usually, everything in a data session is treated alike and shares its rate. A flow is a part of a data session that is
treated in another way (TS 23.501 §5.7.1), such as a call that must not suffer from a large download. Try
[`calls.yaml`](../scenarios/calls.yaml).

```yaml
network:
  # and everything else that a network needs
  pcf: {}

contracts:
  caller:
    session_rate: {uplink: 5Mbps, downlink: 5Mbps}
    flows:
      call:
        streams: [voice]
        five_qi: 1
        guaranteed: {uplink: 32kbps, downlink: 32kbps}
        highest: {uplink: 64kbps, downlink: 64kbps}

timeline:
  tournament: {at: 1h, for: 2h, who: pcf, do: change_policy, slice: "1", flows: {game: {streams: [game], five_qi: 80}}}
```

| Key of a flow | Says | If absent |
|---|---|---|
| `streams` | The names of the streams in [`traffic`](#traffic) that it carries | Required |
| `five_qi` | How it is treated, as a 5QI from TS 23.501 table 5.7.4-1. For example, 1 is for calls, 2 for video calls, and 80 for games and other things that need quick answers | Required |
| `guaranteed` | What it gets also when there is not enough for everybody, as `uplink` and `downlink`. A 5QI with a guaranteed rate needs it, and others cannot have it | Nothing is guaranteed |
| `highest` | The most that it may use, in the same way. The same 5QIs need it, and others cannot have it. At least as much as `guaranteed` | It shares the rate of its data session |
| `serving_priority` | What goes first in a [full cell](#who-goes-first-in-a-full-cell), 1 to 127. Lower goes first | That of its 5QI |
| `admission_priority` | Whether it [gets in first](#who-gets-in-when-a-cell-is-full), 1 to 15. Lower gets in first. Only for a 5QI with a guaranteed rate | That of the contract |

- **A flow is in each data session that one of its streams uses**, as long as that is open, also while the streams are
  quiet. A phone without such a stream does not get it. `validate` prints a hint if nobody has one, or if those who do
  may only use another slice than the step is for.
- **Streams of [habits](#habits) cannot be in a flow yet** ([#1183](https://github.com/aruizrab/rusty-core/issues/1183)).
- **A flow with a guaranteed rate has a rate of its own**: neither `session_rate` nor `phone_rate` counts it. One without
  shares both with everything else.
- **With `change_policy`**, the flows come on top of those of the contracts, in the data sessions of `slice`, or in all
  without it. One with the same name replaces the other as a whole. A stream is in one flow only, so of several, the
  newest gets it. Such a step has no `session_rate`, `five_qi`, `serving_priority` or `phone_rate`.
- **Open data sessions change too**, and lose no packets because of that, with one exception: if
  [N3 is slower](#limits-of-the-network) than N2 and N4, the UPF gives an old flow up before the last packets of the
  phone in it arrive, and drops these with `no rule is about it`. The UPF counts the rate of the data session anew after a
  change, so up to two seconds' worth of it can pass there once more. The gNB still counts everything, and drops
  what is too much for a phone with one data session.
- At most 15 streams of a data session can be in such flows, because phones have room for 16 packet filters
  (TS 24.501 §6.4.1.3). A stream counts if any contract or step of the file has it in a flow, also if these are never
  there at the same time.
- **A [full cell](#who-goes-first-in-a-full-cell) sends what is guaranteed first**, and
  [refuses](#who-gets-in-when-a-cell-is-full) flows for whose guaranteed rate it has no room.

In the events of a run, `DataSessionOpened` and `DataSessionChanged` of the SMF have all `flows` of a data session, with
their names and numbers, and a change is `FlowsChanged` of the PCF.

### Movement

The phones of a group can stay at a place or move around. They then hear each gNB better or worse,
depending on where they are. Try [`moving-phones.yaml`](../scenarios/moving-phones.yaml).

```yaml
radio:
  environment: urban_macro

gnbs:
  west:
    id: 000001/24
    tracking_area: "000001"
    position: {x: 0, y: 0}
  # and so on

groups:
  walkers:
    # and everything else that a group needs
    gnbs: [west, east]
    area: {from: {x: -200, y: -200}, to: {x: 1200, y: 200}}
    mobility:
      model: random_waypoint
      speed: 5km/h
      pause: 10s
```

A position is a number of whole meters to the east (`x`) and north (`y`) of an origin of your
choice, at most 100 km away. With the section `radio`, every gNB needs a `position`. The `height` of its
antenna in meters, from 10 to 150, is optional, and so is its `channel`. Cells on the same channel disturb each other,
and those on different ones do not.

| Key of `radio` | Says | If absent |
|---|---|---|
| `environment` | The kind of place: `rural_macro`, `urban_macro`, or `urban_micro` for antennas below the roofs | Required |
| `channel` | Number of the channel that cells use (NR-ARFCN), unless a gNB has a `channel` of its own. From 100000 to 875000, which is 0.5 to 7.125 GHz | 632628, which is 3.49 GHz |
| `power` | What each cell sends, in dBm | 46 |
| `lowest_level` | The level above which a phone can use a cell, in dBm (`Qrxlevmin`). From -140 to -44 | -126 |
| `measure_every` | How often a phone measures the cells and reports where it is. At least `1ms` | `200ms` |
| `handover` | When a phone with a connection goes to another gNB, see below | See below |
| `second_gnb` | When it uses another gNB too, see [Two gNBs at once](#two-gnbs-at-once) | See there |

An antenna is 35 m high by default for `rural_macro`, 25 m for `urban_macro` and 10 m for `urban_micro`.

The group says where its phones are, and `mobility` how they move. Without `mobility`, each stays at a random place in the
`area`. Without `area` and `points`, the phones are nowhere: they always hear their gNB, and `mobility` changes nothing.

| `model` | The phones | Needs in the group | Needs in `mobility` |
|---|---|---|---|
| `still` | each stay at a random place in the `area` | `area` | |
| `path` | all go along the lines between the `points`, then back, and so on | `points` | `speed` |
| `random_waypoint` | each go to a random place in the `area`, wait for the time `pause` (zero if absent), and go to the next one | `area` | `speed` |

If some [profiles](#profiles) of a group need the `area` and others the `points`, the group has both.

A `speed` is a whole number of `m/s` or `km/h`, up to 500 km/h. A phone starts to move when it
registers for the first time. So with `path`, the `gap` or `over` of that step decides the distance between two phones.

Signals follow the model of 3GPP TR 38.901, with obstacles that depend on the seed and stay the same during
the run. It is a statistical model of a typical place, not of a real one. Each gNB has one cell that sends
the same in all directions, with the same power unless a step [weakens](#gnbs-that-get-weaker) it.

A phone uses the gNB of its group that it hears best when it connects. While it has no connection, it
also looks for a better one at each measurement. The other gNBs of the
scenario still disturb it.

If no gNB of its group is above the `lowest_level`, the phone has no network and waits, as it does when its
[gNB fails](#gnbs-that-fail). With a connection, it gives that up after a second below that level. Until then, no message is lost
because the signal is weak. The gNB notices five seconds later that it does not hear the phone any more. The level is
`Qrxlevmin` in TS 38.304 §5.2.3.2, and the one that counts if absent is our choice: 6 dB below the noise in the phone.

A phone with a connection and a data session is handed over: it tells its gNB when it hears another one of
its group clearly better, and the gNBs and the core move it there with its sessions. If the two gNBs are
connected over [Xn](#xn), they arrange that between them, and the core hears of it afterwards (TS 23.502
§4.9.1.2). Otherwise the AMF arranges it (§4.9.1.3). Without a data session, or if all of them are
[quiet](#quiet-phones) and gave their radio back, it keeps its gNB until the connection ends or a session comes back.
The key `handover` says what "clearly better" means, for example
`handover: {offset: 3, hysteresis: 1, time_to_trigger: 320ms}`:

| Key of `handover` | Says | If absent |
|---|---|---|
| `offset` | How much better the other gNB has to be, in dB. From -15 to 15, and with a negative number phones also go to one that is worse | 3 |
| `hysteresis` | How much further it has to go beyond that, in dB. From 0 to 15 | 1 |
| `time_to_trigger` | How long that has to last. At most `5120ms` | `320ms` |

If the phone cannot go there, for example because the other gNB does not answer, it stays. Its gNB asks the
same gNB again after 1 second at the earliest, and after each further failure waits twice as long, up to a
minute. So a phone can stay for up to a minute after the other gNB works again. The wait ends early if a data
session of the phone is opened or closed, or its `phone_rate` changes.

The new gNB takes the phone only if it proves that it has the right key. Both make that key on their own (TS 33.501
§6.9.2), so a wrong one from the core makes the handover fail, and the phone connects again.

<a id="xn"></a>

gNBs connect to each other over Xn if a group with `area` or `points` uses both. To leave some of these connections
out, give a gNB the key `xn` with those that it connects to, or `xn: []` for none. Both gNBs have to want the
connection, and those without the key want all. A capture of `xn` has their messages.

A gNB asks the others once the core has accepted it, or a second later if its identity is higher than theirs, so
that usually only one of the two asks. It asks again after 5 seconds without an answer. If one of the two
turns the other down, they have no connection until one asks again. That is after as long as the refusal says,
or 60 seconds. Meanwhile, phones are handed over through the AMF.

Packets that reach the old gNB when the phone has just left go on to the new one, which gives them to the
phone before those that come from the UPF (TS 38.300 §9.2.3.2.3). Without a connection over Xn, they go there
through the UPF (TS 23.502 §4.9.1.3.3).

An end marker from the UPF says that no more come to the old gNB. If it is lost, the old gNB stops after 5 seconds.
The new one keeps the packets of the UPF for at most one second. That begins when the phone arrives, or with the first of
these packets if there is no connection over Xn. Without one, it is only 0.1 seconds if nothing has come from the old
gNB, which may have been told to send nothing. It keeps at most 1,024 of them for a session, and as many from the old
gNB until the phone is there. When it stops waiting, it gives the phone what it has, although that may be in the wrong
order, and for 5 more seconds what still comes from the old gNB.
More packets for a phone that is not there yet are lost.

A handover without Xn does not wait for a slow UPF. If the way through it is not ready after 0.7 seconds, the phone moves,
and the packets that reach the old gNB after that are lost. If the SMF does not answer for a second, the core gives up
the handover. The phone then stays at its gNB, and the next measurement can start another try.

#### Moving phones during a run

Steps can send phones that have a place somewhere: those of a group with `area` or `points`, only one of them, such as `bus-2`, or a
[single phone](#single-phones). Try
[`on-the-move.yaml`](../scenarios/on-the-move.yaml), in which phones change their gNB while they get videos.

```yaml
timeline:
  leave: {at: 5s, who: bus, do: move, to: {x: 550, y: 20}, speed: 90km/h}
  close:
    at: 10s
    who: visitors
    do: move
    to: {from: {x: 380, y: -20}, to: {x: 400, y: 0}}
    speed: 7km/h
    over: 5s
  line:
    at: 26s
    who: bus
    do: move
    mobility: {model: path, speed: 50km/h}
    points: [{x: 50, y: 20}, {x: 550, y: 20}]
  order: {at: 15s, who: camera, do: hand_over, to: east}
```

| Key of `move` | Says |
|---|---|
| `to` | Where the phones go in a straight line and stay: a position, or an area in which each goes to a random place. Needs `speed` |
| `speed` | How fast they go there |
| `mobility` | How they move from now on instead, with the keys of a [group](#movement), so `speed` is in it. `path` needs `points` next to it, and `random_waypoint` needs `area`. `still` is not possible, because that is what `to` is for |

- **Everybody starts from where they are**, also in the middle of a way, so nobody jumps. `path` first leads to the first point.
- **It holds until the next `move`**, also when a phone leaves and registers again. Whether it is registered or on does not
  matter, because somebody carries it. A phone that never registered leaves with the step, and not only when it registers.
- **A phone without a place stays without one.** The file can't name such a phone here, but `at_gnb` can find it. It then
  reports `NotMoved`.
- **The step is over as soon as the phones have left.** How long the way takes follows from its length and `speed`.
- **In a step that repeats**, each round of `to` with an area leads each phone to another random place in it.
- Handovers follow from what the phones hear on their way, as always.

`hand_over` tells the gNB of each phone to hand it over to the gNB in `to`, one of its own `gnbs` or those of its group, over
[Xn](#xn) or through the AMF (TS 23.502 §4.9.1). It does not wait until the phone hears that one better, nor for a pause
after a failure. What the phone hears then counts as before: if its old gNB is clearly better, it goes back as
soon as `time_to_trigger` has passed. To keep it there, choose a place where neither is.

A phone can only be handed over if it has a connection and a data session, and if it hears the other gNB above the `lowest_level`. `at_gnb`
can also find phones without a place, or of a group that does not use that gNB. If it can't, its gNB reports
`HandoverNotStarted` and why. The run goes on, and does not fail because of that.

With a slow link to the core, a phone that has just moved over Xn stays for a while. If the AMF takes more than 3 seconds to
confirm the move, the gNB has asked it again, and lets the phone go on once each request has its answer, or after 9 seconds
without one. Until then `hand_over` is refused with `Busy`, and what the phone measures starts no handover. So fast phones
can be in a bad cell for longer.

The [event tables](datasets.md#where-phones-are) say where each phone was and what it heard. That is a row
for each phone and measurement, so choose a longer `measure_every` for many phones.

#### Two gNBs at once

A phone can use a second gNB besides its own (dual connectivity, TS 37.340). The second one then carries its data
sessions, and the first one its signaling. Try [`two-gnbs.yaml`](../scenarios/two-gnbs.yaml).

```yaml
groups:
  tram:
    # and everything else that a group needs
    gnbs: [west, east]
    two_gnbs: 50%
```

`two_gnbs` says which share of the phones can do it. It is the chance of each phone, so the share of a small group can
differ. The group needs `area` or `points` and at least two gNBs, and these have to be connected over [Xn](#xn).
A [single phone](#single-phones) has `two_gnbs: true` instead.

A phone gets a second gNB if it has a connection and a data session and hears another gNB of its group well enough. When it
hears that one too badly, it only uses its own again. If it hears a third one clearly better than the second one, that one
takes its place. All of this goes on if the phone hears another gNB better than its first one, but that one refuses it. The
key `second_gnb` of `radio` says what well and badly mean, for example
`second_gnb: {add_above: -95, drop_below: -105}`:

| Key of `second_gnb` | Says | If absent |
|---|---|---|
| `add_above` | How well the phone has to hear a gNB that becomes its second one, in dBm | -100 |
| `drop_below` | How badly it hears its second gNB when it loses that, in dBm. Not more than `add_above` | -110 |
| `offset` | How much better a third gNB has to be than the second one, in dB. From 0 to 15 | 3 |
| `hysteresis` | How much further it has to go in each case, in dB. From 0 to 15 | 1 |
| `time_to_trigger` | How long that has to last. At most `5120ms` | `320ms` |
| `automatic` | With `false`, none of this happens, and only steps decide | `true` |

If the other gNB refuses or does not answer, the first one asks it again after 1 second at the earliest, and after each
further failure waits twice as long, up to a minute.

Two steps do it by hand. `add_second_gnb` only needs a gNB that the phone hears better than `lowest_level`:

```yaml
timeline:
  more: {at: 10s, who: camera, do: add_second_gnb, to: east}
  less: {at: 20s, who: camera, do: release_second_gnb}
```

- **`add_second_gnb`** moves all data sessions of the phone to the gNB in `to`, as the radio does. Sessions that open later
  stay at its first gNB. If the phone has a second gNB already, the new one takes its place and gets only the sessions
  that were there, also if the radio decides. To move the later ones too, release the second gNB first
  ([#1181](https://github.com/aruizrab/rusty-core/issues/1181)).
- **`at_gnb` finds phones by their first gNB**, not by their second one.
- **What the phone hears counts afterwards as before.** So the radio can undo a step as soon as `time_to_trigger` has passed.
  With `automatic: false` it does not. But a phone always loses a second gNB that it hears no better than `lowest_level`, at
  its first measurement that says so, as if that gNB was off. With `automatic: false`, only another step brings it back.
- **If it cannot be done**, the gNB reports `SecondGnbNotAdded` with the cause, or `CommandIgnored` if there is no second gNB to
  release. The run goes on, and does not fail because of that.
- **What the phone sends to its second gNB just before it leaves it can be lost**, also if the radio decides. The slower the
  radio, the more ([#1194](https://github.com/aruizrab/rusty-core/issues/1194)).
- **The `phone_rate` and `slice_rate` of a [contract](#contracts) only hold at its first gNB** so far, so the sessions at the
  second one are not counted ([#1051](https://github.com/aruizrab/rusty-core/issues/1051)). `session_rate` holds at both.

A handover ends the use of the second gNB. The phone gets another one as soon as it hears one well enough. The first gNB asks the
core to send the packets of a session to the second one, and until then passes them on (TS 37.340 §10.2.2). A
session is always at one of the two gNBs. Splitting its traffic over both is not possible yet
([#1053](https://github.com/aruizrab/rusty-core/issues/1053)).

If a gNB has an [`inactivity_timer`](#quiet-phones), that one of the second gNB counts for the sessions there.

### Traffic

A phone with `traffic` exchanges bursts of UDP packets with a host in the data network, through the
gNB and its UPF. The key `server` of the group says with [which one](#upfs-and-servers). There can be up to 32
streams at the same time, each with a name of your choice, such as one for each app. Try
[`traffic.yaml`](../scenarios/traffic.yaml) and [`apps.yaml`](../scenarios/apps.yaml). Steps can
[change it](#other-traffic-during-a-run) during the run.

```yaml
groups:
  people:
    # and everything else that a group needs
    open_session_after: 1s
    traffic:
      video:
        every: 2s
        uplink: {size: 1kB}
        downlink: {rate: 4Mbps}
      messages: # Without `uplink`, the host begins.
        every: {each_time: {average: 40s}}
        downlink: {packets: 1, octets: 400}
    real_packets: "10%"
```

| Key of a stream | Says | If absent |
|---|---|---|
| `every` | Time from one burst to the next. Without `uplink` at least `1ms`, as the average and as the `median` | Required |
| `first` | Time from the start of the stream to its first burst. `every` is as long as from one burst to the next, and `random` a time within that, which each phone draws once | `every` |
| `uplink` | What the phone sends in a burst | The host begins by itself |
| `downlink` | What the host sends: an answer to `uplink`, or by itself without it | Nothing. One of the two is required |
| `session` | Number of the data session that it uses. It has to be one with IPv4 | 1 |

There are three ways to say how large a burst is. All count IP packets with their headers, and all packets of a
burst are sent at once:

| Written | Means |
|---|---|
| `{packets: 2, octets: 200}` | 1 to 10,000 packets of 40 to 1358 octets each |
| `{size: 500kB}` | So much in all, from 40 B to 13,580,000 B, in packets that are as long as possible. It can be up to 39 octets more, because the last packet has at least 40. Units are `B`, `kB`, `MB` and `GB`, in steps of 1000 |
| `{rate: 4Mbps}` | What this rate gives until the next burst, within the same limits |

Each of these times, sizes, rates and numbers can also be random:

| Written | Each phone draws |
|---|---|
| `{from: 1Mbps, to: 4Mbps}` | once, a value in this range, which it keeps |
| `{one_of: {1Mbps: "70%", 4Mbps: "30%"}}` | once, one of these, which it keeps. The chances add up to 100% |
| `{each_time: {from: 1, to: 5}}` | for each burst, a value in this range |
| `{each_time: {average: 40s}}` | for each burst, from an exponential distribution, as when things happen independently of each other |
| `{each_time: {median: 200kB, average: 800kB}}` | for each burst, from a log-normal distribution: mostly small, with a few very large ones |

The last two can have `at_most`, within the same limits. What is more than that becomes that, which lowers the average. With `{median: 200kB, average: 800kB, at_most: 10MB}` it is about
700 kB, and with `at_most: 1MB` only 360 kB. A burst that
they would make larger or smaller than possible gets the nearest size that is. So with `rate`, keep the average
burst well below the limit, or the phone gets less than the rate. `first` cannot have `each_time`.

What a phone draws depends on the seed, its identity, and the names of the stream and the key. So nothing else in the file
changes it. The table [`phones`](datasets.md#phones) of the dataset has what each phone drew once.

[Presets](presets.md) such as `smart_meter/1` have traffic already.

Sending every packet of many phones takes long. So `real_packets` can limit that to a share of
the phones. For the others, one message stands for each burst, and everybody who counts
traffic, such as the UPF, counts it as the whole burst. The counts are the same, except for large bursts that arrive while the phone
sleeps or has just opened its data session, because the UPF keeps 32 messages for it then, however much each stands for. A capture
has [fewer packets](datasets.md#capture). The seed decides which phones send every packet, and
with a larger share, those phones still do. The share is the chance of each phone, so a small
group can differ from it: with 20 phones and `"10%"`, about one seed in eight picks none.

If a cell or link is full, bursts lose about as many packets in total as real packets do, but not the same phones: one
can lose half of what it would, or double, or even more ([ADR 22](adr/0022-limits-and-congestion.md#one-message-for-many-packets)).
So a study of which phone suffers needs `real_packets: "100%"`.

A stream starts when the phone opens its data session, stops when the phone loses that, and starts over with the next
one, with other random numbers. All end one second before the run, so that everything arrives. A phone that cannot send a
burst, for example because the core does not answer, reports that and drops it. That is not a failure of the run, but its
last line says how many there were. A phone that hears [no gNB](#gnbs-that-fail) keeps its
newest bursts and pings for 1.5 seconds instead, and sends them if it hears one by then. That begins when it notices: what it sends in the second before is lost.

For a stream that the host begins, the phone sends one packet when the stream starts, which tells the host what to
send and when. That stands for signing in to a server that sends messages. The host goes on if the phone leaves without
a word, as a real one would, and the UPF drops these packets. If the phone [sleeps](#quiet-phones), they
wake it up. The UPF keeps only 32 messages for a phone that sleeps and drops the others. The same is true for the short time in which a
data session is open for the phone, but the UPF does not know yet where its gNB is. That is not a failure of the run either, and the
last line says how many packets these were.

Each packet has a number, with which phones notice the ones that come twice, for example because of a
[fault](#faults). These do not count as received, and the last line says how many there were, for example
`, 53 packets received again`. While packets
of a stream are missing, a phone remembers at least its last 16,320 packets. If one comes that is older than what it remembers,
nobody knows whether it is new or a copy, so it counts as neither. The phone reports it as `TrafficTooLate`, and the last line
says how many packets that were.

In a capture, each stream has its own port: the phone uses 50000 for the first one in the order of the names, 50001 for the
second, and so on. It keeps these for its own streams during the whole run. Streams that a step
[gives it](#other-traffic-during-a-run) have other ports, up to 50255, because packets for those of before may still come. The host has port 50000, and 49999 for the packets that order a stream. The [events](datasets.md#events)
of the phones have the name of the stream.

### Habits

A phone can do one thing after the other by itself: rest, browse, stream. Its profile or group then has `behaviors` in place
of `traffic`, and `habits` that divide its time between them. Try [`day.yaml`](../scenarios/day.yaml), a whole day of a small
town.

```yaml
starts_at: "00:00"

profiles:
  resident:
    open_session_after: 1s
    behaviors:
      rest: {lasts: 25min}
      browse:
        lasts: 3min
        traffic:
          pages: {every: {each_time: {average: 1min}}, uplink: {size: 2kB}, downlink: {size: 500kB}}
      stream:
        lasts: 15min
        traffic:
          video: {every: 20s, first: 1s, uplink: {size: 1kB}, downlink: {rate: 4Mbps}}
    habits:
      night: {from: "23:00", spend: {rest: "100%"}}
      day: {from: "07:00", spend: {rest: "85%", browse: "12%", stream: "3%"}}
      evening: {from: "18:00", spend: {rest: "70%", browse: "15%", stream: "15%"}}
    early_or_late: 90min

timeline:
  alarm: {at: 12h, who: residents, do: change_traffic, behavior: browse, over: 1min, for: 10min}
```

| Key | Says | If absent |
|---|---|---|
| `behaviors` | Up to 32 things that the phone can do, each with a name | It has `traffic`, or sends nothing |
| `traffic` of a behavior | What the phone sends and gets meanwhile, written as [always](#traffic) | It rests, or misbehaves |
| `misbehave` of a behavior | What the phone does meanwhile that no honest one does, see [below](#attacks-as-a-habit) | It does nothing of that kind |
| `lasts` of a behavior | How long it takes on average, at least `1s`. Each phone can draw this once, with `from` and `to` or `one_of` | Only possible if it never shares a part with others |
| `habits` | Up to 48 parts of the day, each with a name | The phone always does its only behavior |
| `spend` of a part | The share of the time for each behavior. All shares together are 100% | Required |
| `from` of a part | The time of day when it begins. It lasts until the next one | Only possible if it is the only part. It then always goes on |
| `early_or_late` | How much earlier or later than `from` says a phone can begin all parts of its day. Each draws one time within that, up to `12h` | All are on time |
| `starts_at` of the scenario | The time of day when the run starts, for all `from` | No part has `from` |

- **Each phone does one behavior after the other, in turns.** How long a turn takes is random, from an exponential
  distribution: many short ones and a few long ones. At its end, the phone chooses again, and may choose the same.
- **The shares hold from the start of each part**, and not only after a while. They are averages: a few phones in a
  short time can be far from them.
- **For a fixed schedule**, give each part one behavior with 100%. It then takes the whole part, whatever its `lasts`.
- **When a part of the day ends, so does the turn**, and the phone chooses from the shares of the next one.
- **The streams start over in each turn**, and stop at its end. If `first` is longer than most turns, a stream hardly ever
  sends anything, and `validate` prints a hint. Use a shorter `first`, or `{each_time: {average: ...}}` in `every`.
- **Habits have a clock of their own.** What a phone does at which moment depends only on the seed, its identity and
  its habits. It goes on in the same way while the phone is off, and no step, fault or other phone changes it.
- **A step wins while it lasts.** During [`change_traffic`](#other-traffic-during-a-run), the habits go on without being
  seen. Afterwards the phone does what it would do at that moment without the step.
- **What a phone does by habit is never part of a [fault](#faults)**, also if it begins during one, or late because of one.
  The events get no label, apart from attacks. Only messages that the fault itself loses, delays or repeats get one.

The [event tables](datasets.md#what-phones-do-by-themselves) say what each phone did when.

#### Attacks as a habit

A device that is infected or broken [misbehaves](#misbehaving-phones) now and then, and does its work in between. Its
behavior then has `misbehave` in place of `traffic`. Try [`infected-cameras.yaml`](../scenarios/infected-cameras.yaml).

```yaml
behaviors:
  work: {lasts: 30min, traffic: {pictures: {every: 10s, uplink: {size: 50kB}}}}
  attack: {lasts: 2min, misbehave: {do: flood, every: 100ms}}
habits:
  always: {spend: {work: "94%", attack: "6%"}}
```

Both keys are required. `do` is one of the words for [phones that misbehave](#misbehaving-phones), and `every` is the time
from one message to the next. How long the attack goes on is up to the turn.

- **An attack begins only while the phone is registered.** It needs no data session. A phone that is told to `deregister`,
  `switch_off` or `vanish` stops it. If it registers again in the same turn, the attack goes on.
- **`network_deregister` stops it only if the phone hears of it**, and then the phone stays away. One that floods or
  replays may not hear it, and neither does one without a connection at that moment. It goes on, and registers at the
  end, as any phone does that has [not heard of its removal](#run).
- **At its end, the phone registers and opens its data sessions again**, and does what the next turn says. If that is another
  attack, it goes on with that one at once, and registers after the last one.
- **Steps win here too.** `change_traffic` ends an attack until the step is over. After a step that makes the phone misbehave,
  its habits attack only when it has registered again. Until then, turns with an attack leave no row in the event tables.
- **For an attack at a certain moment**, use a [step](#misbehaving-phones). `change_traffic` cannot choose a behavior that has
  `misbehave`.
- **The run checks nothing about such a phone**: whether it is registered at the end, and whether its pings are answered and
  its traffic arrives. All others have to get what they ask for.

## Limits of the network

Usually every message arrives at once, however much there is. With the section `limits`, messages can take [time on their
way](#delays-that-vary), cells and links can carry only so much, and core functions need time for messages, as in a real
network. Then messages wait for each other, get lost, or a gNB turns phones away. Try
[`crowded-cell.yaml`](../scenarios/crowded-cell.yaml) and [`busy-core.yaml`](../scenarios/busy-core.yaml).

```yaml
limits:
  cell: {downlink: 400Mbps, uplink: 50Mbps, delay: 4ms, queue: 1MB, phones: 200}
  links:
    n2: {delay: 5ms}
    n3: {rate: 1Gbps, delay: 5ms, queue: 2MB}
  functions:
    amf: {at_once: 4, time: 1ms, times: {InitialUeMessage: 5ms}, queue: 5000}
    upf: {user_plane: {packets: 1000000, rate: 10Gbps, queue: 5MB}}

gnbs:
  village:
    id: 000002/24
    tracking_area: "000001"
    limits:
      cell: {downlink: 80Mbps, phones: 18}
      links: {n3: {rate: 100Mbps}}
```

`cell` holds for the cell of each gNB:

| Key | Says | If absent |
|---|---|---|
| `downlink`, `uplink` | What it carries to and from phones with the best signal. The phones share it, and a weaker signal takes more of it, for groups that [move](#movement). With [two gNBs at once](#two-gnbs-at-once), the signal of each counts in its own cell | No limit |
| `delay` | How long everything takes from when it is sent until it arrives. It can [vary](#delays-that-vary) | No time |
| `queue` | How much can wait for each phone, and how much from it, for each [priority](#who-goes-first-in-a-full-cell). What finds no room is lost, but never signaling. At least `2kB` | No limit |
| `phones` | The most phones that can be connected. The gNB sends others away for 1 to 16 seconds. Emergency calls, priority users and phones that the network calls get in anyway. A phone that uses the gNB as its [second one](#two-gnbs-at-once) counts too | No limit |

`links` has a key for each interface: `n2`, `n3`, `n4`, `n6`, `xn`, and `sbi` for the calls between core functions. It
holds for every link of this kind, and each direction has all of it for itself:

| Key | Says | If absent |
|---|---|---|
| `rate` | What it carries, with the headers of tunnels | No limit |
| `delay` | How long everything takes from when it is sent until it arrives. It can [vary](#delays-that-vary). This is the only key of `sbi` | No time |
| `queue` | How much can wait. What finds no room is lost. On `n2` and `xn`, signaling is sent again later. At least `2kB` | No limit |

`functions` has a key for each core function by its name: `amf`, `ausf`, `udm`, `smf`, `nssf`, `pcf`, `eir`, `nsacf`, `upf`, or the
names of [several UPFs](#upfs-and-servers). It cannot name a function that the network does not have:

| Key | Says | If absent |
|---|---|---|
| `time` | How long the function needs for each message. It answers when this is over | No time |
| `times` | How long it needs for some messages instead, by their [`name`](datasets.md#events) in a recording | As `time` says |
| `at_once` | How many messages it handles at the same time, or `none` for any number | One |
| `queue` | How many other messages can wait. One more is lost, and who sent it waits for an answer until a timer expires | No limit |
| `back_off` | Only for the AMF and the SMF: the most that phones stay away that the AMF [turns away](#phones-that-the-core-turns-away) while it is full, from `2s` to `186min`, or that they wait for a data session that the SMF [refuses](#data-sessions-that-the-core-refuses) then, from `2s` to `31h`. `none` if it turns nobody away | `30min` |
| `ask_gnbs` | Only for the AMF: how long it waits before it asks the gNBs to [turn away](#phones-that-the-core-turns-away) more or fewer phones, at least `10ms`, or `none` if it does not ask them | `1s` |
| `tell_others` | Not for the AMF: how long the function waits before it asks others to [send it less or more](#functions-that-ask-others-to-hold-back), at least `10ms`, or `none` if it never asks | `1s` |
| `user_plane` | Only for a UPF: what it can do with user packets in both directions together | No limit |

User packets do not count in the other keys, because a UPF handles them apart from its signaling. `user_plane` has keys
of its own. A packet takes as long as the slower of `packets` and `rate` says:

| Key | Says | If absent |
|---|---|---|
| `packets` | How many packets it handles in each second, whatever their size | No limit |
| `rate` | How much it carries, with the headers of tunnels | No limit |
| `queue` | How much can wait. What finds no room is lost. At least `2kB` | No limit |

- **Each number can be there alone.** `limits: {links: {n2: {delay: 5ms}}}` only makes messages on N2 take time.
- **A gNB, or each one of a [group](#groups-of-gnbs), can have `limits` of its own**, for its cell and its links on `n2`, `n3` and `xn`. On `xn`, that is what it
  sends. Each number that it does not have is that of the section, and `none` takes a limit away.
- **So can a [UPF](#upfs-and-servers)**, for its links on `n3`, `n4` and `n6`, for example because it stands near the gNBs and another one
  far away:

  ```yaml
  upfs:
    edge: {gnbs: [west], limits: {links: {n3: {delay: 1ms}}}}
    central: {limits: {links: {n3: {delay: 10ms}, n4: {delay: 10ms}}}}
  ```

  On `n3`, each number that the gNB says itself counts first, then that of the UPF, then that of the section.
- **Timers go on while messages wait** in a function. So whoever gets no answer asks again, and that makes a slow
  function slower.
- **A message that takes less time can overtake another one** in a function that handles several at once.
- **A function that restarts loses what waits in it.** What is still on its way to it arrives.
- **A queue needs a rate**, or a time in a function, because nothing waits without one. On N3, the gNB or the UPF can have it for a queue of the other, but one
  in the section needs its rate there too. For a step, another step can set it. A rate without a queue loses nothing, but the longer it is
  too much, the longer everything waits.
- **Signaling goes before user packets** in cells and on links. In cells, there is [more order](#who-goes-first-in-a-full-cell).
- **`full_after`** in `limits` says after how long something that waits makes a limit [count as
  full](datasets.md#limits), `100ms` if absent.
- **`scale` makes a small run of a big place.** To simulate 5% of its phones, write its real limits and
  `scale: "5%"`, from `0.001%` to `100%`. Then everything in `limits` that phones share is 5% of what the file says,
  also in the `limits` of gNBs and UPFs and in steps: rates, `packets`, `phones`, and the queues of links and functions. What one phone has
  for itself stays, such as delays and the queue of a cell. Whole numbers, such as `phones`, are rounded down, but never to
  less than 1, and the queue of a link or for user packets never gets smaller than 2kB, also in a step with a share. The `phones` and `sessions` of [slices that can be
  full](#slices-that-are-full) are not in `limits`, so make these smaller yourself. A function handles as many messages at once and answers one as fast, but can then do 5% as much. So a phone
  that needs several of them in a row, such as for a registration, waits longer. Messages about a gNB or a UPF itself
  and not about a phone, such as when a gNB starts, take only their own time. So keep all gNBs in the scenario. With few phones, chance matters more, and one
  phone alone can fill what is left. So that a function does not count as full only by chance, its `full_after` is divided by the
  square root of the scale: with 5%, a message has to wait for 447 ms instead of 100. That fits big runs
  with little to do, and a rush. In between, a small run turns more phones away: with an SMF that needs `10ms` for a message,
  97% of 1,000 phones that came within 100 seconds got a data session, but about 70% of 100 phones with `10%`. Simulate more
  phones if you study that.
- **Core functions defend themselves.** The AMF [turns phones away](#phones-that-the-core-turns-away), the SMF
  [refuses data sessions](#data-sessions-that-the-core-refuses), and the others
  [ask these two to hold back](#functions-that-ask-others-to-hold-back). Traffic goes on as before, also if much
  of it gets lost.
- **There is no measurement behind these numbers.** Choose what fits your study. For the reasons behind the model, see
  [ADR 22](adr/0022-limits-and-congestion.md).

As with faults, `sim` cannot say what should come out of a run with limits. So it exits with 0, and says what would be
wrong without them. [Short delays](#runs-with-short-delays) are no such limits.

### Who goes first in a full cell

When a cell has more to send than it can, this counts. Try [`full-cell.yaml`](../scenarios/full-cell.yaml).

1. Signaling
2. Flows with a guaranteed rate, up to that rate, if the gNB [can keep to it](#who-gets-in-when-a-cell-is-full)
3. Everything else by its priority level, the lowest number first (TS 23.501 §5.7.3.3)

The priority level is the `serving_priority` of the flow, of a step or of the contract. Where none is written, it is
that of the 5QI in TS 23.501 table 5.7.4-1, for example 20 for calls, 68 for games and 90 for the usual 5QI 9. So a step
with only `five_qi` changes nothing here if the contract has a `serving_priority`.

- **Phones with the same level share the cell equally.** A higher number gets only what the lower ones leave, which can
  be nothing. So a small difference is as strong as a large one.
- **Each level of a phone has a queue of its own**, so a download that waits never takes the room of a call.
- **What a flow sends above its guaranteed rate** goes by its priority level, and what comes later within the rate can
  overtake it.
- **Links have no such order.** On N3, all user packets wait in one line.

### Who gets in when a cell is full

A cell guarantees no more than it carries. Try [`emergency-crews.yaml`](../scenarios/emergency-crews.yaml), in which
rescuers get the places of others.

- **A new flow with a guaranteed rate needs room for it in both directions**, beside the guaranteed rates of all other
  flows in the cell. What counts are the `downlink` and `uplink` of the cell, as if every phone heard it as well as
  possible, and not how much the flows send.
- **If there is no room, the flow takes the places of others** with a higher `admission_priority`, the highest first, and
  of those with the same one, the newest first. That can also be another flow of the same data session. No more of
  them end than necessary. If that is not enough, the gNB refuses the flow, and nobody loses anything.
- **A step can ask for a higher guaranteed rate** for a flow that is in already. If there is no room for it, the flow
  keeps the rates and the priorities that it had. Phones are asked one after the other, so some can get more and others not.
- **The data session goes on without the flow.** Its streams then share the ordinary flow with everything else, also
  its rate. The flow does not come back by itself when there is room again. It gets another chance when the phone goes
  to another cell or connects again, when a step changes the flows of the data session, or with a new data session.
- **What a phone is guaranteed in a slice also needs room in its [`slice_rate`](#contracts)**, if its contract has one.
  There, a flow can only take the place of others of the same phone in the slice. `full` in the event says where there
  was no room: `Cell` or `SliceRate`.
- **Everything without a guaranteed rate always gets in.** So `admission_priority` does not count for it, and not for
  the number of `phones` either, because a gNB does not know it yet when a phone connects.
- **Flows that a phone brings from another cell** are treated as new ones. If it has several data sessions, the one with
  the most important flow looks for room first, with all its flows. The same goes for a phone that rested and comes back
  in another cell, and for one that gets a second gNB.
- **With [two gNBs at once](#two-gnbs-at-once)**, a flow counts in the cell of the gNB that has its data session. The
  second gNB takes a data session only with all its flows. If it has no room for one of them, the session stays at the
  first gNB, with the flow, and the same goes for a step that asks for more. A second gNB never ends such a flow for
  another one. If its cell gets smaller and it can no longer keep the rate, it reports `RateNotKept` and gives the
  session back. A first gNB always takes a session back. If its own cell has no room for all guaranteed rates by then,
  it reports `RateNotKept` for the flows that it cannot keep to. The same goes for the [`slice_rate`](#contracts) of the
  phone. Until then, nobody counts what the phone is guaranteed at its second gNB for that rate, also if a step asks for
  more there. A step that adds a flow with a guaranteed rate brings the data session back to the first gNB, which looks
  for room right away.
- **When a step makes the cell smaller**, all flows stay in, but the gNB keeps to as many guaranteed rates as it can,
  those with the lowest `admission_priority` first, and of those with the same one, the ones of the phones that came
  first. The others go by their priority level for as long as that lasts. The gNB says so to the core, also when it
  keeps a rate again (TS 23.501 §5.7.2.4). A new flow then only gets in if there is room for the guaranteed rates of
  all, or in the place of others.
- **A guaranteed rate is no promise at the edge of the cell.** A phone that hears its gNB badly needs more of the cell for
  the same packets. The gNB does not count that, so its flow can get much less, and no `RateNotKept` says so. The rows of
  the kind `limit` show what was dropped.

3GPP leaves to the operator who may take a place and who can lose one (TS 23.501 §5.7.2.2). Here, all flows with a
guaranteed rate may and can.

In the events of a run, `FlowRefused`, `FlowEnded`, `RateNotKept` and `RateKeptAgain` of the gNB say what happened to
which flow. In them, `importance` is the `admission_priority` of the flow, and `other` that of the one that took its
place. `full` in the first three says where there was no room. `FlowRefused` with `stays: true` means that the flow only
wanted a higher rate and goes on with the one that it had. A gNB does not know yet whose flow it is while it prepares
for a phone that comes from another gNB or uses it as the second one, so `phone` is empty then. `DataSessionChanged` of
the SMF has the flows that are left, with the phone, and `priority` in it is the `serving_priority`. `GuaranteeChanged`
says whether the SMF takes a guaranteed rate for kept. After a handover to a gNB with room for the flow it does (TS
23.501 §5.7.2.4.1a). Phones only hear that a flow ends, as of every other change.

### Delays that vary

Messages in a real network do not all take the same time. A `delay` can say so, in the same words as
[traffic](#traffic):

```yaml
limits:
  cell: {delay: {each_time: {from: 4ms, to: 12ms}}}
  links:
    n2: {delay: {each_time: {median: 9ms, average: 10ms, at_most: 100ms}}}
    sbi: {delay: 500us}
```

| Written | The delay is |
|---|---|
| `5ms` | always the same |
| `{each_time: {from: 4ms, to: 12ms}}` | between these two, each time with the same chance |
| `{each_time: {average: 10ms}}` | often short and sometimes long, from an exponential distribution. One in 20 is above 30 ms |
| `{each_time: {median: 9ms, average: 10ms}}` | usually about 9 ms, and rarely much longer, from a log-normal distribution. The further the average is above the median, the more it varies |

The last two can have `at_most`. What is more than that becomes that, which lowers the average: with
`{average: 10ms, at_most: 11ms}`, it is only about 7 ms. Without `at_most`, a few messages can take many times the average, and timers of phones and
core functions can expire.

- **Nothing overtakes**, as on real links that keep the order: neither on a link nor between a phone and its gNB. So the
  delay does not jump from message to message, but moves up and down, as when the queues of a real network fill and empty.
  Messages that are sent close together take about the same time. The further apart they are, the less their times have to
  do with each other, and nothing at all from 20 standard deviations of the delay on. That is 46 ms for
  `{from: 4ms, to: 12ms}`.
- **At each moment, the delay has the distribution that you write**, however much is sent. But one run sees only a part of
  it if the delay changes slowly. The longer the tail, the slower it is: with `{median: 5ms, average: 20ms}`, only
  messages that are 1.5 seconds apart have nothing to do with each other. `at_most` makes it change faster.
- **Each direction of each link has delays of its own**, and so does each phone in a cell. What is the same for all of
  them is only how they are distributed.
- **The seed decides them.** The same seed gives the same delays.
- **They are chosen, not measured**, so take numbers that fit your network.

### Usual delays

There is no single right value. These are for orientation, each for one direction:

| Where | How long | Source |
|---|---|---|
| `cell` | 2 to 8 ms in private 5G networks | Measurements that [this study](https://arxiv.org/html/2511.21277v2) sums up |
| `cell` | 4 ms as the target for normal mobile data, without sleeping phones | TR 38.913 §7.5 |
| `cell`, with a satellite in between | up to 13 ms if it flies at 600 km, up to 271 ms if it is geostationary | TR 38.821 §4.2, which has twice that for both ways ([document](https://www.3gpp.org/ftp/Specs/archive/38_series/38.821/)) |
| `n3`, from the gNB to the UPF that ends N6 | 20 ms is what 3GPP sets aside for most services, 1 to 5 ms for the most urgent ones | TS 23.501 §5.7.4, the notes below the table. It ends at the UPF, so `n6` comes on top |
| Any link over a long distance | 0.5 ms for 100 km of fiber, without devices in between | Light needs about 5 µs for each kilometer there |
| `n4` and `sbi`, between data centers of a region | below about 1 ms, because the way there and back should stay below about 2 ms | [Azure](https://learn.microsoft.com/en-us/azure/availability-zones/az-overview). [AWS](https://docs.aws.amazon.com/whitepapers/latest/aws-fault-isolation-boundaries/availability-zones.html) only says less than 10 ms |

The targets of 3GPP are no measurements, and real networks can be slower. How much delays vary around such values depends on the
network, and we found no public numbers for the links of an operator.

### Runs with short delays

A `delay` of at most 100 ms on each interface only changes when things happen, and not how a run ends. So if the network has no
other limits, the run is checked as one without delays: something wrong at the end makes `sim` fail, and the dataset
invalid. For a delay that varies, what counts is what only one of three million is above: about 15 times the average for
`{average: ...}`. So an average of 6 ms is short, and one of 7 ms needs an `at_most` of 100 ms or less.

With delays, things meet on the way that never meet without them. A packet can arrive at a gNB that the phone has just left,
as in a real network. So these are not checked:

- **How many pings and packets a phone got**, once one of them came too late or too early while the phone changed
  something, such as its gNB, or had no room in a queue until the change was over. The same is true if one is still on
  its way when the run ends.
- **What a phone does shortly after it was told something else, or shortly before the end of the run.** If the two can
  disturb each other, such as `close_session` and `ping`, nothing about the phone is checked until it is told to register
  again. The same is true if `network_deregister` or `network_close_session` meets something that a phone does by itself,
  such as waking up.
- **A phone that opens or closes a data session while it goes to another gNB**, also if a `ping` makes it ask for the
  session again. The message can get lost between the two gNBs, and the phone asks again only after 16 s (T3580 and T3582, TS 24.501
  §10.3). Nothing is checked either, until it is told to register again.
- **What a phone is told while it is still busy**, because it heard no gNB or lost its gNB before. Then nothing is checked until it
  is told to register again.
- **Whether the gNBs are connected**, shortly after the start, or after you added the first phones that move.
- **A phone that comes before the network is ready**, shortly after the start. Its gNB turns it away until it
  has reached the core, and the phone tries again after 10 s. Then too, nothing is checked until it is told to register again.

Shortly is 64 times the average delay plus 16 times the longest one, on the slowest interface: 640 ms if all messages need
8 ms, and 8 s if they need 100 ms. To have everything checked, leave that much time at the start, between the steps of a phone, and at
the end, and give moving phones a `register` now and then. `sim` does not say what it did not check.

Delays can decide whether a phone sleeps at the moment of a step. If the network closes the data session of a sleeping phone, the
phone does not hear of it, and a later `open_session` fails, with delays as without.

A step that makes a delay longer with a share, such as `delay: "200%"`, counts as a limit, however short the
delay is then. Give the delay itself to keep the check.

### Phones that the core turns away

An AMF with a `time` is full from the moment when a message has waited for `full_after` or found no room in the
`queue`, until nothing waits any more. Meanwhile it answers phones that want to connect with the cause `Congestion` and
a time for which they stay away (TS 24.501 §5.3.9).

- **Each phone gets a random time** from half of `back_off` to all of it, so that they do not come back together. 3GPP
  leaves the time open, so the `30min` is our choice.
- **A phone that has no keys yet does not trust the time**, because anybody could have sent it. It chooses 15 to 30
  minutes by itself (TS 24.008 table 11.3a), whatever `back_off` says. That is so for every phone that comes for the first
  time. So let a run last longer than 30 minutes if you want to see all of them come back.
- **A short `back_off` can make it worse**, because the AMF needs its `time` for each phone that it turns away too. With
  `2s`, 300 phones that come back in the same second can keep an AMF that needs `5ms` for a message full for good.
- **The AMF never turns some away:** phones that are already connected, that the network calls, that leave, or that have an
  emergency or a high priority.
- **A phone that is turned away stays registered** if it was. It keeps its data sessions, but cannot use them meanwhile.

A refusal is work for the AMF too. So it also asks the gNBs with an `OverloadStart` to turn some phones away before it
hears of them (TS 38.413 §8.7.7):

- **First half of them, then more.** As long as the AMF is full, it asks again after each `ask_gnbs`, and each time half
  as many can come as before, down to 1%. Once it is not full any more, twice as many can come each time. At the end it
  sends an `OverloadStop`. The steps are our own choice, because 3GPP leaves them open.
- **The gNB chooses by chance**, among the phones that want something themselves and have no priority. Each of those that do
  not get in has to wait 1 to 16 seconds, as in a full cell.
- **It also turns away phones that want to leave** while they sleep, because it cannot see that (TS 38.413 §8.7.7.2). Such a
  phone is gone, as it may be (TS 24.501 §5.5.2.2.6 b), but the AMF does not hear of it and has it registered until it misses
  the phone. With `ask_gnbs: none`, all can leave properly.
- **A phone that [rests](#quiet-phones) comes back without being asked**, which real gNBs can hold back too (TS 23.501
  §5.19.5.2).
- **Each of the two can be turned off alone.** Here is what they do in an AMF that needs `5ms` for a message, when
  phones come to one gNB for the first time within 10 seconds. So many are registered after 5 minutes:

| | 1,000 phones | 3,000 phones |
|---|---|---|
| Both, as usual | 541 | 1,371 |
| Only the gNBs, `back_off: none` | 1,000 | 3,000 |
| Only the AMF, `ask_gnbs: none` | 22 | 9 |
| None of them | 81 | 6 |

With the first and third, the others come back after 15 to 30 minutes. With the last one, everybody keeps trying, and the
AMF is busy with requests whose phones have already given up.

#### Data sessions that the core refuses

An SMF that is full refuses new data sessions with the cause `InsufficientResources`, and with a time for which the phone
may not ask for one in that data network again (T3396, TS 23.501 §5.19.7.3 and TS 24.501 §6.4.1.4.2). Some seconds after
the time is over, the phone [asks again by itself](#sessions-that-a-phone-asks-for-again).

- **Each phone gets a random time** from half of `back_off` to all of it. 3GPP leaves the time open, so the `30min` is our
  choice, as for the AMF.
- **What is open stays open.** The SMF only refuses new sessions, so it still handles handovers, calls and changes.
- **Refusing takes time too**: the SMF needs its `time` for each refusal. So a short `back_off` keeps it busy with phones
  that come back too early, until they wait longer by themselves. A long one lets phones wait although there is room.
- **It does not help an SMF that is far too slow.** The AMF asks again when an answer takes longer than 2 seconds, and gives
  the session up after 24. Each repeated question also takes `time`.

Here is an SMF that needs `10ms` for a message, when 1,000 phones ask within 10 seconds. So many have a data session
after a while. The second number is without the [help of the AMF](#functions-that-ask-others-to-hold-back), with
`tell_others: none`:

| `back_off` of the SMF | 1 minute | 5 minutes | 40 minutes |
|---|---|---|---|
| `10s` | 218, 318 | 218, 1,000 | 1,000, 1,000 |
| `1min` | 198, 246 | 247, 1,000 | 1,000, 1,000 |
| `30min`, as usual | 111, 12 | 111, 12 | 1,000, 1,000 |
| `none` | 141, 0 | 141, 0 | 1,000, 248 |

The AMF uses its own `back_off`, `30min` here, for the phones that it refuses. So with `1min` for the SMF alone, the help
makes the others wait longer. Give both the same if you change it.

#### Functions that ask others to hold back

An SMF, AUSF, UDM, NSSF, PCF, EIR, NSACF or UPF that is full says so in its answers, and by how many percent others should
reduce their requests (TS 29.500 §6.4.3, and TS 29.244 §6.2.4 for UPFs). Functions here do not send some requests less, but refuse what would lead to them:

| Full function | Who holds back | What it refuses, with a time to wait |
|---|---|---|
| AUSF, UDM, NSSF, PCF, EIR | AMF | Phones that come for the first time or were away, as if it were [full itself](#phones-that-the-core-turns-away) |
| NSACF | AMF | The same, but only phones that want a slice that [can be full](#slices-that-are-full), and only once they have shown who they are |
| SMF | AMF | New data sessions, with the cause `Congestion` |
| UDM, PCF, NSACF, UPF | SMF | New data sessions, for an NSACF only those in a slice that can be full, and for a UPF only those that no other UPF can take, as if it were [full itself](#data-sessions-that-the-core-refuses) |

- **First half of them, then more**, with the same steps as for [gNBs](#phones-that-the-core-turns-away), one after each
  `tell_others`. If several functions are full, the highest number counts. Which ones are refused is chance.
- **Each answer says it again**, and holds for 10 seconds, or for twice `tell_others` if that is longer. Others
  spare a function that restarts until then, so for two minutes with `tell_others: 60s`. Only a UPF is asked as usual at
  once, because the SMF learns of the restart. The steps and these times are our choice.
- **Who holds back needs a `back_off`.** With `back_off: none`, the AMF or the SMF ignores what others ask for.
- **An NSACF that asks for nothing counts wrong.** Who gets no answer from it in time lets phones and sessions in
  [uncounted](#slices-that-are-full), so many more than the slice allows can get in.
- **All slices that can be full are held back together**, because one NSACF counts for all. A phone that also wants another
  slice is turned away completely. The AMF only looks at slices with a limit for `phones` and the SMF at those with one
  for `sessions`.
- **What goes on is not held back**, such as handovers, updates and phones that leave. Neither are phones with an
  emergency or a high priority, which no scenario has yet.
- **Another UPF takes the sessions** that a full one does not get, also if it is farther away or a [spare](#upfs-and-servers), because the
  SMF considers the load (TS 23.501 §6.3.3.3). If there is none, the SMF refuses them. If several are full, each
  gets as much less as it asks for, but those that ask for less also take what the others do not get. What others took counts
  for the full one until these data sessions end. So it does not get all new ones afterwards, although it has the fewest.
- **Let all UPFs that share phones ask**, or none. One with `tell_others: none` gets what the others do not take, and can be
  lost for that.
- **If a UPF restarts and no other one has room, sessions wait for it.** All that waited go on at once. That can be too much
  for a slow one, or for another one if the UPF never comes back. A real SMF has the same problem.
- **A UPF that is far too full is lost anyway.** If an answer takes longer than all tries of the SMF, the SMF takes the UPF
  for dead and ends its sessions ([#1104](https://github.com/aruizrab/rusty-core/issues/1104)).
- **An AUSF asks the UDM as before**, because the AMF has already held back for both. An AMF asks nobody, because it has
  the gNBs.

Here is a UDM that needs `10ms` for a message, when 1,000 phones come for the first time within 10 seconds. So many are
registered after a while:

| `tell_others` of the UDM | 1 minute | 5 minutes | 40 minutes |
|---|---|---|---|
| `1s`, as usual | 181 | 181 | 1,000 |
| `none` | 94 | 94 | 475 |

With `none`, the answers come so late that the AMF rejects the phones. They come back after 12 minutes (T3502, TS 24.501
§5.5.1.2.7), all within some seconds again, so the same happens to many of them.

For a UPF that needs `10ms`, when 600 phones come within 4 seconds, about 160 have a data session after 5 minutes, and all after
40. With `none`, the SMF loses the UPF and all sessions there after 18 seconds. But the phones ask again soon, so all have
one after 5 minutes. So holding back protects what is open, but the wait of `30min` can cost more than it helps.

### Limits that change

A step with `change_limits` changes numbers for a while:

```yaml
timeline:
  # Half of what the file says, for ten seconds.
  digger: {at: 5s, for: 10s, who: {interface: n3, from: upf, to: village}, do: change_limits, rate: "50%", fault: true}
  concert: {at: 20s, who: village, do: change_limits, phones: 5, uplink: 1Mbps}
  noisy-neighbor: {at: 30s, for: 5s, who: amf, do: change_limits, time: "500%"}
```

The step can [repeat](#steps-that-repeat). A gNB as `who` means its cell, and a core function is called by its name. A step is for one of them. Links are named as for a [fault](#faults), also without `from` or `to` for all of them. The
keys are the same as above, and a number that the step does not name stays as it is. Each can be:

- **a new value**, also where there was no limit. A `delay` can [vary](#delays-that-vary) here too;
- **a share** from `"1%"` to `"1000%"` of what holds without any step, if there is a limit. Of a delay that varies, it
  is a share of every number in it;
- **`none`** for no limit.

For a function, a share in `time` also counts for `times`, and anything else holds for every message. There is no
`times` in a step.

What waits already is not lost, but goes on at the new rate. A function ends the message that it has begun as before. If `phones` falls, nobody has to leave. Nothing overtakes
what was sent before it, so after a longer `delay` is over, messages still arrive late until those sent with that delay
have arrived. After `delay: 5s`, that takes up to 5 s, and no row says that they waited. If
several steps change the same number at the same time, the one that began last counts, and when it is over, what the
others say. The step is a fault only with `fault: true`. Then what gets full or lost at this limit has its [label](datasets.md#labels).

## Faults

Some steps make something go wrong on purpose, for example to see how the core copes. Try
[`faults.yaml`](../scenarios/faults.yaml).

```yaml
timeline:
  lossy-n2: {at: 5s, for: 10s, who: {interface: n2}, do: drop, chance: "10%"}
  slow-n4: {at: 5s, who: {interface: n4, to: upf}, do: delay, by: 50ms}
  crash: {at: 30s, who: amf, do: restart}
```

The output shows the name of the step with everything that it does. This can go wrong (`do`):

| `do` | What happens |
|---|---|
| `drop` | Messages do not arrive |
| `delay` | Messages arrive later. Those sent after them can overtake them. With a [rate](#limits-of-the-network) on `n2` or `xn`, they wait before the link, and are lost if their sender restarts or fails |
| `change` | One random part of each message is different: a bit, an octet, a few octets more, or an earlier end |
| `duplicate` | Messages arrive twice |
| `restart` | A core function or gNB loses its state and starts again at once. Phones without a connection still hear a gNB that calls them |
| `fail` | A gNB is off from one moment to the next, and tells nobody. See [gNBs that fail](#gnbs-that-fail) |
| `disconnect` | The N2 association of a gNB is lost with the messages under way, and both ends learn of it. With `for`, everything between the gNB and the AMF is lost for so long. Without it, the gNB connects again at once |
| `weaken` | A gNB sends weaker, so that phones hear it less far. See [gNBs that get weaker](#gnbs-that-get-weaker) |

For `restart`, `who` is `amf`, `ausf`, `udm`, `smf`, `nssf`, `pcf`, `eir`, `nsacf`, a UPF or a gNB, and for `fail`, `disconnect` and `weaken` one gNB,
a list of them, or a [group](#groups-of-gnbs) of them, also with `count` or `share`. If the AMF restarts, all its N2 associations are lost too, which only the gNBs learn. For the other
four, `who` is a link:

| Key of `who` | Says | If absent |
|---|---|---|
| `interface` | Which messages it strikes: those on the `radio`, `n2`, `n3`, `n4`, `n6` or `xn`, or between the core functions (`sbi`) | Required |
| `from` | Only messages from this node: a gNB, a phone, also one of a group, a core function, such as a UPF, or a server, such as `internet` | Any node |
| `to` | Only messages to this node | Any node |

These four also have more keys of their own:

| Key | Says | If absent |
|---|---|---|
| `for` | How long it strikes messages | Until the end |
| `chance` | The chance of each message, in whole percent | `"100%"` |
| `skip` | How many messages that it would strike pass first | None |
| `count` | The most messages that it strikes | All |
| `by` | How much later the message of `delay` arrives, or the copy of `duplicate` | Required for `delay`. The copy arrives right after the original |

A few things to know:

- `change` does not work on `sbi`, because these messages have no octets yet. On `radio` it changes only the messages
  between phones and the core (NAS) and IP packets, not what a phone and a gNB say to each other.
- A changed message is what the receiver would get if checksums of the network missed the
  change. It can have lasting effects, as on a real network. For example, the AMF can accept a gNB
  under a wrong identity, or refuse it for good.
- During a registration, the AMF repeats a request to the AUSF, the UDM or the NSSF every 2 seconds until it has an
  answer, and the AUSF repeats its request for authentication data to the UDM every second. So a phone still gets in if
  some of these messages are lost. After 10 seconds without an answer, or 5 for the AUSF, the core rejects the phone with
  cause 111, and the phone tries again after 12 minutes (TS 24.501 §5.5.1.2.7). A phone that is registered already and
  only needs new keys keeps its old ones. The AMF repeats its question to the equipment register in the same way, but
  without an answer the phone [gets in](#devices-that-are-not-allowed).
- A request between core functions that arrives after a later one of the same sender about the same session, or about who
  serves a phone, does nothing, and neither does a copy. A late request to open a session for which the phone asked again gets
  `LateOverlappingRequest` (TS 29.502 §5.2.3.3.1), and others that came too late get `TimedOutRequest` (TS 29.500 §6.11.2).
- The AMF repeats a request about a data session after 2, 6 and 14 seconds until the SMF answers, and the SMF answers a
  copy as it did the first. After 24 seconds the session ends on both sides, with the event `SmfSilent` of the AMF. The
  phone gets its own message back, or learns it when it wants to use the session. That a session ended is repeated for
  minutes, by the AMF and also by the SMF to the AMF, the UDM and the PCF. The SMF also repeats the requests with
  which the PCF and the UDM get to know a session.
- Messages of a procedure often happen at the same time. To hit one of them, use `skip` and `count`. For
  example, `skip: 2, count: 1` strikes only the third.
- `drop` on `n2` or `xn` also drops what SCTP would send again, so it stands for a worse failure
  than a lost packet. On `xn` it also drops packets that one gNB sends after a phone to the next.
- If several steps strike one message, they do so in alphabetical order of their names. What
  strikes it after `duplicate` does not strike the copy, so a later `delay` can put the original
  behind its copy.
- Which messages a fault strikes depends on the seed and its name. Adding or removing other faults
  does not change that, unless they change which messages there are. A message that another
  fault dropped counts, but nothing more happens to it.
- A restarted function has the configuration and subscribers that it started with.
  The NSSF also remembers which slices are away. The PCF also remembers the changes and limits, the registered phones and
  which data sessions are open. Messages that were on their way still reach it, except on an association that is lost. A
  phone only learns that its gNB restarted when it uses its connection the next time. A gNB goes on counting its phones
  and tunnels where it stopped, so that nothing from before fits one that came after.
- After a restart of the AMF, the SMF or a UPF, the data sessions end. Each phone opens its sessions
  [again](#sessions-that-a-phone-asks-for-again) some seconds after it learned that, and its traffic goes on.
- The other functions notice a restart when they next hear from the restarted function, and then
  drop everything of its former life. Until then, they still count on it:
  - After a restart of the SMF, that is the next time the SMF answers the AMF about any session or has something for a phone, and the
    next time it registers a session at the UDM or the PCF. The gNBs then release its old sessions. A
    phone is not told, so `open_session` with the same number still says that the session is in use. The phone
    learns that it is gone when it wants to use or close it, for example with a `ping`.
    If closing it is the first that the SMF hears after its restart, the phone gets no answer until it asks again 16
    seconds later ([#709](https://github.com/aruizrab/rusty-core/issues/709)).
    It then mostly gives out other addresses than before, so that late packets for an old session do not reach another
    phone. It does not know the old ones, but starts further on in its [range](#upfs-and-servers), by 10,000 addresses for
    each second. Once that has gone round the range, which takes 52 seconds in the largest one, the start can be among
    the old addresses again. The more of the range is in use, the likelier that is. It also starts among them if phones
    opened more than 10,000 sessions for each second since the start before.
  - After a restart of the AMF, it is the next session that the AMF asks an SMF for, and the next phone
    that it registers at the UDM or the PCF. The phones have to register again.
  - After a restart of the UPF, it is the next packet of a phone in an old session, the next session that the
    SMF asks it for or changes, or the next time they ask each other whether they still work, which they do every
    60 seconds. That time counts in whole seconds, so if the UPF restarts within the second in which it started, only
    a packet or a session shows it. A restarted SMF contacts the UPF at once. The phones are told that their sessions ended. The
    first session that a phone opens after a restart of the UPF takes 5 seconds longer, because the SMF waits
    before it sets up a new association. If another UPF reaches the gNB, that one takes the session at once. A
    `close_session` during these 5 seconds does nothing, because the phone does not have the session yet.
  - After a restart of the AUSF, it is the next phone that answers a challenge from before. The AMF then asks
    for a new challenge, so the phone registers a moment later. If the AUSF forgets that one too, the AMF rejects the
    phone, which tries again after 12 minutes.
  - The UDM does not learn again who serves a phone, until the phone registers or opens a session
    ([#686](https://github.com/aruizrab/rusty-core/issues/686)).
- A step with `fault: false` does the same, but the event tables take it for a part of the plan: nothing gets its label. So
  a link that is always slow, or a restart for maintenance, does not look like something to find. A `withdraw_slice` or
  `change_policy` with `fault: true` gets a label, for example if the operator makes a mistake.

### gNBs that fail

Try [`power-cut.yaml`](../scenarios/power-cut.yaml), in which a gNB fails while phones move around it, and another one loses its
link to the core.

```yaml
timeline:
  power-cut: {at: 20s, for: 40s, who: middle, do: fail}
  dug-up-cable: {at: 90s, for: 20s, who: [west, east], do: disconnect, gap: 30s}
```

A gNB that fails is off until it starts again after `for`, or until the end of the run. Its state is lost, and nothing
reaches it.

- **Phones notice after a second.** That is the time of T310 in this simulation, after which a phone declares that its radio
  link failed (TS 38.331 §5.3.10.3). It reports `RadioLinkFailed`, and its connection is over. If it [moves](#movement), it
  goes to the gNB that it then hears best, and connects there when it has something to send. A phone without a connection goes
  there at once, also if it was just asking for one, and so does one that [rests](#quiet-phones).
- **Without another gNB, a phone waits.** It reports `NoCell`, stays registered (TS 24.501 §5.2.3.2.6), and goes on when a gNB is
  back or it comes to another one. In a scenario without `radio`, a phone knows no gNB but its own.
- **What a phone wants to send then waits for 1.5 seconds at most.** After that it drops the ping or the burst, with
  `PingNotSent` or `BurstNotSent`, and the last line of the run counts them.
  - At most 32 pings and bursts wait at a time, and a newer one takes the place of the oldest. So only the newest ones go
    out when a gNB is back. From then until the core has connected the session, nothing gets too old, but while 32 wait, the
    phone drops new ones.
  - What tells a host to begin or end [a stream](#traffic) waits for as long as it takes, and does not count. What such a
    stream missed in up to 10 seconds then comes at once.
  - If a phone loses its gNB while it still waits for the core to connect a session, that attempt fails, and it drops at
    once all that waited for it, with `NoUserPlane`. That includes what tells a host to begin a stream, which then counts
    as a burst that was not sent, and what tells it to end one, which nothing reports. Then the host goes on, and the phone
    tells it again when it gets more of that stream.
  - The specifications do not say what a phone without a gNB does with its data, and we found no public measurements of real
    phones. So this is our choice: the longest time that a network can name for a phone to drop a packet that it cannot
    send, without the extensions and `infinity` (`discardTimer`, TS 38.331 §6.3.2, TS 38.323 §5.3). An app that sends again
    what got lost is not simulated.
- **A phone does not try to go on with its connection elsewhere**, as with an RRC re-establishment (TS 38.331 §5.3.7). It makes a
  new one, and what was on its way is lost.
- **The AMF notices after 20 seconds**, because the gNB does not answer any more. That is our choice: with the settings of
  `run`, SCTP takes 15 to 20 seconds while a message waits for its confirmation, and [up to two minutes](run.md) otherwise. It
  also does so if the gNB is on again by then but has no link to the core, or if messages from before the failure are still
  arriving. Until then, the AMF and the UPF count on the gNB, and what they send there is lost. Then the AMF ends the connections of its phones, and calls them through other gNBs if it has something for them.
- **A gNB that starts again** has the configuration that it started with, and connects to the core and to its neighbors.
  Phones hear it once the core has accepted it. If it is back before anybody noticed, phones only learn that it lost its state when they use
  their connection.
- **Other gNBs are not told.** One that wants to hand a phone over to it gets no answer. A phone measures only gNBs that are on,
  so this happens only at the moment of the failure. If a phone [rests](#quiet-phones) at another gNB than the one that
  failed, it connects anew when it has something to say, because the other one cannot ask about it.
- **If another step says something else meanwhile**, the newest `fail` says when the gNB is back, also if that is sooner, and the
  newest `disconnect` with `for` says when it has its link again. `restart` does nothing to a gNB that is off. If a
  `disconnect` with `for` begins while the gNB is off, what the gNB sent before it failed still arrives. Such a
  step can change when the gNB is back without striking anything, which the dataset reports as a fault without effect. Give
  it `optional: true` if that is what you want.

While a gNB has no link to the core, phones still hear it, but it turns away those that want to connect. It asks the AMF
every five seconds to accept it, so it can take so long until it is ready after `for`. What phones want meanwhile can take
longer than the link needs to come back:

- A phone that a step tells to open a data session cannot do so without a connection. It
  [asks again by itself](#sessions-that-a-phone-asks-for-again), each time after a longer wait.
- Other steps that need the core, such as `ping`, fail, and the phone does not try them again.
- A phone that registers tries five times, ten seconds apart, and then waits 12 minutes (TS 24.501 §5.5.1.2.7).

At the end of a run, a gNB that is still off or without its link is not a problem, nor is what became of phones that
had a network and hear no gNB any more. `sim` counts only gNBs that are on as connected.

### gNBs that get weaker

Try [`weak-antenna.yaml`](../scenarios/weak-antenna.yaml), in which ice builds up on an antenna.

```yaml
timeline:
  ice: {at: 25s, for: 60s, who: middle, do: weaken, by: 40, ramp: 20s}
```

| Key | Says | If absent |
|---|---|---|
| `by` | How much weaker the gNB sends than usual, in whole dB up to 100. 0 is as usual. Or a range such as `{from: 10, to: 30}`, from which the seed draws once for each round | Required |
| `ramp` | How long it takes to get there, in a straight line in dB. After `for`, it takes as long to get back | It changes at once |
| `for` | After how long it starts to get as strong as usual again | It stays weak |

- **Phones hear it at their next [measurement](#movement).** Everything that depends on the level of a gNB follows: which one a
  phone chooses, handovers, `rsrp` and `sinr`. Other cells are disturbed less. Phones that hear no gNB well enough any more have no
  network until they do.
- **It needs the section `radio`**, and does nothing to phones without a place, because they always hear their gNB.
- **The newest `weaken` counts**, from the level that the gNB has by then. A later one with `by: 0` ends an earlier one.
- **A gNB that restarts or fails stays as weak**, because that is about its antenna.
- **A step that comes `after` it does not wait for the `ramp`**, only for `for`.

## Files in format 1

This version does not run files in format 1. `validate` names each place that has to change, and what to write there. In
short:

| Format 1 | Format 2 |
|---|---|
| `- {at: 1s, phone: phone-1, do: register}` in a list | A name for each step, and `who`: `join: {at: 1s, who: phone-1, do: register}` |
| `faults` with `node`, or with `interface`, `from` and `to` | Steps with `who: amf`, or `who: {interface: n2, from: amf}` |
| `arrival: {start: 1s, pattern: together}` | `{at: 1s, who: sensors, do: register}` |
| `arrival: {start: 1s, pattern: steady, every: 2s}` | `{at: 1s, who: sensors, do: register, gap: 2s}` |
| `arrival: {start: 1s, pattern: random, within: 9s}` | `{at: 1s, who: sensors, do: register, over: 9s}` |
| `outages` of `nssf`, `changes` of `pcf` | `nssf: {}` or `pcf: {}`, and steps with `withdraw_slice` or `change_policy` |
| `area` and `points` in `mobility` | The same keys in the group, next to `mobility` |
| `from` and `until` | `at` and `for`, which is the time in between |
| `traffic: {every: 5s, uplink: ...}` | A name for each stream, and `every` says what is random: `traffic: {app: {every: {each_time: {from: 0s, to: 10s}}, uplink: ...}}`. With `timing: steady`, just `every: 5s` |
| `device: smartphone`, `sensor` or `camera` | The [preset](presets.md) `simple_phone/1`, `simple_sensor/1` or `simple_camera/1`: `profile: simple_camera/1` in the group. It also opens the data session, after 1 second |
| `count` of a phone that misbehaves, which was 1 if absent, and `every`, which was `100ms` | `times` and `every`. Without both, it sends one message |

Files in format 2 for version 0.4.0 can have `device` too, and `validate` says the same about it.

Steps at the same moment were in the order of the list and are now in that of their names. A recorded run has other
bytes than before, because the steps have events of their own. With `over`, the phones also register at other random times
than with `pattern: random`, although the time in which they do is the same.

## Protection of signaling

Once a phone is authenticated, NAS signaling is always protected against changes
and replay with 128-NIA2. `ciphering` in `network.security` decides whether it is
also encrypted:

| Value | Algorithm | A capture is readable |
|---|---|---|
| `nea2`, the default | 128-NEA2 | with the keys, see `export_keys`, or in a copy, see `decrypted_n1` |
| `nea0` | None | without keys |

To read `nea0` messages, Wireshark needs the option "Try to detect and decode
5G-EA0 ciphered messages" of its NAS-5GS protocol.

`concealment` in `network.security` decides how a phone hides its permanent identity when
it has no temporary one (TS 33.501 Annex C):

| Value | A phone sends its identity |
|---|---|
| `profile_a`, the default | encrypted for the home network, with Curve25519 |
| `profile_b` | encrypted for the home network, with secp256r1 |
| `none` | in the open, so that anyone can read it in a capture |

The keys of the home network and of the phones come from the seed, so a run still repeats
exactly. A phone sends the same encrypted identity for up to a minute, as TS 24.501
demands (T3519, §10.2).

NEA1, NIA1, NEA3 and NIA3 are not implemented. They use SNOW 3G and ZUC. NIA0,
which would leave signaling open to changes, cannot be chosen.

## Protection of packets

What phones send and receive over the radio is also protected. The SMF decides that for each data session and tells
the gNB, also when the phone moves to another one (TS 33.501 §6.6.1). `user_traffic` in `network.security` changes what it wants:

```yaml
network:
  security:
    user_traffic: {integrity: preferred, ciphering: required}
gnbs:
  old: {id: 000001/24, tracking_area: "000001", cannot_protect: [integrity]}
```

`integrity` keeps others from changing the packets, and `ciphering` from reading them. Each can be:

| Value | A gNB that cannot do it |
|---|---|
| `required`, the default | refuses the data session. A phone that has one elsewhere is not handed over to this gNB with it |
| `preferred` | serves the phone without it. The SMF reports `LessProtected` |
| `not_needed` | has nothing to do. The others do not protect the packets either |

gNBs can do both, except for what `cannot_protect` names. The event `SessionSetUp` of a gNB says what the SMF wanted and
what the gNB does. If a gNB hands a phone over with another policy than that of the SMF, the SMF corrects
the new gNB, and reports `WrongProtection`.

The simulated radio has no packets that somebody could read, so there the protection is only agreed on.

## Hash

The hash identifies what a scenario means. It stays the same when you change:

- formatting, comments or the order of keys, names, slices, interfaces and formats;
- how a time is written, such as `1s` or `1000ms`;
- whether a default is spelled out;
- whether a profile names a [preset](presets.md) or has the same values itself;
- the shares of [profiles](#profiles), if each still has the same number of phones;
- how a mix of [contracts](#contracts) is written, such as `[basic, fast]` or both with `"50%"`.

It also leaves out the seed, so runs of one scenario with several seeds share a
hash. Record both. A new version of Rusty Core may change the hash of a file
until version 1.0.
