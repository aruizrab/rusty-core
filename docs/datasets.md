# Datasets

`sim` and [`run`](run.md) record a run in a directory that stands on its own:

```sh
rusty-core sim scenarios/one-ping.yaml runs/first
```

The directory must not exist yet, so a run never overwrites another.

[`first-dataset.yaml`](../scenarios/first-dataset.yaml) is a complete example: 1,000 phones with data
sessions and traffic, six faults and four phones that misbehave. Its recording has about 24 MB. Ten phones never open
a session: eight that faults keep from registering before the run ends, and two that misbehave and are not told to
open one.

`scripts/check-dataset.sh` records this in CI and checks it only with programs of others. Among
other things, each captured message has to have the same octets as its row in the table. Whatever
Wireshark finds wrong has to come from a phone and have the label of a fault or misbehavior that
breaks messages.

| File | Holds | Written |
|---|---|---|
| `scenario.yaml` | A copy of the scenario file | By `sim` |
| `scenario-full.yaml` | The same scenario with the values of its [presets](presets.md) written out | By `sim`, if the scenario uses presets |
| `snapshot.json` | [What somebody added](#runs-that-somebody-changed) to the run, and where the run was at the end of the recording | If anything was added, or if this is [a part of a run](#a-part-of-a-run) |
| `start.json` | [What there was](#a-part-of-a-run) when the recording started | If something had happened before |
| `configuration.yaml` | A copy of the [configuration](run.md#configuration), and never of the keys | By `run` |
| `events.parquet` | [Everything that happened](#events), as a table | Always, unless `tables` in `capture` leaves it out |
| `events.jsonl` | The same table as lines of JSON | If `tables` in `capture` has `jsonl` |
| `phones.parquet`, `phones.jsonl` | [What each phone is](#phones), as a table in the same formats as the events | By `sim` |
| `metrics.txt` | The [measurements](#measurements) for Prometheus | Always |
| `n1.pcapng` | The messages between phones and the AMF (NAS) | If `interfaces` in `capture` has `n1` |
| `n1-decrypted.pcapng` | The same, [without encryption](#encrypted-messages) | If `decrypted_n1` in `capture` is `true` |
| `n2.pcapng` | The messages between gNBs and the AMF, with those of phones inside | If `interfaces` has `n2` |
| `n3.pcapng` | The packets of phones in tunnels (GTP-U) between gNBs and UPFs | If `interfaces` has `n3` |
| `n4.pcapng` | The messages between the SMF and UPFs (PFCP) | If `interfaces` has `n4` |
| `n9.pcapng` | The packets of phones in tunnels (GTP-U) from UPF to UPF, and the messages with which these ask whether the other is there | If `interfaces` has `n9` |
| `xn.pcapng` | The messages between gNBs that [moving phones](scenarios.md#movement) share (XnAP) | If `interfaces` has `xn` |
| `xn-u.pcapng` | The packets that go from the old gNB of a phone to the new one, in tunnels (GTP-U) | If `interfaces` has `xn` |
| `validation.json` | Whether the dataset is [valid](#is-the-dataset-valid), and why not | Always |
| `keys.json` | The test keys of the phones | If `export_keys` in `capture` is `true` |
| `manifest.json` | What ran, and a checksum of each file above | Always, last |
| `host.json` | When the run started, how long it took and on what kind of machine | Always |

If `manifest.json` is missing, empty or not valid JSON, the recording was cut short,
for example by a full disk.

## Repeat a run

Only a simulation can be repeated. What radios outside do, and when, is in no file, so the manifest of `run` has
`repeatable: false` and names no scenario and no seed.

Run `scenario.yaml` with the version of Rusty Core that the manifest names, built from its
`commit`. The
command prints the checksum of the manifest at the end. If it is the same as
before, so is every file but `host.json`, which the manifest leaves out for this
reason.

A scenario that uses [presets](presets.md) is there a second time, as `scenario-full.yaml`: each profile has all of its values
and says with `based_on` which preset they come from. Presets that a group names directly are profiles there too. This
file has the same hash and gives the same events, so you can see what each phone was without looking up a preset. The
manifest is another one, because the files of the two recordings differ.

CI runs a ping through the core twice as a native program and once as wasm, as a browser would,
and compares every event and every file but `host.json`. If this check fails, it
prints the first event that differs, or the first file if all events are the same. It
also names each file that differs from what `sim` records. Run it with `scripts/check-repeatable.sh`.
Parquet files also depend on the program that writes them, so its version is fixed.

| Key in `manifest.json` | Says |
|---|---|
| `format` | Version of the layout of the directory and its JSON files, always 1 for now. New files and new keys can come without a new version, so skip those you do not know |
| `version` | Version of Rusty Core, a `+` and the start of the commit. It ends with `.modified` if somebody changed the source after that commit, and then nobody else can repeat the run. `rusty-core --version` prints it too |
| `commit` | The commit that was built. This key and the `+` are missing if the build could not ask Git, for example in a downloaded archive of the source |
| `scenario` | [Hash of the scenario](scenarios.md#hash), which a comment does not change |
| `seed` | Start of all random streams |
| `repeatable` | `false` if radios outside took part. Then `scenario` and `seed` are missing. Otherwise this key is |
| `replaced_identities` | `true` if the permanent identities are [not the real ones](run.md#what-a-recording-says-about-people). Otherwise this key is missing |
| `hidden_user_packets` | `true` if the packets of phones are zeros. Otherwise this key is missing |
| `parent` | Only of a [fork](playing.md#fork): `snapshot`, the SHA-256 of the snapshot that it comes from, as `save` wrote it, and `until`, up to when both runs are the same: the time (`time_ns`) and the number of the first event that can differ (`next_event`) |
| `started` | Only if [something had happened before](#a-part-of-a-run) the recording: the time (`time_ns`) and the number of the first event that can be in it (`next_event`) |
| `ended` | Only if the recording [ended while the run could go on](#a-part-of-a-run): the time, and the number that the next event would have had, as in `started` |
| `stopped` | Only if somebody [stopped the run](playing.md) before its scenario ended: the time (`time_ns`), and the number that the next event would have had (`next_event`). `sim` runs further, so it gives another dataset |
| `reached_limit` | Only if the recording ended because of a [limit](#runs-with-limits): which one, and how much it allowed, such as `{"events": 1000}` |
| `changes` | Only if somebody [added something](#runs-that-somebody-changed) to the run: how often. The `scenario` is then the one from the start, and alone gives another dataset |
| `missing` | Only if a [core in real time](run.md) with `allow_gaps` did not wait for its recording. A list of gaps, each with the numbers of its first and last event (`first_event`, `last_event`), how many `events` are missing, and the times of these two (`from_ns`, `until_ns`). These events are neither in the tables nor in the captures, and `cause` of others can name them. Measurements in a gap are there, so their totals are right |
| `tables` | Version of the columns of the [event tables](#events) (`schema`), and what wrote the Parquet file (`parquet_writer`), if there is one |
| `files` | Length in octets and SHA-256 of each file |

### Runs with limits

Whoever starts a run can [limit it](scenarios.md#limits), and so does a [live core](control-api.md#calls). If a run or its recording ends
because of that, `reached_limit` in the manifest has one of these keys. The number is the limit, not what there was:

| Key | Limit of |
|---|---|
| `events` | The events of the run |
| `seconds` | Real time. This one strikes at another place each time, so the dataset cannot be repeated |
| `memory_octets` | The estimated memory of the run, or on the command line that of its measurements, which are only written at the end |
| `waiting` | Messages and timers that wait. Only a live core has this limit |
| `recording_octets` | The size of the recording. `sim`, `batch`, `play`, a live core and [`run`](run.md) look at it from time to time, so files can be larger |
| `free_disk_octets` | What has to stay free on the disk. Only a live core has this limit |

If the run itself could not go on, the manifest has `stopped` too, and the dataset is [not valid](#is-the-dataset-valid), because the
scenario did not end. If only its recording ended, it has `ended` or, from `run`, neither, and what it has is complete.

### Runs that somebody changed

The [control API](control-api.md) can add phones, faults and other steps to a run while it goes on. When such a run is
[restored](playing.md#save-and-restore) and recorded, its dataset also has `snapshot.json`. This is a snapshot of the run at
the end of the recording, with the text of everything that was added and the exact place where that happened. The event table has
a `Changed` row at each of these places.

So this gives the same dataset again, with the same version of Rusty Core:

```sh
rusty-core restore runs/changed/snapshot.json runs/again </dev/null
```

`scenario.yaml` is still the scenario from the start, and `sim` with it gives a run without the changes. The same goes for
`scenario-full.yaml`: what was added is only in the snapshot, with [presets](presets.md) by their names, whose values never change.

### A part of a run

With [`play`](playing.md#record-a-part) and the [control API](control-api.md#calls), a recording can start and end at any moment while the run goes on. From its start to its end it has
the same events, labels and messages as a recording of the whole run, also in `n1-decrypted.pcapng`. What happened before is
missing, so:

- **`start.json` says what there was,** and the numbers that later messages and events call it by. Each node knows only its own part,
  and one can still have what another has already let go, so there is a list for each kind. TEIDs are hexadecimal text, as in the event table. The file has the place of the start (`time_ns` and
  `next_event`) and these lists. A key is missing if nobody knows it.
  - `nodes` has everything but phones, each with its name (`node`) and the `number` that `data` in the event table calls it. A
    node on N3 or N4 also has its `address`, and a gNB says whether the AMF had accepted it (`ready`) and [where it is](#where-phones-are) (`antenna`). One that
    [failed](scenarios.md#gnbs-that-fail) and has not started again has `off: true`. One that
    [sends weaker](scenarios.md#gnbs-that-get-weaker) than usual has `weakened`: by how much `now`, `by` how much in the end, both in
    hundredths of dB, and how much longer it takes to get there (`over_ns`).
  - `phones` has each phone with its `node`, `number` and `supi`, whether it takes itself for `registered`, and its `gnb`, or the
    last one. `gutis` are the temporary identities that the phone or the AMF uses for it. A phone that has
    [vanished](scenarios.md#phones-that-vanish) and is still away has `vanished: true`. `data_sessions` has the `number`, `address`,
    `data_network` and `slice` of each session, as the phone knows it.
  - `connections` has each `phone` at a `gnb`, as this gNB or the AMF knows it: the numbers that N2 calls it by, those of Xn while it goes from one gNB
    to another over Xn, and the tunnels on N3 of its `data_sessions` at the gNB. A phone that changes its gNB can have two, because the new gNB prepares one before the phone
    arrives, and the old one ends later. In `from_gnb_teid` the new gNB gets what still reaches the old one. A connection also stays
    for a moment after its phone is gone. `phone` is missing if neither the gNB nor the AMF knows who it is.
  - `second_gnbs` has each `phone` that [uses two gNBs](scenarios.md#two-gnbs-at-once), is about to, or did until just now: its second
    `gnb`, the `first_gnb`, which has the one in `connections`, the numbers that Xn calls it by, and the tunnels of the `data_sessions` that the second gNB has. In
    `from_gnb_teid` it gets what still reaches the first one. A key is missing if neither of them knows it, and a phone can have two entries while it changes its second gNB.
  - `passed_on` has the tunnels in which packets still reach the old `gnb` of a `phone` (`gnb_teid`), and where that one sends them:
    `to` the new gNB, or to a UPF that knows the way. `phone` is missing if the old gNB does not know who it is.
  - `network_sessions` has each data session of an `smf`, or of a UPF for this SMF: whose it is (`phone`, `number`), its `address`,
    `data_network` and `slice`, what the functions of the core call it between them (`context`), and what N4 does (`n4`), with the tunnels in which the UPF gets
    its packets (`upf_teids`) and sends them `to_gnbs`. In a session through several UPFs, `n4` is about the one at the gNB, `n4_behind`
    has the others up to the one at the data network, and `to_upfs` says where they send packets to each other. It belongs to the entry in `phones` with the same `phone`, `number` and `address`. If there is none, the phone
    does not know of it yet or any more, or never learned of it. After its end, a session has no `context`, and stays until the UPF has deleted it. If the SMF has
    restarted and the UPF does not know that yet, only the `address` says whose it was. If only the AMF still thinks that the SMF has a session, there is neither `address` nor `n4`.
- **What was just under way is not listed.** An answer can have the `id` of a question from before, the AUSF the number of an authentication that had
  begun, and a phone on its way to another gNB arrives with an `identity` from there.
- **A PCF can name a session that nobody else has any more,** after restarts of both the SMF and the AMF. Its messages say whose it is (`supi`,
  `session`), as they do for the number of each policy, which `start.json` does not have.
- **`cause` and `label` can name events that are not there.** Their numbers are lower than `next_event` in `started`. The same goes for
  `timer`.
- **`keys.json` has the authentications that still matter.** These are the ones with whose keys a phone can still protect messages.
- **The first [measurements](#measurements) can cover time before the start,** because each is about a whole interval. For the same
  reason there are none of the interval in which the recording ended. Counters in `metrics.txt` begin at 0 with the recording.
- **Captures begin like those of a new association,** so the numbers of SCTP start at 1.

`snapshot.json` leads to the rest: [`restore`](playing.md#save-and-restore) with it and a new directory records the run from its
beginning up to where this recording ended.

## Is the dataset valid

`validation.json` says whether a recording is complete and whether what its scenario asked for happened.
`sim` and `play` also print what is wrong, one line for each check that failed, and
[`batch`](scenarios.md#many-at-once) names the invalid datasets at the end. An invalid dataset is kept, because
it shows what went wrong. The exit code of these commands does not depend on it.

```json
{
  "format": 1,
  "valid": false,
  "checks": {
    "faults": {
      "result": "failed",
      "problems": ["fault `late-answers` struck nothing"],
      "problem_count": 1,
      "notes": [],
      "note_count": 0
    }
  }
}
```

The example leaves out the other checks. `valid` is `false` if any check has the result `failed`. The other
results are `passed` and `not_checked`. `problems` says why a check failed. `notes` says what differs from the
scenario without making the dataset invalid. Each list has the first 100, and the count next to it says how
many there are.

| Check | Fails if |
|---|---|
| `recording` | Somebody [stopped the run](playing.md) or it reached a [limit](#runs-with-limits) before its scenario ended, or a [capture](#capture) has not as many messages as the event table has `sent` rows on its interface, apart from `N2Lost`, which [is no real message](#events), or the table of [phones](#phones) has not as many rows as the run has phones |
| `steps` | A [step](scenarios.md#steps) of the timeline, or one of its rounds or stages, never began or did not reach everyone whom it was for, except in a later round of a step that repeats [without `times`](scenarios.md#steps-that-repeat), or it had [nobody](scenarios.md#who-does-a-step) to do it, or a phone said that it could not do what it was told, such as sending a ping without a data session |
| `faults` | A step that goes [wrong](scenarios.md#faults) struck nothing, also with `fault: false`. One that is `optional` may do that. A `disconnect` of a gNB that has not set up its association again strikes nothing, nor does a `restart` or another `fail` of one that is off |
| `outcome` | At the end, something is not as it [should be](scenarios.md#run). A stopped run has no such end, so this is `not_checked` |

That a recording is only [a part of a run](#a-part-of-a-run) does not make it invalid. What went wrong before it started is not
held against it, nor is a step that never began or a fault that struck nothing, if its time was over by then. A fault that struck
before has struck. If it ended while the run could go on, nobody knows what comes, so
`faults` and `outcome` are `not_checked`, and `steps` only looks at what phones could not do and at steps that had nobody.

With `optional: true`, a step is fine that never ran, was cut short, or had nobody to do it. The same is true for the steps
that wait for it.

What a phone could not do is only a `note` if something that had happened by then can be why:

- A fault had struck, anywhere in the network.
- The network had [limits](scenarios.md#limits-of-the-network), from the start or because of a step that had begun. Only [short
  delays](scenarios.md#runs-with-short-delays) do not count.
- With a short delay, two orders to the phone had met on the way, the core had removed it or ended its data session while it
  signaled, it had opened or closed a data session while it went to another gNB, or it had come
  before the network was ready, since it was last told to register.
- The phone had heard [no gNB](scenarios.md#phones-that-go-out-of-range) that it may use, or had lost its connection because it
  did not hear its gNB any more, since it was last told to register while it heard one.
- The phone had [misbehaved](scenarios.md#misbehaving-phones) since it was last told to register, or at that moment. That it had nothing
  to replay still counts.
- Its slice had [gone away](scenarios.md#slices-that-go-away), in any tracking area.
- A slice had been [full](scenarios.md#slices-that-are-full) for it.

A phone that wanted to use its data session at a gNB that its [UPF](scenarios.md#upfs-and-servers) does not reach
is always a `note` too, with the packets that it missed because of that, unless the data session has ended since. That is why it has less
traffic than others. If the core [does not know](scenarios.md#upfs-and-servers) at once that it is back, some of them are from the time after that.

A burst of [traffic](scenarios.md#traffic) that a phone could not send is always a `note`. Nobody tells a phone to
send one.

With limits other than [short delays](scenarios.md#runs-with-short-delays), or steps that interfere with messages or nodes, as [faults](scenarios.md#faults) do, nobody can say how the run
should end, so what differs at the end is a `note` too. A step that never ran and a fault that struck nothing
make the dataset invalid also then, unless they are `optional`. Phones whose `subscription` is not `valid` are expected to be unable, so nothing is said
about them.

[`run`](run.md) has no scenario, so only `recording` is checked.

What the report does not say:

- **That the files are still as they were written.** The checks are made while recording, and do not read the
  files back. The checksums in `manifest.json` are for that.
- **That a recording is whole.** A run that was cut short has no report. It also has no manifest, which is how
  to tell.
- **That a step had an effect.** Some steps can do nothing without anybody saying so, such as a
  `network_close_session` of a session that does not exist.
- **That a step was finished.** A step ran once it began and everyone whom it was for was told. The end of the run can cut off what it started,
  such as a `flood` that has many messages left.
- **That a recording of `run` reached the end of the run.** One that ended at its
  [size limit](run.md) passes, because what it has is complete. `reached_limit` in the manifest says that it ended there.
- **That the data suits your study.** Whether there is enough of something, or too much, depends on what you
  look for.

## Events

A run writes its events as Parquet. `capture` can ask for lines of JSON (JSONL) instead, or for both:

```yaml
capture:
  interfaces: []
  tables: [parquet, jsonl]   # Or only one of them. Without this line, [parquet].
```

JSONL is easy to read with any text tool. But it writes each octet of a message as two digits, so with much traffic it
takes many times the space, and most of the time that recording adds ([numbers](performance.md#recording-traffic)). `files` in
the manifest says which ones a run has. There is no run without any, because every recording has its events.

Both formats have the same rows, one for each event, in the order
in which things happened. Any tool for tables reads them, and the [web console](console.md) shows them. With
[DuckDB](https://duckdb.org), this shows what the nodes reported:

```sql
SELECT time_ns / 1e9 AS seconds, node, name, data
FROM 'runs/first/events.parquet' WHERE kind = 'reported' ORDER BY id;
```

| Column | Type | Holds |
|---|---|---|
| `id` | 64-bit number | The number of the event. Some numbers are missing. It rises, except that the `fault` and `limit` rows of a message can come right after the message and have higher numbers than the rows that follow |
| `cause` | 64-bit number | The `id` of the event that led to this one |
| `label` | 64-bit number | The `id` of the fault or misbehavior behind this event, see [Labels](#labels) |
| `time_ns` | 64-bit number | Virtual time in nanoseconds since the start |
| `node` | Text | The node that did it, or that it happened to |
| `kind` | Text | What happened, see below |
| `peer` | Text | The other node of a message |
| `timer` | 64-bit number | For a timer, the `id` of the event that set it |
| `expires_ns` | 64-bit number | When a timer that is set will expire, as `time_ns` |
| `interface` | Text | Where a message was sent, see below |
| `name` | Text | The name of the message, timer, report or measurement |
| `octets` | Octets, in JSONL as hexadecimal text | The message as it was sent |
| `data` | JSON | What there is to know apart from `octets` |

A value that does not apply is null in Parquet and absent in JSONL. Apart from [where phones are](#where-phones-are),
numbers have no sign. They can need all 64 bits, also in `data`, so do not read them as floating point.

| `kind` | Means | `cause` |
|---|---|---|
| `started` | The node started. `number` in `data` is what `data` in other rows calls it, except that the AMF has numbers of its own for phones. For a gNB, it can also have [its place](#where-phones-are) | None, or the `fault` that made it start again. For a phone that was [added later](control-api.md#calls), the `Changed` row |
| `sent` | It sent a message | What the node was handling |
| `received` | A message arrived. With [limits](#limits), `data` can say how long it waited | Its `sent` row, or the last `fault` or `limit` that did something to it |
| `lost` | A message or timer was for a node that does not exist | As if it had arrived |
| `timer_set`, `timer_cancelled` | It set or cancelled a timer | What the node was handling. None for what goes on by [habit](scenarios.md#habits) whatever happens: the end of a turn (`Turn`), what a phone begins when its data session opens or a step is over (`Begin`), and the next burst that a server sends by itself (`Push`) |
| `timer_expired` | A timer expired | Its `timer_set` row |
| `reported` | The node says that its state changed, or that something went wrong | What the node was handling |
| `fault` | A [fault](scenarios.md#faults) of the scenario struck a message of the node, or the node itself | The `sent` row of the message, or the `fault` that struck it before. None if it struck a node |
| `step` | A [step](scenarios.md#steps) of the scenario, or a part of one, begins, is undone or never begins, or one with `fault: false` struck a message or node | None if it struck nothing, or the `Changed` row that added it later. Otherwise as for `fault` |
| `limit` | Something in the network [got full](#limits), or dropped or gave back a message because of that, or packets were more than a rate | Depends on `name` |
| `measured` | An interval is over, and this is a [measurement](#measurements) of the node | The last event that changed the value. None if there was none |

Apart from what a node says when it starts, `octets` and `data` are only where a message is
sent or changed, a timer is set, a node reports, a fault strikes, a step begins or is undone, a limit is reached, or
something is measured. Follow
`cause` or `timer` to get them for the other rows.

The reports of the AMF call a phone by a number that the AMF gave it. In reports of a gNB, `phone`
is the number of the node, as in its `started` row.

If the network has several UPFs, the SMF reports `UpfChosen` for each data session, and once more each time that it
[has to choose again](scenarios.md#upfs-and-servers). `upf` in `data` is the number of the
node, `through` lists the other UPFs that packets [pass](scenarios.md#chains-of-upfs), from the gNB on, and is absent if
there are none, and `reason` is what left only this one after all the steps above it:

| `reason` of `UpfChosen` | Means |
|---|---|
| `OnlyOneInReach` | No other UPF has a way to the gNB of the phone, reaches a server and serves the slice |
| `OnlyOneWorking` | The SMF cannot use the others, for example because they do not answer |
| `OnlyOneWithAddresses` | The others have no address left for a phone |
| `OnlyOneNotFull` | The others, or UPFs on the way there, have too much to do, and [asked for fewer sessions](scenarios.md#functions-that-ask-others-to-hold-back) |
| `OnlyOneNotSpare` | The others have `weight: 0` |
| `Nearest` | It has fewer UPFs on the way to the gNB than the others, or as few and reaches fewer gNBs |
| `FewestSessions` | Counted with this one, it has the fewest open data sessions of the slice for its `weight`, or as few as others with a later name. Those that another UPF has because this one was [full](scenarios.md#functions-that-ask-others-to-hold-back) count for this one |

`NoUpf` says that there is none, so that the data session is refused:

| `reason` of `NoUpf` | Means |
|---|---|
| `OutOfReach` | No UPF has a way to the gNB of the phone, reaches a server and serves the slice |
| `NotWorking` | Some do, but the SMF cannot use any of them, for example because they do not answer |
| `NoAddresses` | Those that it can use have no address left for a phone |
| `Full` | Those that it can use, or UPFs on the way there, have too much to do, and [asked for fewer sessions](scenarios.md#functions-that-ask-others-to-hold-back) |

A phone that leaves and one that vanishes differ:

| In the tables | A phone that left | One that [vanished](scenarios.md#phones-that-vanish) |
|---|---|---|
| The phone reports | `Deregistered` | `Vanished`, and `CameBack` when it registers again |
| The gNB reports | `PhoneReleased` with the reason `Command`, because the AMF asked for it | `PhoneReleased` with the reason `PhoneSilent`, after five seconds |
| The AMF reports | `Deregistered` with `Wanted` or `SwitchedOff` | `Deregistered` with `Silent` when it gives the phone up, or `StillRegistered` if the phone is back before |

Without a `StillRegistered`, the network did not count the phone that is back as registered any more, or not yet. The phone reports `NotHeard` for what is sent to
it while it is away. On the radio, the message `Silence` is not a real one: it stands for the end of its signal.
If it comes from a gNB, that [is off](scenarios.md#gnbs-that-fail), and `Signal` says that phones hear it again.

`name` of a `step` is `Began`, `Undone`, `NeverBegan` or `CutShort`, or `NextRound` or `NextStage` for each later
[round](scenarios.md#steps-that-repeat) or [stage](scenarios.md#many-phones-in-one-step). `data` has the name of the step in
the scenario as `step`, and whether it is a `fault`. `node` is `timeline`, or the NSSF or PCF if something of theirs is undone, or the gNB if it is
about the limits of its cell.
For phones that [vanish](scenarios.md#phones-that-vanish) or have [other traffic](scenarios.md#other-traffic-during-a-run), each one has
an `Undone` of its own, when it comes back or goes on with what it had before.
What the step makes nodes do has the row of its part as its cause, so the rows with this cause also say who did it. A step that
is over at once, or only at the end of the run, has no row with `Undone`. Nor has one that ends while a
[newer change of the same slice](scenarios.md#slices-that-go-away) counts, or another one that takes the slice away in the
same places, because nothing goes back then. For a step with
`count`, that row comes at the end of its time, also if it struck all messages before.

`data` of `Began`, `NextRound` and `NextStage` also has these, if they apply:

| In `data` | Says |
|---|---|
| `members` | How many phones or nodes do this part of the step, also those whose turn comes only after the end of the run |
| `follows` | The step that it names in `after`, `with` or `each_after`. Only with `Began` |
| `event` | The `id` of the event for which it [waited](scenarios.md#waiting-for-something-to-happen) |
| `wait_ns`, `for_ns` | The `wait` and `for` that the seed chose from a range |
| `round`, `stage` | Which one this is, from 2 on |

`NeverBegan` comes when a step gives up, or at the end of the run. Its `data` says with `optional` whether that is fine,
and with `missing` what was missing: an `event`, with how often it had to happen (`nth`) and how often it did (`seen`), a
`step` that never began, or `time`, because the run ended before the step could begin.

`CutShort` comes at the end of the run, for a step that not everybody has done by then. Its `data` has `optional` too, and with `left` how many times somebody would still have done the step.

A `reported` row of the `timeline` named `Changed` says what somebody [added to a live run](control-api.md#calls): `data` has
the names of the new `phones`, `groups` and `steps`.

`data` of a `fault` row has the name of the step as `fault`. A step with
[`fault: false`](scenarios.md#faults) makes the same rows, but of the kind `step`. `name` is what it did:

| `name` | Means |
|---|---|
| `Dropped` | The message never arrives |
| `Delayed` | It arrives later, by `by_ns` in `data` |
| `Changed` | It arrives as in `octets` of this row. These are all zeros if it is an N2 or Xn message that cannot be read any more, because nobody can tell where a key is |
| `Duplicated` | A copy arrives too, `after_ns` later. This row is the cause of the copy only |
| `Restarted` | The node lost its state and starts again |
| `Failed` | The gNB [is off](scenarios.md#gnbs-that-fail) from now on. It is the cause of what the phones and the core make of it |
| `Started` | The gNB was off, and starts again without its state |
| `Weakened` | The gNB [sends weaker](scenarios.md#gnbs-that-get-weaker), or as strong as usual again. In `data`, `by` is how much weaker than usual in hundredths of dB, and `over_ns` how long it takes to get there |
| `Disconnected` | The node and `peer` lost their association. Both get an `N2Lost`, which is no real message, except an AMF that restarts at that moment, and a gNB that is off. If `node` is the AMF, only it gets one: the gNB had failed, and is on again without a link |
| `LostUnderWay` | A message to `peer` was lost with the association, or it had not left a node that restarted or failed: it still waited in the cell of that gNB, in that core function, or before a link with a [rate](scenarios.md#limits-of-the-network) that a fault or a lack of room kept it from. Or it reached a gNB that is off. `request` in `data` is the row that would have caused its arrival, and `cause` is the `Disconnected`, `Restarted` or `Failed` row |

| `interface` | Between | Content |
|---|---|---|
| `n1` | Phone and gNB, for the AMF | The NAS message in `octets`. One that its header calls encrypted has no `name`, also with `nea0`, and neither has one that cannot be read |
| `radio` | Phone and gNB | Everything else on the radio, which is not encoded. User packets are in `octets` |
| `n2`, `n3`, `n4`, `n9`, `xn` | As in the [captures](#capture) | The NGAP, GTP-U, PFCP or XnAP message in `octets`. On `xn` there is also GTP-U. It has no `name` if it cannot be read |
| `n6` | UPF and data network | The IP packet in `octets` |
| `namf`, `nausf`, `neir`, `nnsacf`, `nnssf`, `npcf`, `nsmf`, `nudm` | Core functions, by the service that they use | The request or response in `data`, because it is not encoded. Octets in it are lists of numbers. `overload` in a response [asks for fewer requests](scenarios.md#functions-that-ask-others-to-hold-back): `reduction` percent less, for the time `validity` |
| `command` | The timeline and a phone, the AMF, an SMF, the NSSF or the PCF | What a [step](scenarios.md#steps) makes it do |
| `command`, named `Overloaded` | A core function and itself | It [has too much to do](scenarios.md#limits), or that is over. No real message: its cause is the row [`Full` or `Free`](#limits) |
| `command`, named `AddNeighbor` | The timeline and a gNB | Phones that were [added to a live run](control-api.md#calls) can go from it to gNB `gnb` |

A packet with `stands_for` in `data` is an example for that many packets. If it has `before` in there, it is a part of
a burst, and so many packets of that went before.

The tables hold no keys: they are zeros, as in the captures. They do hold the permanent
identities (SUPI) of simulated phones in the clear. `run` replaces those of phones outside and records zeros
for their packets, unless its configuration says otherwise. [What a recording says about
people](run.md#what-a-recording-says-about-people) lists what it still reveals.

`schema` in the manifest, and `rusty_core.schema` in the metadata of the Parquet file,
change when a column does, or what it means. The values of `name` and the fields in `data`
follow the program and can change with every version until 1.0.

### Traffic that changes

If a step gives phones [other traffic](scenarios.md#other-traffic-during-a-run), each one reports `TrafficChanged` at that
moment, and again when it goes on with what it had before. `streams` in `data` has the names of what it has from then on,
and nothing if it has none. Its cause is the command, whose cause is the row of the step. This lists who had what
from when on:

```sql
SELECT time_ns / 1e9 AS second, node, data->>'streams' AS streams
FROM 'events.parquet' WHERE kind = 'reported' AND name = 'TrafficChanged' ORDER BY id;
```

What the phone draws once for the traffic of a step is not in the table [`phones`](#phones), unless the step chooses a
`behavior`.

### What phones do by themselves

A phone with [habits](scenarios.md#habits) reports `Behaves` when it begins something else, and when it opens its data
session. `behavior` in `data` is the name of it, and `part` the part of its day. `part` is absent if a step chose the
behavior, or if the phone has just one and no `habits`. While a step gives it other `traffic`, it reports nothing, but
says it again after the step. A phone that has lost its session or is off does nothing, whatever it last reported.

What a phone does by habit has no fault label, unless it [misbehaves](scenarios.md#attacks-as-a-habit). Each attack then has a
`Behaves` row and right after it a `Misbehaves` row, whose `id` is the [label](#labels) of all that follows from the attack. When
it is over, the phone registers again, and that has no label any more. The cause of `Behaves` is the row of the timer `Turn` or `Begin`, which
has no cause itself. So this is also true if a fault delays the data session of a phone, or if the step that hid the habits is a fault. Only
what a fault does to a message has its label: that it comes late, for example, and a burst of a server that was overdue because its order came
late. This counts how often phones began each behavior, by the hour of the run:

```sql
SELECT time_ns // 3600000000000 AS hour, data->>'behavior' AS behavior, count(*) AS times
FROM 'events.parquet' WHERE kind = 'reported' AND name = 'Behaves' GROUP BY ALL ORDER BY ALL;
```

### Phones

A recording of a simulation has a second table, with one row for each phone, in the same formats as the events. First come
the phones that the scenario lists, then those of each group by their numbers.

| Column | Type | Holds |
|---|---|---|
| `phone` | Text | What the phone is called, as `node` in the events |
| `supi` | Text | Its permanent identity |
| `group` | Text | Its group, if it is in one |
| `profile` | Text | Its [profile](scenarios.md#profiles), if it has one |
| `preset` | Text | The [preset](presets.md) on which its profile builds, such as `simple_phone/1`, if there is one |
| `values` | JSON | What the seed decided for this phone once and for the whole run, by the key in the scenario. That is whether it sends `real_packets`, if just a share of its group does; the name of its [`contract`](scenarios.md#contracts), if it has one; its `first_renewal` in nanoseconds since the start, if the contract says `random`; its `position` if it stays at one place, in centimeters to the east (`x`) and north (`y`); and the numbers of its [traffic](scenarios.md#traffic) and its [habits](scenarios.md#habits) that it drew once, by the way to each, such as `traffic/video/downlink/rate`, `behaviors/rest/lasts` or `early_or_late`, which is negative for a phone that is early: times in nanoseconds, sizes in octets, rates in bits per second |

This counts the messages that phones of each profile sent:

```sql
SELECT profile, count(*) AS messages
FROM 'runs/first/events.parquet' JOIN 'runs/first/phones.parquet' ON node = phone
WHERE kind = 'sent' GROUP BY profile;
```

Phones that were [added to a live run](control-api.md#calls) come at the end: again those with a name of their own, then
those of each group. Phones that have left are still in it. `rusty_core.schema` in the metadata of
the Parquet file is the version of its columns, always 1 for now.

### Limits

Cells, links and core functions can do only so much, if a scenario [sets limits](scenarios.md#limits-of-the-network). Then messages wait for each
other, and rows of the kind `limit` say what happens because of that. `limit` in `data` says which one it is:

- **In a cell:** `Downlink` to the phones, `Uplink` from them, or `Phones`, the number of phones that can be connected.
  `node` is the gNB.
- **On a link:** `N2`, `N3`, `N4`, `N6`, `N9` or `Xn`. Each direction is a limit of its own: `node` is the sender, and `peer`
  the receiver.
- **In a core function:** `Function` for its messages, or `UserPlane` for the user packets in a UPF. `node` is the
  function. In a `Dropped` row, `peer` is who sent the message.

| `name` | Means | `cause` |
|---|---|---|
| `Dropped` | A message found no room in the queue of its phone, of the link or of the function, or only a part of its packets did. `amount` is what is lost, and `rest` what goes on, if any | What happened to the message before, such as its `sent` row |
| `SentAgain` | Signaling found no room on N2 or Xn. As SCTP does, the node sends it again at `at_ns`, after 1 s, then 2 s, 4 s and so on, up to 60 s. Later signaling on this link waits for it, and goes on afterwards as soon as there is room | The same |
| `Returned` | A message was not sent completely when the phone left the cell, and goes back to its sender with `NotSent`. `amount` has its user packets | The same |
| `Refused` | A gNB had no room for a phone that wanted to connect or to come from another gNB, or that should use this gNB as its second one. What the gNB answers comes right after this row | The message that asked for it |
| `Full` | Something was dropped, or has waited for too long, or a phone was turned away | None |
| `Free` | That is over: nothing waits any more, or a phone can connect again | None |

While steps with [`change_limits`](scenarios.md#limits-that-change) hold for the limit, `steps` in `data` has their
names. If one of them is a fault, the rows `Dropped`, `SentAgain`, `Refused`, `Full` and `Free` have its [label](#labels).

[Measurements](#measurements) say how busy each limit was and how long its queue.

There is no row for each message that waits. Instead, `data` in the row where it arrives has `waited`: for how many
nanoseconds, for each limit. That is the time that it lost to others, and not what it takes alone. `steps` names the steps that held for these
limits. This alone gives no label.

A burst that stands for many packets can arrive in parts. Each has a `received` row of its own with the same `cause`,
and says in `stands_for` how many packets it is and how many of the burst came `before`. `over_ns` is how long it took
at its last limit, because its packets went one after the other. The part arrives with the last of them.

Rows with `SessionRate`, `PhoneRate`, `SliceRate` or `FlowRate` as `limit` say that packets were more than a
[rate](scenarios.md#rates-that-are-kept) of a data session, of all those of a phone together, of those in one slice, or
of a [flow of its own](scenarios.md#flows-of-their-own). Those with `IncludedData` say that the phone has used up the
[data](scenarios.md#included-data) of its contract, which stops it then. They are always `Dropped`, and nothing waits. `node` is the
phone, gNB or UPF that dropped them. At a gNB, `peer` is the phone. There `SessionRate` means the rates of all its data
sessions together. The gNB counts for itself, so it can drop what the phone and the UPF let through, such as after a
[change of flows](scenarios.md#flows-of-their-own), or copies that a fault made. A UPF also has rows `Dropped` of the kind `reported`, for packets that it dropped for another reason. In `data`:

- `way` is `Uplink` if they came from the phone, and `Downlink` if they were for it.
- `amount` is what was lost. What fits of a burst goes on, with a `sent` row of its own.
- `slice` is that of their data session, and `session` how `node` numbers it, as in its other rows.
- `flow` is the name of the flow, and `qfi` its number in the data session, for `FlowRate`.
- `steps` has the step with [`change_policy`](scenarios.md#policies-that-change) that sets this rate for the slice and
  direction now, which is the newest if several do. If it is a fault, the row has its [label](#labels). Without any, it is a usual rate, that of the contract, or `IncludedData`.

A gNB reports `PhoneRejected` for each phone that it turns away. If it has no room, or the AMF has too much to do, `wait`
says how many seconds the phone has to wait. `AmfOverloaded` says that [the AMF asked it](scenarios.md#phones-that-the-core-turns-away)
to turn phones away, and `reduction` how many percent of them. `AmfRecovered` says that all can come again.

A phone can drop a connection and connect to the same gNB again while something from the old connection is still on its
way. So the first message of the new one has a number, `attempt` in `data`, and the gNB first answers `Heard` with it on
`radio`. The phone ignores whatever arrives before that.

### Phones that rest

A phone can [rest](scenarios.md#quiet-phones) while the core takes it for connected:

| What happens | The phone reports | The gNB reports |
|---|---|---|
| It is quiet, and rests | `Rests` | `PhoneRests` |
| Something comes for it | | `RestingPhoneCalled`, for each call |
| It comes back. `cause` says why: `Called`, `Signaling` or `Data`, or `Update` if it wanted to say that it is still there but cannot go on resting. `from` has the gNB where it rested if that is another one | `Resumed` | `PhoneResumed` |
| It comes to another gNB, which asks the last one about it | | `RestingPhoneWanted`, and the last gNB `RestingPhoneGone` if it gives the phone away. The path of its packets is switched as in a [handover](#where-phones-are) |
| It says that it is still there | | `PhoneStillRests` |
| The gNB cannot take it back: it cannot ask the last one, has no room, or somebody forgot the phone. Then it connects anew | `NotResumed` | `PhoneNotResumed` |
| It does not come | | `PhoneReleased` with the reason `NotReached` |
| It sends something without asking, more than 60 ms after its gNB let it rest. It has not heard that, because a message got lost or the cell has a long delay | | `PhoneReleased` with the reason `MissedRest` |

With `report_rests`, the AMF also reports `Rests` and `RestsNoMore`. A packet for a phone that rests is dropped with the
reason `Resting` if too many wait already, and with `NotReached` if the phone does not come.

### Where phones are

A phone that has a place or [moves](scenarios.md#movement) reports `Measured` at regular times, from when it
registers on. `data` has:

| Field | Says |
|---|---|
| `position` | Where it is: centimeters to the east (`x`) and north (`y`) |
| `gnb` | The number of its gNB, as in the `started` row of that node, whether it has a connection or not |
| `rsrp` | How strong it receives this gNB, in hundredths of dBm (TS 38.215 §5.1.1) |
| `sinr` | How much stronger that is than the noise and all other gNBs on its [channel](scenarios.md#two-gnbs-at-once), in hundredths of dB (TS 38.215 §5.1.5) |
| `second` | `gnb`, `rsrp` and `sinr` of its second gNB. Absent if it uses only one |

If a step tells a phone to [move](scenarios.md#moving-phones-during-a-run), it reports `Moves`, and `data` has the positions
`from`, where it is, and `to`, where it goes first. In a handover that a step ordered, the cause in the request between the gNBs or to the AMF is
`OmIntervention`: operation and maintenance want it (TS 38.413 §9.3.1.2, TS 38.423 §9.2.3.2).

If the scenario has the section [`radio`](scenarios.md#movement), `data` in the `started` row of each gNB has its `antenna`:

| Field | Says |
|---|---|
| `position` | Where it is, as above |
| `height` | Its height above the ground, in meters |
| `coverage` | Up to which `distance` on the ground, in centimeters, the average `rsrp` is at least -70 dBm, -80 dBm and so on down to -120 dBm. Levels that it does not reach anywhere are left out |

The average is that of the [radio model](scenarios.md#movement), over all obstacles that there could be. What a phone receives in the run
depends on the obstacles of its seed.

These numbers have signs. For example, this shows the way of a phone with
[DuckDB](https://duckdb.org):

```sql
SELECT time_ns / 1e9 AS seconds, (data->>'$.position.x')::INT / 100 AS east,
       (data->>'$.position.y')::INT / 100 AS north, (data->>'$.rsrp')::INT / 100 AS dbm
FROM 'runs/first/events.parquet' WHERE node = 'walkers-1' AND name = 'Measured' ORDER BY id;
```

### Labels

If a scenario has [faults](scenarios.md#faults) or
[phones that misbehave](scenarios.md#misbehaving-phones), `label` says which events come from
them. It leads to a row of one of these kinds:

- a `fault` row, with the name of the step in `data`
- the row in which a phone reports that it `Misbehaves`, with how it does in `data`
- a `step` row, with the name of the step in `data`, if another step is a fault, such as a `withdraw_slice`,
  `change_policy` or `change_limits` with `fault: true`, or if a fault is undone

A step with `fault: false` gets no labels.

Labels come from causes. The only exception are the rows `Dropped`, `SentAgain`, `Refused`, `Full` and `Free` of a
[limit](#limits) or rate that a step with `fault: true` changes: until it is undone, they lead to the `step`
row in which it began, or the newest of several. For a rate, only the step that sets it now counts. The label of any other row is, in this order:

1. its `cause`, if that is a `fault` row, or a `step` row of the third kind above
2. a `Misbehaves` row before it with the same `cause`, because a phone reports this first and then
   does it, all while it handles one input. A `Refused` row before it that has the label of a step counts the same way:
   then this row has the same label
3. the label of its `cause`

So everything that follows from a fault or a misbehavior has its label, until another one comes
in between. The row that a label leads to can have a label too, for example if a fault delays a
message of a phone that misbehaves. Follow it to find all of them.

A [measurement](#measurements) has no label, because it is about more than the event that is its
cause.

A label also marks what would have followed without it, such as
the answer to a message that was only late. It misses what has no such trail:

- **What did not happen.** If a message is dropped, its receiver does nothing. The sender may try
  again when a timer expires, but it was the sending that set this timer, and not the fault.
- **What a node remembers.** After a restart, an AMF does not know a phone that sends it a
  message. It refuses the phone because of that message.
- **What phones hear.** If a gNB [gets weaker](scenarios.md#gnbs-that-get-weaker), phones leave it because of what they
  measure, and that has no trail to the `Weakened` row. That row says when and how much.

To find these too, compare with a run of the same scenario and seed without the fault.

## Measurements

The nodes are measured as 3GPP defines it for real networks, in TS 28.552. The run is cut into
intervals of [`measure_every`](scenarios.md) in `capture`, 1 second if the scenario does not say it.
At the end of each, the [table](#events) gets a row for each measurement:

| Column | Holds |
|---|---|
| `kind` | `measured` |
| `time_ns` | The end of the interval |
| `node`, `name` | What is measured, see below |
| `cause` | The last event that changed the value. For a maximum, the one that reached it |
| `data` | `value`, the length of the interval as `interval_ns`, and for some `slice`, `cause` or `limit` |

The Parquet file is much faster to read for this than a JSONL file. This gives the registered phones
over time:

```sql
SELECT time_ns / 1e9 AS seconds, (data->>'value')::UBIGINT AS phones
FROM 'runs/first/events.parquet' WHERE name = 'RM.RegisteredSubNbrMean' ORDER BY time_ns;
```

| `name` | Clause | Counts |
|---|---|---|
| `RM.RegisteredSubNbrMean`, `RM.RegisteredSubNbrMax` | §5.2.1.1, §5.2.1.2 | Phones that are registered in the AMF, connected or not |
| `RM.RegInitReq` | §5.2.2.1 | Requests for an initial registration that the AMF got |
| `RM.RegInitSucc` | §5.2.2.2 | Those that it accepted |
| `RM.RegTimeMean.InitialReg`, `RM.RegTimeMax.InitialReg` | §5.2.2.9, §5.2.2.10 | Milliseconds from the request to the acceptance |
| `SM.SessionNbrMean`, `SM.SessionNbrMax` | §5.3.1.1, §5.3.1.2 | Data sessions that are open in the SMF, by `slice` |
| `SM.PduSessionCreationReq` | §5.3.1.3 | Data sessions that the AMF asked the SMF for, by `slice` |
| `SM.PduSessionCreationSucc` | §5.3.1.4 | Those that the SMF agreed to create, by `slice` |
| `SM.PduSessionCreationFail` | §5.3.1.5 | Those that it refused to create, by `cause` |
| `SM.PduSessionTimeMean`, `SM.PduSessionTimeMax` | §5.3.1.11, §5.3.1.12 | Milliseconds from the request of the AMF until the SMF hears that the gNB is ready, by `slice` |
| `GTP.InDataPktN3UPF`, `GTP.InDataOctN3UPF` | §5.4.1.1, §5.4.1.3 | User packets that each UPF got from gNBs, and their octets with the GTP-U header |
| `GTP.OutDataPktN3UPF`, `GTP.OutDataOctN3UPF` | §5.4.1.2, §5.4.1.4 | The same from each UPF to gNBs |
| `GTP.InDataPktPacketLossN3UPF` | §5.4.1.7 | User packets that gNBs sent to each UPF and that were lost on N3 |
| `GTP.OutDataPktPacketLossN3UPF` | §5.4.1.8 | The same from each UPF to gNBs. `GTP.OutDataPktN3UPF` has them too |
| `GTP.DelayDlPsaUpfUeMean` | §5.4.9.1.1 | How long user packets were under way from this UPF to phones, on average, in tenths of a millisecond, by `slice` |
| `GTP.DelayUlPsaUpfUeMean` | §5.4.9.2.1 | The same from phones to this UPF |
| `GTP.InDataPktPacketLossN3gNB` | §5.1.1.34 | User packets that UPFs sent to this gNB and that were lost on N3 |
| `RRC.ConnMean`, `RRC.ConnMax` | §5.1.1.4.1, §5.1.1.4.2 | Phones that are connected to this gNB. Those that [rest](#phones-that-rest) are not |
| `RRC.ConnEstabFailCause.NetworkReject` | §5.1.1.15.3 | Phones that this gNB turned away, for example because it [has no room](#limits) |
| `SM.PDUSessionSetupFail` | §5.1.1.5.3 | Data sessions that this gNB could not serve, by `cause` |
| `GTP.InDataPktN9PsaUpf`, `GTP.InDataOctN9PsaUpf` | §5.4.4.2.1, §5.4.4.2.3 | User packets that each UPF got from other UPFs as the anchor of the data session, and their octets with the GTP-U header |
| `GTP.OutDataPktN9PsaUpf`, `GTP.OutDataOctN9PsaUpf` | §5.4.4.2.2, §5.4.4.2.4 | The same from each anchor to other UPFs |
| `GTP.RttDelayN9PsaUpfMean`, `GTP.RttDelayN9IUpfMean` | §5.4.4.1 | Microseconds that a question to another UPF and its answer took, for paths on which this one is the anchor, or not |
| `RRU.PrbTotDl`, `RRU.PrbTotUl` | §5.1.1.2.1, §5.1.1.2.2 | How much of its cell this gNB used, to phones and from them, in percent. Only if the cell has a [limit](scenarios.md#limits-of-the-network) in this direction |
| `DRB.AirIfDelayDl` | §5.1.1.1.1 | How long it took until a user packet was sent to its phone, on average, in tenths of a millisecond. Only if the cell has a limit in this direction |
| `MM.HoPrepInterReq` | §5.1.1.6.1.1 | [Handovers](scenarios.md#movement) that this gNB asked for, over Xn or N2 |
| `MM.HoPrepInterSucc` | §5.1.1.6.1.2 | Those that the other gNB agreed to |
| `MM.HoPrepInterFail` | §5.1.1.6.1.3 | Those that were refused or given up before the phone left, by `cause` |
| `MM.HoResAlloInterReq` | §5.1.1.6.1.4 | Handovers to this gNB that another one asked for |
| `MM.HoResAlloInterSucc` | §5.1.1.6.1.5 | Those that this gNB agreed to |
| `MM.HoResAlloInterFail` | §5.1.1.6.1.6 | Those that it refused, by `cause` |
| `MM.HoExeInterReq` | §5.1.1.6.1.7 | Phones that this gNB told to go to another one |
| `MM.HoExeInterSucc` | §5.1.1.6.1.8 | Those that arrived there, as the other gNB or the AMF said |
| `MM.HoExeInterFail` | §5.1.1.6.1.9 | Those whose connection ended here for another reason, by `cause` |
| `MM.HoExeInterReq.TimeMean`, `MM.HoExeInterReq.TimeMax` | §5.1.1.6.1.10, §5.1.1.6.1.11 | Milliseconds from telling the phone to go until this gNB may forget it. After a handover through the AMF, that is a second after the phone arrived, so that no packet gets lost |

TS 28.552 has nothing for queues, so these names are our own. Every cell, link and function has them that has a
[limit](scenarios.md#limits-of-the-network) for which something can wait, so not for a `delay` alone, a `time` with
`at_once: none`, or the number of `phones` in a cell, which `RRC.ConnMax` and `NetworkReject` are about. `limit` in
`data` says which one it is, with the names of [these rows](#limits), and on a link, `peer` is the receiver:

| `name` | Counts |
|---|---|
| `Limit.Use` | How much of what the link or function can do it did, in percent. For a function, that is how many messages it handled at once. With [`scale`](scenarios.md#limits-of-the-network), those of the phones that are not in the run count too. A cell has `RRU.PrbTotDl` and `RRU.PrbTotUl` instead |
| `Limit.QueueMean`, `Limit.QueueMax` | Octets that were there and not completely through, with those that were being sent. In a function, messages that waited |
| `Limit.WaitMean`, `Limit.WaitMax` | Microseconds that a packet or message lost to others, without what it takes alone. In a cell, only user packets count |
| `Limit.Dropped` | Packets or messages that found no room and were lost. Signaling on N2 and Xn never is, it has rows [`SentAgain`](#limits) |

What happens at the end of an interval still belongs to it, and not to the next one. What happens at
the start of the run belongs to the first. The last interval ends with the run and can be shorter.

A time has no row if nothing was timed in the interval, and a failure has none before the first with
its cause. The rows about handovers of a gNB begin with its first one, and so do those about phones that it turned away
and about packets that it lost. Those about the limit of a link or function begin with its first message, and those
about any limit end with it, or when nothing is left that waited. Only a UPF that `upfs` connects to another one has rows
about N9. Everything else has a row for each interval, also if it is 0.

What differs from TS 28.552, or is easy to misread:

- **Means of numbers are exact.** The document takes samples. Here each number counts for as long
  as it stood, and then the mean is rounded.
- **Times are virtual.** Nodes and messages take no time unless a [fault](scenarios.md#faults) or a [limit](#limits)
  delays them, so times are often 0.
- **Not everything is split.** What the AMF, the UPF and gNBs do is not split by slice, except the delay between UPF and
  phones. Handovers are not split by the other gNB, and requests for sessions are not split by their type, because all of
  them are initial ones. A slice is in `data` and not at the end of the name.
- **A session can fail after it was created.** The SMF agrees before the UPF and the gNB are
  ready. If they fail, no measurement counts that as a failure, but the session is never open.
- **Every failed handover counts.** The document only counts a failed preparation when a message says
  so, and a failed execution in four cases. Here they also count if a gNB gives up by itself, or the
  connection of the phone ends meanwhile. If nobody said why, `cause` is absent. A gNB that restarts
  forgets the phones that it was sending away.
- **All reasons of a failed handover are in `cause`.** For an execution, the document has names
  instead, such as `MM.HoExeInterFail.HoExeSupTimer`. The next table compares them.
- **A copy of a request can count too.** If a fault repeats a request for a handover, the new gNB
  counts it twice if it came through the AMF. Over Xn, the gNB drops the copy without an answer, and
  it counts once. A request that comes after its own cancellation is dropped there too, and does not
  count at the new gNB. A copy of a request for a data session counts as a request, but the SMF
  answers only the first one.
- **Lost packets are counted where they get lost**, by a full link or a [fault](scenarios.md#faults), or because
  their gNB is [off](scenarios.md#gnbs-that-fail). A packet that a fault made unreadable is lost too. The document counts missing numbers in the headers, which our packets
  don't have. Each packet that was sent counts once at most. If a fault makes a copy of it, what happens to the copy does
  not count. What comes to a UPF that has no room for it, or that restarts before it is its turn, is not lost on N3.
- **A data session for a phone that is already gone** fails without a `SM.PDUSessionSetupFail`, though the document counts
  it.
- **The use of a cell** is the time in which it sent something, because phones take turns here. A weak signal needs more
  time for the same packet, as it needs more resource blocks in a real cell.
- **The delay on the radio** counts from when the gNB has the packet until all of it is sent. So it has the time in the
  queue, but not the `delay` of the cell. Lost packets do not count. There is no `DRB.AirIfDelayUl`, because that
  only begins when the gNB lets the phone send. `Limit.WaitMean` for `Uplink` has the time that packets waited in phones.
- **The delay between UPF and phone** has everything on the way: links, queues, the radio and forwarding after a handover,
  and [other UPFs](scenarios.md#chains-of-upfs) with what packets wait there, because only the UPF at the data network measures it,
  but not what a packet for a phone waits in the UPF before that sends it. Each packet that arrives counts, in the interval in
  which it does, while the document takes samples. The simulator knows when each left, so no gNB has to say it. The document has a real number, and this is a
  whole one. Packets that the UPF then drops, because it does not know the session any more, count too. An interval without packets has no row.
  In [real time](run.md) there are none, because real packets do not say when they left.
- **Bursts** that [stand for many](scenarios.md#traffic) packets go through a limit in parts of 10 ms at most. For the
  times, each packet of them counts as if it had come and gone in its turn, but a queue holds a part until all of it is through.
  A part goes on to the next limit only with its last packet. So a cell behind a slower link shows a wait of up to 10 ms for
  them that real packets would not have. And answers to several phones start further apart, so with limits in both directions
  of a cell their average delay can be shorter. `real_packets: "100%"` avoids both.
- **A limit that begins or ends** within an interval counts as if it had nothing to do in the rest of it.
- **A phone that a gNB sends to another one** is no longer connected to it from that moment on.
- **Only refusals of new connections count** as `NetworkReject`. The other two causes of the document never happen here:
  phones always answer, and nothing else fails.
- **All user packets on N3 count**, also those that the UPF then drops. On N9, those that a UPF drops
  count if it reaches a server, because it does not know then whether it is the anchor of the data session. One that
  [stands for many](scenarios.md#traffic) counts as all of them.
- **`GTP.RttDelayN9IUpfMean` is the time to the next UPF**, which can be one in the middle. The document means the time to
  the anchor.
- **Paths between UPFs are not split** by their quality class, slice or other end, and there is no distribution of the
  delays. Every minute, each UPF asks once for each path in use, so many intervals have no row.
- **A function that restarts** has nothing registered or open any more. What it counted in the
  interval so far stays.

The `cause` of a handover that failed is one of these:

| `cause` | Means | Name for an execution in §5.1.1.6.1.9 |
| --- | --- | --- |
| `{"N2": …}`, `{"Xn": …}` | What the message said that refused it or gave it up. A gNB that gives up by itself has a cause of this kind too | |
| `{"Command": …}` | The AMF ended the connection, and said why | `UeCtxtRelCmd.cause` |
| `"HandoverExpired"` | Nobody said in time that the phone arrived | `HoExeSupTimer` |
| `"Reconnected"` | The phone connected to the old gNB again | `RrcReestabReq` is the closest one |
| `"AmfLost"`, `"Reset"`, `"Mismatch"`, `"PhoneLost"` | The connection ended for a reason that has nothing to do with the handover | None |

In `metrics.txt` the same cause is text, such as `Xn(RadioNetwork(TxnRelocPrepExpiry))` for
`{"Xn":{"RadioNetwork":"TxnRelocPrepExpiry"}}`. There is no `RetrUeCtxtReq`, because a
simulated phone that connects anew to another gNB does not ask for its old connection.

### Prometheus

`metrics.txt` has the same values in the [OpenMetrics](https://prometheus.io/docs/specs/om/open_metrics_spec/)
format. The time is virtual and starts at 0, which Prometheus shows as 1 January 1970. This copies them
into the database of a Prometheus and starts it:

```sh
promtool tsdb create-blocks-from openmetrics runs/first/metrics.txt runs/prometheus
echo 'global: {}' >runs/prometheus.yml
prometheus --config.file=runs/prometheus.yml --storage.tsdb.path=runs/prometheus
```

A name is made of `fivegs`, what is measured, and the name of the measurement in lower case, such as
`fivegs_amffunction_rm_reginitreq_total`. [Open5GS](https://open5gs.org) does it the same way.
A counter goes on over the whole recording, so ask for the `rate` or `increase` of it. Labels are `node`, and
`snssai` for the slice, `cause`, or `limit` and `peer`. Our own names begin with `rusty_core`, such as
`rusty_core_limit_use`.

A core in real time also [answers Prometheus while it runs](run.md#prometheus).

The format wants all values of a measurement together, so the program keeps them in memory until the
run ends. That is nothing with an interval of 1 second. With one of 1 ms, it takes about 1 MiB for
every 4 seconds of the run.

## Capture

Open a `.pcapng` file with Wireshark. We check it with version 4.2. A simulation has no network,
so some of what it shows is made up:

- **Time** is virtual and starts at 0, which Wireshark shows as 1 January 1970.
- **Packets** have correct checksums, and there is one for each message. On N1 there is no packet
  around the message, only a header that tells Wireshark what it is. On N2 and Xn they are
  SCTP over IPv6, without a handshake or acknowledgements, as if the capture began
  later. On N3, N4 and N9 and in `xn-u.pcapng` they are UDP over IPv4.
- **Addresses** on N1, N2 and Xn come from the range for documentation. On N3, N4 and N9 and in
  `xn-u.pcapng` they are [those that the nodes use](scenarios.md#run). The file has the name of each.
- **A comment** such as "stands for 100 packets with 135800 octets" marks a packet on N3 or N9 or in
  `xn-u.pcapng` that is sent in place of others, see [`real_packets`](scenarios.md#traffic).
- **The packet identifier** is the number of the event in which the message was sent.

`n1.pcapng` has each message as it is sent on the radio, between the phone and its gNB. The gNB passes
it on inside a message on N2, so usually the same one is also in `n2.pcapng`. The two differ if a message
gets lost or changed on the way.

Every message is recorded once, when it is sent, even if nobody gets it. So
[faults](scenarios.md#faults) do not show in a capture: a changed message is there as it was
before, and a copy is missing. The [event tables](#events) have both.

K_gNB, the key that the AMF gives a gNB, and the one that a gNB gives another are always replaced by zeros. If a message
cannot be decoded, nobody can say where it holds a key, so all of it is zeros. N3, N4 and N9
carry no keys.

## Encrypted messages

With `ciphering: nea2`, the default, most messages of a phone are encrypted, and
Wireshark cannot decrypt them, not even with keys. There are three ways to read them:

- Set `decrypted_n1: true`, and open `n1-decrypted.pcapng`. This needs no keys, and the file has none.
- Run the scenario with `ciphering: nea0`, and turn on "Try to detect and decode
  5G-EA0 ciphered messages" in Wireshark.
- Set `export_keys: true`, and decrypt them in a program of your own with `keys.json`.

`n1-decrypted.pcapng` is not what was sent. It has each message of `n1.pcapng`, with the same time and
the same packet identifier. If a message or a part of it was encrypted, the copy has it without encryption
and without its security header, and a comment starts with "decrypted". The header is also left out if its
type says that the message is encrypted but it is not, which is always so with `nea0`, or if the type does
not fit a protected message at all. In each case, the comment has the type of the header and the sequence
number. All other messages that can be read are the same octets, without a comment.

A message that no key of the phone fits stays as it was sent, and has a comment that says so. Misbehaving
phones send such messages, and faults that change messages on N2 make them. The code in a message does not
protect the type of its header. If a fault changed only that, the copy shows the message anyway, although its
receiver may refuse it.

The concealed identity of a phone stays concealed.

`keys.json` has K and OPc of each phone in `phones`, or in `added_phones` if somebody
[added it during the run](#runs-that-somebody-changed), and one entry in `authentications` for each
challenge. Its `rand` is the RAND of an Authentication Request in the capture, which with EAP-AKA' is inside of an EAP packet. After
that request, `k_nas_enc` decrypts the messages of the phone with 128-NEA2 and
`k_nas_int` checks them with 128-NIA2 (TS 33.501 Annex D). Values are hexadecimal.

If the phones conceal their permanent identity, `home_network_key` has the private key that
reveals it, and the `profile` of TS 33.501 §C.3.4 that it is for.

These are test keys from the seed of the scenario. Who has `scenario.yaml` can
compute them, with or without `keys.json`.
