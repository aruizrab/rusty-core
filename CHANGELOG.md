# Changelog

Notable changes to this project, in the format of
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). Entries that fix a
vulnerability name its CVE or advisory. [Releasing](docs/releasing.md#version-and-changelog)
says how a new section is made.

## [Unreleased]

One line gives a network [ready-made limits](docs/presets.md#ready-made-limits): those of a stadium, of a normal day, or of a core on a
small computer. A short fault no longer leaves its [label](docs/datasets.md#labels) on ordinary traffic until the end of the run. And the core
waits longer for a busy UPF before it [takes it for dead](docs/scenarios.md#functions-that-ask-others-to-hold-back), so more data
sessions stay open in most cases.

**If you used 0.11.0:**

- **If you train on `label`, make datasets with faults or misbehaving phones again.** After a short fault, ordinary traffic and other things that
  go on by the clock could keep its label until the end of the run, in 0.11.0 and every version before.
  Only the column `label` was wrong. This lists the recordings in `runs`, also those of `batch`, that can be concerned:

  ```sql
  SELECT DISTINCT filename FROM read_parquet('runs/**/events.parquet', filename = true)
  WHERE label IS NOT NULL AND (name = 'TrafficChanged' OR kind = 'timer_set' AND name IN ('Burst', 'Push', 'Count',
    'Inactivity', 'Heartbeat', 'Measurement', 'PeriodicUpdate', 'RestUpdate', 'Renew', 'Rest', 'Period', 'Silence', 'UsageTime'));
  ```

- **Files with `time` or `times` for a UPF, an SMF or an AMF,** or a slow link for `n4` or `sbi`, also in a `change_limits` step: some
  datasets are worth making again. When one of these was very busy, the core could end data sessions although the UPF and the SMF still worked,
  even all of a UPF at once. That happened in 0.10.0 and before too. This lists the
  recordings in which the core gave up a UPF or an SMF, for this reason or because it was really gone:

  ```sql
  SELECT DISTINCT filename FROM read_parquet('runs/**/events.parquet', filename = true)
  WHERE kind = 'reported' AND name IN ('AssociationLost', 'SmfSilent');
  ```

  Not each of them gets better: a UPF that is far too slow is still lost, only later, and then fewer data sessions can be open than before.
- **Files in which messages on `n4` or `sbi` get lost or come late,** for example by a fault, can give another result, because the core waits longer for an
  answer. Don't mix recordings that you have with new ones.
- **Snapshots** that 0.11.0 saved cannot be restored.

Everything that is new or different:

## [0.11.0] - 2027-01-02

A core function that has more to do than it can now defends itself as 3GPP describes: it
[turns phones away](docs/scenarios.md#phones-that-the-core-turns-away) or [refuses data sessions](docs/scenarios.md#data-sessions-that-the-core-refuses)
for a while, and [asks others to hold back](docs/scenarios.md#functions-that-ask-others-to-hold-back). Phones that lost their only slice
for a while now come back.

**If you used 0.10.0:**

- **Make some datasets again.** Before, a phone with `requested_slices` could stay away for the rest of the run after all its slices
  were [away](docs/scenarios.md#slices-that-go-away) or [full](docs/scenarios.md#slices-that-are-full), although one had room again. The
  recording still counted as valid, and the exit code was 0. It happened if the phone wanted to send something meanwhile, if the slices were away for more
  than 12 minutes, or if it came for the first time while they were away. Recordings of 0.9.0 have the same fault. Also, a phone that was told to open
  a data session while it had to wait for one could forget it, for example after it left and came back. This lists the recordings in `runs`, also those of
  `batch`, that can be concerned:

  ```sql
  SELECT DISTINCT filename FROM read_parquet('runs/**/events.parquet', filename = true)
  WHERE kind = 'reported' AND (
    (name IN ('RegistrationFailed', 'RegistrationUpdateFailed') AND data LIKE '%NoNetworkSlicesAvailable%')
    OR (name = 'SessionNotOpened' AND data LIKE '%MustWait%'));
  ```

  Run their files again with this version. Not each of them changes.
- **Files with `time` or `times` for a core function,** also in a `change_limits` step, can end with far fewer or far more phones and data sessions
  than before, with exit code 0 and without a message. Recordings that you have are not wrong: they show a core without a defense. But don't mix
  them with new ones. A new recording in which no function was full has no row named `Overloaded`, so this defense changed nothing in it. The entry about
  the defense of busy functions below says how to turn it off.
- **Files with a fault that changes messages on N4** (`do: change`) can give another result, because one of these messages is different now.
- **Programs that read the event tables:** the columns stay the same. Runs with a busy function have new rows, also of
  gNBs, and `SessionReport` has one more field in `data`.
- **Snapshots** that 0.10.0 saved cannot be restored.

Everything that is new or different:
- An AMF that has more to do than it can now [turns phones away](docs/scenarios.md#phones-that-the-core-turns-away) for a
  while, so that it can serve the others. `back_off` in its `limits` says for how long, or that it does not. It also asks the
  gNBs to turn some of them away before it hears of them, unless `ask_gnbs` is `none`.
- An SMF that has more to do than it can now [refuses new data sessions](docs/scenarios.md#data-sessions-that-the-core-refuses)
  for a while, and phones ask again by themselves when that is over. `back_off` in its `limits` says for how long, or that it
  does not.
- An SMF, AUSF, UDM, NSSF, PCF, EIR, NSACF or UPF that has more to do than it can now
  [asks others to hold back](docs/scenarios.md#functions-that-ask-others-to-hold-back). Then the AMF turns some phones away for
  it, and the AMF and the SMF refuse some data sessions. `tell_others` in its `limits` says how soon it asks for more or
  less, or that it never asks.
- **Changed:** a phone that is told to open a data session before the time is over that the network gave it now asks for it
  some seconds after that time. Before, it forgot the session, unless it was going to ask anyway. Mostly, that is a phone
  with `open_session_after` that left or vanished and came back. This also concerns files without `time` and without `limits`, for example with a [full
  slice](docs/scenarios.md#slices-that-are-full): more phones can have a session at the end than before. Nothing warns, and
  no setting brings the old result back.
- **Changed:** the defense of busy functions is on, so a file with `time` or `times` for a function, or a step that
  gives it one, can end with far fewer or far more phones than before once that function is full. Nothing warns: `validate` accepts the file with the
  same hash, and `sim` ends with exit code 0. For example, `busy-core.yaml` of 0.9.0 ended with all 100 phones registered,
  and now with 37, because the others wait for up to 30 minutes. Write this to the function to turn its defense off, which gives the
  old result unless the change above concerns the file too:
  - `amf`: `back_off: none, ask_gnbs: none`
  - `smf`: `back_off: none, tell_others: none`
  - any other function: `tell_others: none`

  In recordings, a busy function also gets messages with the name `Overloaded`, which it sends to itself. Two details
  of recordings change also in files without limits: the `AssociationSetupRequest` on N4 says one more feature (`OVRL`), so it can be
  longer, and the `data` of `SessionReport` has one more field, `overload`.

  When a gNB turns a phone away, `sim` prints `turned phone-1 away, which has to wait 4 s`, and no longer
  `has no room for phone-1, which has to wait 4 s`, because the AMF can be the reason now. If the cell is full, the line before
  it still says `has no room for a phone`.
- A phone with `requested_slices` that lost its only slice waits until it tries again, 12 minutes later or once a full slice
  may have room. Until then it sends nothing, as TS 24.501 §5.1.3.2.1.4.4 says. Before, a phone that wanted to send
  something registered anew at once: it then stayed away for the rest of the run if the slice was still away, and came
  back early if the slice was there again. Now it waits in both cases, and comes back if the slice has room for it then.
- A phone with `requested_slices` that finds all its slices [away](docs/scenarios.md#slices-that-go-away) when it registers
  tries again every 12 minutes, until it gets one or is told something else, such as to `register`. Before, it stayed away
  for the rest of the run, also after an outage of more than 12 minutes.

### Breaking changes

- let busy core functions turn work away and tell others ([#1284](https://github.com/aruizrab/rusty-core/pull/1284))

### Fixes

- **ue:** keep asking for a slice that is away for more than 12 minutes ([#1301](https://github.com/aruizrab/rusty-core/pull/1301))
- **ue:** bring phones back that want something while their only slice is away ([#1297](https://github.com/aruizrab/rusty-core/pull/1297))

## [0.10.0] - 2027-01-02

Phones can live a day: with [habits](docs/scenarios.md#habits) they rest, browse and stream in turns, also by the time of day, and five new
[presets](docs/presets.md) of people, watches and cars already do. A gNB can [get weaker](docs/scenarios.md#gnbs-that-get-weaker) for a while, so that
phones at its edge go to another one or lose their network. A [slice can be full](docs/scenarios.md#slices-that-are-full), and a contract can
limit how fast a phone is [in each slice](docs/scenarios.md#contracts). With [`scale`](docs/scenarios.md#limits-of-the-network), a run with
few phones shows what happens to a big place. And [every command explains itself](docs/command-line.md#what-each-command-says) with `--help`.

**If you used 0.9.0:**

- **Scenario files** stay in `format: 2`, but the same file can give another result than before. Above all, look at these:
  - **Files with the section `radio`.** A phone only uses a gNB now that it hears well enough. So a phone that is far away, or behind something, can have no network, or
    lose it for a moment on its way from one gNB to the next. With the usual `power`, this can already happen at 400 m in
    `urban_macro` and at 300 m in `urban_micro`, and it happens more often farther away.
    It depends on the seed, so look at every run and not at one for each file. An exit code of 0 is not enough, and `batch` does not
    say it. The event tables have rows named `NoCell` and `RadioLinkFailed` for it, which 0.9.0 wrote only if a gNB was off.
    This counts them for each recording in `runs`:

    ```sql
    SELECT filename, count(*) FROM read_parquet('runs/*/events.parquet', filename = true)
    WHERE kind = 'reported' AND name IN ('NoCell', 'RadioLinkFailed') GROUP BY ALL;
    ```

  - **Files in which phones have no gNB for a while,** because of this or because a gNB fails. A phone drops a ping or a burst now
    that it could not send within 1.5 seconds. Before, it sent up to 32 of them late. So steps with `when` can begin at another time there, or not
    at all.

  The entries with **Changed** below say what else to look for, and what you can do.
- **Programs that read the event tables:** the columns stay the same. But some events have other content in `data`, for example
  `ChangeTraffic` and `FlowRefused`, and files with `radio` can have new rows, for example of a timer `Silence`.
- **Snapshots** that 0.9.0 saved cannot be restored.
- **Web pages with the core** need more files than before. Serve the [whole directory](docs/browser.md) that the build makes.

Everything that is new or different:
- A gNB can [send weaker](docs/scenarios.md#gnbs-that-get-weaker) for a while, at once or little by little, with
  `do: weaken` and `by` in dB. Phones at its edge go to other gNBs, or have no network. `scenarios/weak-antenna.yaml`
  shows it.
- **Changed:** a phone hears a gNB only above `lowest_level`, a new key of `radio`, -126 dBm if absent. Before, it heard
  every gNB at any distance and with any `power`. So files with `radio` can give something else, and have a new hash:
  - A phone that hears none of its gNBs has no network. Move it or a gNB closer, or give more `power`. A lower
    `lowest_level`, down to -140, adds some distance too. If a phone never hears a gNB, `sim` fails and names it.
    **But with a fault in the file, or limits other than short delays, it ends with exit code 0 as before.** Then only
    the last line that it prints and the notes in `validation.json` say that the phone never had a network.
  - A phone that leaves the range, even while it registers, misses what comes meanwhile, and the run does not fail. Look for
    "hears no gNB that it may use" in what `sim` prints.
  - `hand_over` and `add_second_gnb` to a gNB that the phone does not hear do nothing, and the run does not fail either.
    Look for "the phone does not hear that gNB" and "TargetNotAllowed". A phone also loses a second gNB that gets too weak.
- **Fixed:** with a rate for cells, a gNB stops sending to a phone that it has let go because it did not hear it for
  five seconds. Before, what waited for the phone still took time from the other phones of the cell.
- Phones can have [habits](docs/scenarios.md#habits): a profile divides the time between `behaviors` such as resting,
  browsing and streaming, also by the time of day, and each phone switches between them by itself. `change_traffic` can
  choose one of them with `behavior`. Try `scenarios/day.yaml`. In the event tables, the streams of a `ChangeTraffic` row
  are now in `to.Streams` of `data`, and no longer in `traffic`.
- Habits can include [attacks](docs/scenarios.md#attacks-as-a-habit): a behavior with `misbehave` makes a phone flood the core, or
  misbehave in another way, for a while and then go back to work. The labels in the event tables say what came of each
  attack. Try `scenarios/infected-cameras.yaml`.
- Five new [presets](docs/presets.md) of people, watches and cars, which change what they do over the day: `everyday_phone/1`,
  `streaming_phone/1`, `gaming_phone/1`, `smart_watch/1` and `connected_car/1`. Many of their values were measured, and the
  documentation says how close a day of them is to [real devices](docs/presets.md#compared-with-real-devices). Try
  `scenarios/people.yaml`.
- A [slice can be full](docs/scenarios.md#slices-that-are-full): `nsacf` in the section `network` says how many phones and
  data sessions it takes at the same time (TS 23.501 §5.15.11). Phones that find no room are told how long to wait, and
  ask again then.
- [Every command explains itself](docs/command-line.md#what-each-command-says): `rusty-core sim --help`, `rusty-core sim -h` or `rusty-core help sim` print what it does,
  its arguments, options and defaults, what it writes, an example and its exit codes. `rusty-core call <call> --help` now also says what the answer has.
- The core for browsers is now sent [packed](docs/browser.md#packed-files), so visitors of the web pages
  download about 30% less. Whoever serves the built files has to serve the whole directory, which now
  also has `unpack.js`, the `*.brotli` files and the decoder, and needs Node.js to build it.
- **Changed:** a phone that hears no gNB drops a ping or a burst of its traffic [after 1.5 seconds](docs/scenarios.md#gnbs-that-fail).
  Before, the first 32 waited for as long as it took, and all of them went out at once when a gNB was back. Now the newest 32 wait.
  - With a file in which phones have no gNB for a while, datasets have fewer late packets, and more `PingNotSent` and
    `BurstNotSent`, with the new reason `NoCell`.
  - **Steps with `when` can begin at another time in such a file, or not at all.** One that waits for what such a ping or burst
    led to, such as `PingAnswered`, `BurstSent`, `TrafficReceived` or `Rests`, waits for a later one. That also moves `nth`, and nothing warns you.
    If there is no later one, `sim` fails with exit code 3 and names the step. If the step is `optional`, `sim` only prints a line,
    and `batch` only records `NeverBegan`. One that waits for `PingNotSent` or `BurstNotSent` can begin earlier, later, for the
    first time, or not at all.
  - So look at each `when` of such a file. If it has to begin at a certain time, give it `at` in place of `when` and of the keys that
    belong to it, such as `wait` and `within`. If it waits for a ping, send another `ping` after the outage. If it need not begin, make it `optional`.
- The last line of a run also counts the pings that phones could not send, for whatever reason, such as `2 pings not sent`.
- A [contract](docs/scenarios.md#contracts) can say with `slice_rate` how much all data sessions of a phone may use together in
  one slice (TS 23.501 §5.15.13), for up to eight slices. The gNB drops what is more, with rows of the kind `limit`, and
  refuses flows whose guaranteed rates do not fit.
- The rows `FlowRefused`, `FlowEnded` and `RateNotKept` of a gNB say with `full` what has no room: the cell or the rate of the
  slice. They have it in every scenario.
- If a phone brings several data sessions to another gNB, the one with the most important flow looks for room first. Before,
  it was the one with the lowest number. That goes for a handover, for a phone that rested and comes back at another gNB, and for
  a second gNB. It only matters if the cell there has [limits](docs/scenarios.md#limits-of-the-network) or the gNB
  keeps to a `slice_rate`.
- `scale` in [`limits`](docs/scenarios.md#limits-of-the-network) makes a small run of a big place: write the limits of
  the real place and `scale: "5%"`, and simulate 5% of its phones.
- The [skill for AI agents](docs/ai-agents.md) says more about gNBs that fail, encrypted messages, and who can send data when.
- Every command that records says the same if the new directory exists already, and that it needs another name.

### Breaking changes

- **ue:** drop what a phone without a gNB could not send in time ([#1280](https://github.com/aruizrab/rusty-core/pull/1280))
- **scenario:** let gNBs get weaker and recover ([#1192](https://github.com/aruizrab/rusty-core/pull/1192))

### Features

- **scenario:** let slices be full ([#1186](https://github.com/aruizrab/rusty-core/pull/1186))
- **scenario:** scale limits to a smaller number of phones ([#1250](https://github.com/aruizrab/rusty-core/pull/1250))
- **scenario:** add presets of people, watches and cars ([#1268](https://github.com/aruizrab/rusty-core/pull/1268))
- **scenario:** let phones change what they do over the day ([#1251](https://github.com/aruizrab/rusty-core/pull/1251))
- let every command explain itself with --help ([#1244](https://github.com/aruizrab/rusty-core/pull/1244))
- **scenario:** keep phones to a highest rate in each slice ([#1179](https://github.com/aruizrab/rusty-core/pull/1179))

### Fixes

- **scenario:** count rare streams together in the hint for short runs ([#1272](https://github.com/aruizrab/rusty-core/pull/1272))

### Performance

- **browser:** send the core packed, so visitors download less ([#1282](https://github.com/aruizrab/rusty-core/pull/1282))

## [0.9.0] - 2027-01-01

A full cell sends [what is more important first](docs/scenarios.md#who-goes-first-in-a-full-cell), such as calls before downloads, and
guarantees [no more than it carries](docs/scenarios.md#who-gets-in-when-a-cell-is-full). Steps can
[change what phones send and get](docs/scenarios.md#other-traffic-during-a-run) during a run. A single UPF can have
[limits of its own](docs/scenarios.md#limits-of-the-network), for example a short delay for one near the gNBs. New
[measurements](docs/datasets.md#measurements) say how long packets were under way between the UPF and the phones.

**If you used 0.8.0:**

- **Scenario files** stay in `format: 2`, but the same file can give another result than before, without a message. What was fixed can change a run:
  answers right after a data session opens, a handover at about the time when the policy or the flows of the phone change, and a handover soon
  after a flow ended. Nothing in the file has to change for that. Look at these parts of your files:
  - **Flows with a guaranteed rate** in a cell with a limit for `downlink` or `uplink`. They go first, up to that rate, and nothing switches
    that off. If a cell has no room for the guaranteed rates of all flows, it refuses some of these flows, also if they send little.
    Their streams then share the ordinary flow. Before, it let in all of them, but did not prefer them. Look for `FlowRefused` of
    the gNB in the events, and for `RateNotKept` if a step makes the cell smaller.
  - **Another `five_qi`** in a flow or a step `change_policy`, if packets have to wait in a cell. It says now what goes first. Before, it changed nothing
    there. To keep the old order for a flow without a guaranteed rate, or for such a step, write `serving_priority: 90` next to it, which is what the usual 5QI 9 has.
  - **Steps that [wait](docs/scenarios.md#waiting-for-something-to-happen) without a `name`.** They also count the new rows below, so they can begin too early.
    Say with `name` which row you mean. Above all, this is about `kind: limit` in a cell with a limit of `phones`, which has the new rows `Refused`. With `limit: phones` and one cell as
    `node`, there were only `Full`, when the cell turned a first phone away, and `Free`, and they take turns. The event tables of a run with 0.8.0 show
    which of them was the last before the step starts to wait:
    - **None or `Free`,** such as from the start of the run: no `nth` becomes `name: Full`, `nth: 2` becomes `name: Free`, and `nth: 3`
      becomes `name: Full, nth: 2`.
    - **`Full`,** which can only be with `at`, `after` or `with`: no `nth` becomes `name: Free`, `nth: 2` becomes `name: Full`, and `nth: 3` becomes
      `name: Free, nth: 2`.
  - **Steps that wait for `Dropped` or `Buffered` of a UPF,** with `kind: reported`. The UPF now keeps what comes before it knows
    the tunnel of the gNB, and reports `Buffered` for it. Before, it dropped that. So a step that waits for `Dropped` can begin later or never, and one that waits
    for `Buffered`, such as for a packet to a phone that sleeps, can begin too early. Let the last one wait only from a moment when the data sessions are
    open, with `at` or `after`.
- **`validate` refuses** a step now that waits for the limit of a link between a UPF and a gNB or server that it does not reach. It never began.
- **Events:** the columns stay the same. But there are other rows, also with the same seed:
  - New are rows of the kind `measured` if phones send or get user packets, `Refused` if a cell turns phones away, and `Carry` if a step changes
    `downlink` or `uplink` of a cell.
  - The first answers in a new data session can arrive now where they got lost before, so the rows after that change too. In the examples of 0.8.0,
    `busy-core`, `faults` and `first-dataset` have such answers.
  - Some messages have other content, in `octets` or `data`, for example those with which the SMF opens a data session at the UPF, and those about
    [flows of their own](docs/scenarios.md#flows-of-their-own), also without a guaranteed rate.
- **Snapshots** that 0.8.0 saved cannot be restored.

Everything that is new or different:
- Steps can change what phones send and get during a run: `change_traffic` gives them other streams or none, for a while with
  `for`, and `resume_habits` lets them go on with their own, as if nothing had happened. Single phones in `phones` can
  have traffic this way too. See [Other traffic during a run](docs/scenarios.md#other-traffic-during-a-run) and the
  example `scenarios/show.yaml`.
- A full cell sends what is more important first. `serving_priority` and `five_qi` in a contract, a flow or a step
  `change_policy` say [what goes first](docs/scenarios.md#who-goes-first-in-a-full-cell), and flows with a guaranteed
  rate go before everything else up to that rate. Phones that have used up their
  [included data](docs/scenarios.md#included-data) can go last with `slow_down: {serving_priority: 100}`.
- A cell guarantees no more than it carries. Without room for the guaranteed rate of a flow, the gNB
  [refuses the flow](docs/scenarios.md#who-gets-in-when-a-cell-is-full), or ends less important ones for it. A contract
  or a flow says with `admission_priority` who gets in first. Try `scenarios/emergency-crews.yaml`.
- When a step `change_limits` makes a cell smaller, its gNB keeps to the more important guaranteed rates, and tells the
  core which ones it cannot keep, and when it can again. The events are `RateNotKept` and `RateKeptAgain` of the gNB and
  `GuaranteeChanged` of the SMF.
- A gNB can tell the core that it released single flows of a data session (TS 38.413 §8.2.4.2). Until now, the AMF
  refused the whole message as an error, also what it said about other data sessions.
- A UPF can have [`limits`](docs/scenarios.md#limits-of-the-network) of its own for its links on N3, N4 and N6, such as a short `delay` for one
  near the gNBs.
- New [measurements](docs/datasets.md#measurements) of how long user packets take from each UPF to phones and back, by slice.
- A `limit` row named `Refused` each time that a phone finds [no room in a cell](docs/datasets.md#limits), with the steps that changed the limit. A step can wait for it, with
  `when: {kind: limit, limit: phones, name: Refused}`.
- A handover soon after a flow ended no longer loses packets if N3 is slow: the old gNB passes them on in another flow
  of the data session. The same holds between the two gNBs of a phone that uses two at once.
- A phone gets to its new gNB and gets its new policy also if both happen at the same moment in a handover through the AMF.
  With delays of about 50 ms, the handover and the change could start each other over for ever: the phone never moved,
  the policy never changed, and the run still counted as good.
- A phone whose new cell is full asks for it less and less often, also after the rate, 5QI or flows of its
  data session changed. Before, such a change had the gNB ask again at once.
- The UPF keeps what comes for a phone until it knows the tunnel of the gNB. Before, answers to the first packets of a new
  data session got lost if messages of the core took time.

### Features

- **scenario:** let steps change the traffic of phones ([#1117](https://github.com/aruizrab/rusty-core/pull/1117))
- **dataset:** measure delays between UPF and phones, and name refused ones ([#1230](https://github.com/aruizrab/rusty-core/pull/1230))
- **scenario:** let a UPF have limits of its own ([#1214](https://github.com/aruizrab/rusty-core/pull/1214))
- **scenario:** let important flows go first in a full cell ([#1168](https://github.com/aruizrab/rusty-core/pull/1168))

### Fixes

- **core:** keep answers that arrive right after a data session opens ([#1245](https://github.com/aruizrab/rusty-core/pull/1245))
- let a phone move and get its new policy at the same moment ([#1233](https://github.com/aruizrab/rusty-core/pull/1233))

## [0.8.0] - 2027-01-01

Some streams of a phone can have [flows of their own](docs/scenarios.md#flows-of-their-own) in its data session, also with a guaranteed
rate, so that a call does not share the rate of a download. New [measurements](docs/datasets.md#measurements) say how busy the cells, links
and functions with a limit were, and how long things waited there. A step can [wait](docs/scenarios.md#waiting-for-something-to-happen)
until one of them is full. The [skill for AI agents](docs/ai-agents.md) teaches how to control a live core.

**If you used 0.7.0:**

- **Scenario files** stay in `format: 2`. Steps that [wait](docs/scenarios.md#waiting-for-something-to-happen) until the number of
  phones in a cell is full or has room again, or until packets are dropped because of a rate or the data of a contract, need a change:
  - Write `kind: limit` instead of `kind: reported`, and say which limit, with `limit: phones`, `session_rate`, `phone_rate` or
    `included_data`. Without `limit`, the step counts all of them and others too, such as a cell with too much traffic, and can begin too
    early.
  - `rusty-core validate` finds these steps if they have `name: Full` or `name: Free`, or `name: Dropped` and a gNB or phones as `node`.
    It accepts `Dropped` at a UPF or without a `node`, and steps without a `name`. These no longer count what a limit did, so they can
    begin later or never.
- **A `queue`** in a step that lets nothing wait, such as `at_once: none, queue: 5`, is refused now, unless another step sets it again.
- **Exit codes:** a run without faults whose only limits are [short delays](docs/scenarios.md#runs-with-short-delays), of up to 100 ms, is checked at its
  end now like one without. If something is wrong then, `sim` gives 3 and the dataset is not valid. Before, `sim` gave 0 and only said what would be wrong.
- **Events:** the columns stay the same. If things can wait at a [limit](docs/scenarios.md#limits-of-the-network), a run has more rows of the kind
  `measured`, also with the same seed. All other rows are the same in the examples of 0.7.0.
- **Snapshots** that 0.7.0 saved cannot be restored.

Everything that is new or different:
- Some streams of a phone can have a [flow of their own](docs/scenarios.md#flows-of-their-own) in its data session, also
  with a guaranteed rate, so that a call does not suffer from a download. `flows` in a contract says so from the start, and
  `flows` in a step `change_policy` for a while.
- A step can wait until a cell, a link or a core function is full, or loses something, or until
  a phone uses more than its rate, that of a flow or the data of its contract, with [`when: {kind: limit, ...}`](docs/scenarios.md#waiting-for-something-to-happen).
- A step that waits for `Full` or `Free` of the number of phones in a cell needs `kind: limit` now, because that is what the
  event tables call these rows. `validate` refuses `kind: reported` for them, and says so. Add `limit: phones`, or the
  step also counts the traffic of the cell.
- A step that waits for `Dropped` because packets were above a rate or the data of a contract was used up needs `kind: limit` too. Add
  `limit: session_rate`, `phone_rate` or `included_data`, or the step also counts packets that found no room in a queue. `validate`
  says so if the step names a gNB or phones as `node`. At a UPF, or without a `node`, it cannot, because a UPF drops packets for other
  reasons too: such a step with `kind: reported` does not begin any more for these. Neither does one without a `name`, for any row of a limit.
- `validate` refuses a `queue` in a step that also takes away what makes messages wait, such as `at_once: none, queue: 5`,
  unless another step sets it again.
- **A run with only [short delays](docs/scenarios.md#runs-with-short-delays) is checked like one without**: if it does not end as it
  should, `sim` fails and the dataset is invalid. Until now, any delay switched this check off.
- The guide names [usual delays](docs/scenarios.md#usual-delays) for each kind of link, with their sources.
- The [skill for AI agents](docs/ai-agents.md) teaches how to control a live core with `serve` and `call`, with every call and its
  fields.
- [Measurements](docs/datasets.md#measurements) of [limits](docs/scenarios.md#limits-of-the-network): how much of each cell, link and
  function was used, how long its queue was, how long things waited there, and what found no room.
- The core that a browser downloads is 8% smaller, and a run with 100,000 phones needs 7% less memory.

### Breaking changes

- let steps wait until something in the network is full ([#1142](https://github.com/aruizrab/rusty-core/pull/1142))

### Features

- teach the skill to control a live core, and keep it complete ([#1165](https://github.com/aruizrab/rusty-core/pull/1165))
- **scenario:** check runs with short delays like those without ([#1155](https://github.com/aruizrab/rusty-core/pull/1155))
- **dataset:** measure how busy limits are and how long things wait ([#1185](https://github.com/aruizrab/rusty-core/pull/1185))
- **scenario:** give streams flows of their own, also with a guaranteed rate ([#1163](https://github.com/aruizrab/rusty-core/pull/1163))

### Performance

- use sorted maps with less code everywhere ([#1204](https://github.com/aruizrab/rusty-core/pull/1204))

## [0.7.0] - 2026-12-31

Phones can use [two gNBs at once](docs/scenarios.md#two-gnbs-at-once): the second one carries data sessions, and the first one the
signaling. The radio decides when, or a step does. Each gNB can also have a channel of its own, and cells on different channels do not
disturb each other.

**If you used 0.6.0:**

- **Scenario files** need no changes. The examples of 0.6.0 give the same events, measurements and phones as before with the same seed.
- **Snapshots** that 0.6.0 saved cannot be restored.

Everything that is new or different:
- Phones with `two_gnbs`, of a group or alone, can use [two gNBs at once](docs/scenarios.md#two-gnbs-at-once). The radio decides when,
  or the steps `add_second_gnb` and `release_second_gnb`. `scenarios/two-gnbs.yaml` shows both.
- Each gNB, and each group of gNBs, can have a `channel` of its own.

### Features

- **scenario:** scenarios can use two gNBs at once ([#1124](https://github.com/aruizrab/rusty-core/pull/1124))

## [0.6.0] - 2026-12-31

gNBs can [fail and start again](docs/scenarios.md#gnbs-that-fail), delays can [vary](docs/scenarios.md#delays-that-vary) as in a real network,
and core functions can be too slow for what they get. Phones can have [contracts](docs/scenarios.md#contracts) with rates and an amount
of data. One entry describes [many gNBs](docs/scenarios.md#groups-of-gnbs), and in the web console you can build a network by hand.

**If you used 0.5.0:**

- **Scenario files** stay in `format: 2`. Steps with `change_policy` that set `uplink` or `downlink` need a change: they have
  `session_rate: {uplink: 1Mbps}` now, and `rusty-core validate` says so.
- **Rates count:** in a scenario with a step that sets `session_rate` or `phone_rate`, [everybody keeps to all
  rates](docs/scenarios.md#rates-that-are-kept) now, during the whole run. So traffic above a rate loses packets, in both directions. In 0.5.0, such a step only
  changed what the messages say.
- **Snapshots** that 0.5.0 saved cannot be restored.
- **Exit codes:** some runs without faults, in which the network ends the data session of a phone that sleeps, count as failed now or no
  longer do. If a step has the phone open that session again, `sim` gives 3 now, and gave 0 before.
- **Events:** the columns stay the same. Every run has some more rows, also with the same seed: new measurements of the
  gNBs and UPFs. Runs that change policies also have timers with which the PCF repeats its notices, and rows of the
  kind `limit` for what is dropped.
- **Control API:** `StreamEvents` no longer has what the scenario does, such as steps, faults and what phones are told to do, nor labels.
  It [leaves out](docs/control-api.md#hiding-the-truth-from-an-agent) some of what follows from that too. An event
  whose `cause` is left out has an earlier one instead, or none. The new call `StreamLabeledEvents` has everything.

Everything that is new or different:
- A phone that moves on quickly keeps its traffic if the link between a gNB and the AMF is slow. A repeated request of
  the gNB brought its path back to where it was before, or took a newer data session away. Now the gNB sends the phone
  on only once each request is answered, or 9 seconds after the first answer. The AMF takes a repeated request as nothing
  new, also when the phone closed a data session and opened it again meanwhile.
- If a gNB refuses to set up a data session because it still has it, the core has it released there, so
  that the next try works. Before, each try failed the same way.
- **Console: build a network by hand.** Drag gNBs, phones, groups and UPFs onto the canvas, or press their buttons, connect them,
  say what phones do and when, and press *Run it*. That writes a normal scenario file, which you can read, change and save at any time, and
  everything can be undone. The core checks each change, and what is wrong is shown at the part that causes it. *Change it* does the
  same with a scenario that runs ([#555](https://github.com/aruizrab/rusty-core/issues/555)).
- The PCF repeats what it tells the SMF and the AMF until they answer, so a lost message no longer leaves a data session
  or a phone with its old limits. After more than eight minutes it gives up, and reports `ChangeUnanswered` or
  `LimitUnanswered`.
- gNBs can [fail](docs/scenarios.md#gnbs-that-fail) without a word, with `do: fail`, and start again after `for`. Phones notice
  that they hear nothing and look for another gNB, and the AMF notices after 20 seconds. With `for`, a `disconnect` keeps a
  gNB away from the core for so long. `scenarios/power-cut.yaml` shows both.
- Core functions can need time for messages, and a UPF for user packets, so that they wait or get lost there. Set it in
  the section [`limits`](docs/scenarios.md#limits-of-the-network), or change it with a step.
- Phones that [rest](docs/scenarios.md#quiet-phones) can move to other gNBs. If these are connected over Xn, the phone comes
  back at any of them: the new gNB gets what the last one knows about it, and the packets that wait follow. All gNBs in
  its area call the phone.
- A phone that the network removes while it goes to another gNB over Xn hears of it there. Before, it took itself for
  registered until it next spoke to the core.
- A scenario can have [contracts](docs/scenarios.md#contracts), which say how fast the data sessions of a phone may be.
  A phone, a group or a profile names its contract, or a mix of several, and a step can choose phones by it.
- **Breaking:** as soon as a scenario has contracts or a step that [sets a
  rate](docs/scenarios.md#rates-that-are-kept) for data sessions or phones,
  everybody keeps to all rates, and what is more is dropped. In the event table, these are rows of the kind `limit`.
  Policies that change have `session_rate: {uplink: 1Mbps}` instead of `uplink: 1Mbps`, and `rusty-core validate` says so.
  Files with such a policy lose packets now if their phones send more.
- A [contract](docs/scenarios.md#included-data) can include an amount of data. A phone that has used it up gets slower or
  is stopped, until a new period begins or data is added. The steps `add_data`, `use_up_data` and `renew_data` do that
  in a short run.
- **Breaking:** `StreamEvents` of the control API no longer has what the scenario does, such as injected faults, nor labels. The new
  call `StreamLabeledEvents` has everything that `StreamEvents` had. So whoever tests an agent can
  [keep the truth from it](docs/control-api.md#hiding-the-truth-from-an-agent).
- Runs of the [control API](docs/control-api.md#calls) can be recorded, from their start or from any moment on, with the new calls
  `StartRecording` and `StopRecording`. The [configuration](docs/control-api.md#configuration) of `serve` says where, and how much
  that may take.
- If the AUSF restarts while a phone answers its challenge, the phone gets another one and registers a moment later. Before,
  it was refused and came back after 12 minutes.
- If a phone answers so slowly that the AMF repeats the challenge, a late answer to the old one does not count against it
  when a new one is under way. Before, the phone was kept away for 40 minutes.
- If a request of the SMF reaches the UPF so late that it opens a second session for a phone, the SMF has that one deleted.
  Before, it took the packets of the first one, and the phone got no answers any more. That still happens if the answer
  about the second session is lost too ([#1187](https://github.com/aruizrab/rusty-core/issues/1187)).
- After a restart, the SMF starts at another place in its ranges of addresses. So late packets for a phone mostly do not
  reach the next one that opens a session. Before, the first phone always got the first address again.
- A run without faults no longer counts as failed if the network ends a data session while the phone sleeps, or if a
  phone that sleeps is told to open and close one at the same moment. The last line of a run counts only data sessions
  that the core has too. So a run fails now if a phone is told to open a session again that the network ended while the
  phone slept, because the phone still takes it for open. Before, such a run passed without the session.
- A phone that slept while the network ended its data session does not ask for it again because of an `open_session` at
  the moment of the end.
- A phone that wants to send something at the moment when its gNB lets it go asks again on a new connection, and does
  not give up the packet.
- A phone in the section `phones` can have [all that a phone of a group can](docs/scenarios.md#single-phones): a place with
  `position`, `area` or `points`, several `gnbs`, and a `profile` or the keys of one.
- The new section [`gnb_groups`](docs/scenarios.md#groups-of-gnbs) of a scenario describes many gNBs at once, in rows. Steps,
  groups of phones and UPFs can name such a group instead of each gNB.
- If a gNB cannot set up the data session of a phone again, for example because it does not reach the UPF, the phone and
  the core [try again after 10 seconds](docs/scenarios.md#upfs-and-servers), then less and less often, but at once when
  the core learns that the phone is at another gNB. Before, they tried for every packet, up to 50 times a second in a
  call.
- A gNB can let quiet phones rest (`RRC_INACTIVE`), with the new key [`rest_after`](docs/scenarios.md#quiet-phones).
  The core takes such a phone for connected, and has nothing to do when it comes back. The gNB keeps
  packets for it and calls it. With `report_rests` in `network`, gNBs tell the AMF each time.
- Delays can [vary](docs/scenarios.md#delays-that-vary), as in a real network: `delay: {each_time: {from: 4ms, to: 12ms}}` for cells and
  links, or with a usual time and a few much longer ones. Messages still arrive in order, and the seed decides the times.
- New [measurements](docs/datasets.md#measurements) for each gNB: connected phones, phones that it turned away and data sessions
  that it could not serve. User packets that are lost between gNBs and UPFs are counted at both ends.

### Breaking changes

- read injected faults and labels with a call of their own ([#1149](https://github.com/aruizrab/rusty-core/pull/1149))
- **scenario:** give phones contracts with rates, and keep to them ([#1116](https://github.com/aruizrab/rusty-core/pull/1116))

### Features

- **scenario:** let gNBs fail, start again and lose their link to the core ([#1063](https://github.com/aruizrab/rusty-core/pull/1063))
- **scenario:** describe many gNBs at once ([#1055](https://github.com/aruizrab/rusty-core/pull/1055))
- **dataset:** measure the connections and losses of each gNB ([#1161](https://github.com/aruizrab/rusty-core/pull/1161))
- **scenario:** let the data of a contract run out ([#1074](https://github.com/aruizrab/rusty-core/pull/1074))
- **core:** send packets to the gNB that has the session ([#1066](https://github.com/aruizrab/rusty-core/pull/1066))
- **console:** build a network by hand ([#1111](https://github.com/aruizrab/rusty-core/pull/1111))
- **gnb:** let resting phones come back at another gNB ([#1145](https://github.com/aruizrab/rusty-core/pull/1145))
- **scenario:** let delays vary, as in a real network ([#1130](https://github.com/aruizrab/rusty-core/pull/1130))
- **scenario:** let single phones have a place and a profile ([#1139](https://github.com/aruizrab/rusty-core/pull/1139))
- record runs through the control API ([#1136](https://github.com/aruizrab/rusty-core/pull/1136))
- **gnb:** let quiet phones rest while the core sees them as connected ([#1129](https://github.com/aruizrab/rusty-core/pull/1129))
- **scenario:** let core functions need time for messages ([#1114](https://github.com/aruizrab/rusty-core/pull/1114))

### Fixes

- serve phones sooner after restarts and very late requests ([#1180](https://github.com/aruizrab/rusty-core/pull/1180))
- wait before asking again for a user plane that does not come ([#1138](https://github.com/aruizrab/rusty-core/pull/1138))
- **codec:** keep each session that a change of the second gNB names ([#1174](https://github.com/aruizrab/rusty-core/pull/1174))
- keep the traffic of phones that move on over a slow link ([#1146](https://github.com/aruizrab/rusty-core/pull/1146))
- **scenario:** do not fail correct runs with sleeping phones ([#1143](https://github.com/aruizrab/rusty-core/pull/1143))
- **gnb:** keep phones that are handed over to their second gNB ([#1131](https://github.com/aruizrab/rusty-core/pull/1131))

### Performance

- need a seventh less memory for each phone ([#1172](https://github.com/aruizrab/rusty-core/pull/1172))
- make the core for browsers 4% smaller ([#1170](https://github.com/aruizrab/rusty-core/pull/1170))
- make the core for browsers 3% smaller ([#1030](https://github.com/aruizrab/rusty-core/pull/1030))
- **sim:** keep what is due at once in a list ([#1148](https://github.com/aruizrab/rusty-core/pull/1148))
- make releases as fast as builds from source ([#1113](https://github.com/aruizrab/rusty-core/pull/1113))

### Dependencies and build

- bump @biomejs/biome from 2.6.11 to 2.6.12 in /console ([#997](https://github.com/aruizrab/rusty-core/pull/997))

## [0.5.0] - 2026-12-31

A scenario can name typical phones, cameras, sensors and vehicles by [presets](docs/presets.md), and cells and links can have
[limits](docs/scenarios.md#limits-of-the-network), so that messages wait and get lost as in a busy network. You can
[record only a part](docs/playing.md#record-a-part) of a run. Phones ask again for a data session that they lost, and wait if a core says
that it is busy. A data session through which nothing goes can give its radio back while its phone stays connected.

**If you used 0.4.0:**

- **Scenario files** stay in `format: 2`, and only those with the key `device` need changes. `rusty-core validate` says what to
  write instead, such as `profile: simple_phone/1`.
- **Snapshots** that 0.4.0 saved cannot be restored.
- **Events:** a run with data sessions has some more rows than in 0.4.0, also with the same seed. One reason are timers with which the core
  now repeats its requests. The columns stay the same. The message `Heard` is new: a gNB answers with it when a phone
  connects to it again after it had dropped its connection there, for example because it vanished, so that the phone can ignore
  what is left of the old one.
- **Phones that lose a data session** open it again, and report `WillOpenAgain` before. In 0.4.0 they mostly stayed without one. So a
  run can go on in another way and have more traffic, for example after a fault, or when phones move to an area
  without their slices and back.
- **Phones that were added to a live run** are now in the table `phones`, and its column `preset` says which preset a phone has.
- **Control API:** `registered_phones` and `data_sessions` no longer count phones that the core has given up, or
  forgotten in a restart.

Everything that is new or different:
- **Console: windows change their size with the keys too.** With the title of a window in focus, Shift and the arrow keys do what
  dragging its corner does, and a large window stays inside of a page that becomes narrow. The field for
  your own scenario grows with its text. The names of what does not belong to a chosen event are easier to read
  ([#68](https://github.com/aruizrab/rusty-core/issues/68)).
- A data session through which nothing goes can give its radio back while its phone stays connected, with the new key
  [`session_inactivity_timer`](docs/scenarios.md#quiet-phones) of `network`.
- The UPF can count the traffic and time of a session for an SMF, and stop a session at a quota.
- A phone that the core turns away or sends away with the cause *congestion* waits as long as the core says before it asks
  for anything again (T3346, TS 24.501 §5.3.9). If nothing protects the message, it waits 15 to 30 minutes instead, chosen at
  random. A call ends the wait. The phone reports `CoreIsBusy` then. Our AMF does not turn phones away for that reason yet.
- In the web console, a timer that ran out also names the answer that got lost.
- The web console no longer says that a message never arrives if a step with `fault: false` delayed or changed it, and shows
  what it said when it arrived.
- The AMF repeats its requests to the SMF until it gets an answer. Before, one lost message could keep a data session and
  its address in the core for ever, send packets to the old gNB after a handover, or leave a phone without an answer to
  its Service Requests. If the SMF stays silent for 24 seconds, the session ends on both sides, with the new event
  `SmfSilent` of the AMF. The SMF repeats that a session ended until the AMF, the UDM and the PCF have confirmed it,
  and also the requests with which the UDM and the PCF get to know a session.
- A phone hears of a data session that does not move with it when it changes gNBs over Xn, so it asks for the session again
  instead of sending packets for nothing.
- The last line of `sim` no longer counts phones as registered that the core has forgotten in a restart, and the control
  API counts neither these nor those that the core has given up.
- **Breaking:** [presets](docs/presets.md) are profiles of typical phones that a scenario names with their version, such as
  `profile: simple_phone/1`. A profile can change single values of one: `{preset: simple_phone/1, open_session_after: 2s}`.
  The values of a version never change. `rusty-core presets` lists them and prints one. They replace the key `device`,
  and `rusty-core validate` says what to write instead. A recording has `scenario-full.yaml`, in which the values of all presets
  are written out.
- A stream can say `first: every`, which is the default.
- Five new [presets](docs/presets.md) of typical devices: `traffic_camera/1`, `smart_meter/1`, `factory_sensor/1`,
  `vehicle_tracker/1` and `camera_drone/1`. Most of their values come from 3GPP studies and specifications, and each one says from
  where, or that it is our own assumption. Try the scenario `devices.yaml`.
- `rusty-core validate` gives a hint if a run is so short that hardly any phone gets to begin one of its streams.
- A long live run in the web console takes about a third of the memory.
- Cells and links can have [limits](docs/scenarios.md#limits-of-the-network): how much they carry, how long it takes, how much can wait
  and how many phones fit. Steps change them during a run. Without them, networks have no limits, as before.
- `play`, `restore` and `fork` have the new commands `record` and `stop`, which [start and end a recording](docs/playing.md#record-a-part)
  at any moment. [Such a dataset](docs/datasets.md#a-part-of-a-run) lists what there was when it started.
- Fixed: a packet of traffic that comes late, for example because of a fault, no longer counts as a copy when much of a large
  burst is late. A phone remembers at least the last 16,320 packets of a stream now. If one comes that is older than what it
  remembers, it reports the new `TrafficTooLate`, and the last line of a run says how many there were.
- Phones [ask again](docs/scenarios.md#sessions-that-a-phone-asks-for-again) for a data session that they gave up or that the
  network lost, after a wait that grows from some seconds to 10 minutes. Before, no phone had a session any more after a restart
  of the AMF, the SMF or a UPF, so the rest of the run was silent. The new event `WillOpenAgain` says how long a phone waits.
- Phones that move to a gNB that their UPF does not reach no longer make a run fail, whichever way their traffic goes.
  The last line of `sim` and `validation.json` say which phones were there and what they missed, and `validate` gives a
  hint before the run.

### Breaking changes

- **scenario:** name typical phones by presets with fixed versions ([#1028](https://github.com/aruizrab/rusty-core/pull/1028))

### Features

- **scenario:** add presets of five typical devices ([#1115](https://github.com/aruizrab/rusty-core/pull/1115))
- **ue:** ask again for data sessions that got lost ([#1103](https://github.com/aruizrab/rusty-core/pull/1103))
- record only a part of a run ([#1060](https://github.com/aruizrab/rusty-core/pull/1060))
- **smf:** count what a data session uses if a PCF asks ([#1047](https://github.com/aruizrab/rusty-core/pull/1047))
- **scenario:** let cells and links have limits, and steps change them ([#984](https://github.com/aruizrab/rusty-core/pull/984))
- **console:** change the size of windows with the keys, and use the console in a browser as people do ([#1057](https://github.com/aruizrab/rusty-core/pull/1057))
- data sessions give their radio back when nothing goes through them ([#1027](https://github.com/aruizrab/rusty-core/pull/1027))
- **ue:** wait as long as a core with too much to do says ([#1032](https://github.com/aruizrab/rusty-core/pull/1032))
- prepare limits for the rates of data sessions and phones, which no scenario can set yet ([#1046](https://github.com/aruizrab/rusty-core/pull/1046))

### Fixes

- judge phones that leave their UPF the same way in both directions ([#1108](https://github.com/aruizrab/rusty-core/pull/1108))
- **ue:** never call a late packet of a burst a copy ([#1086](https://github.com/aruizrab/rusty-core/pull/1086))
- answer a faulty Path Switch Request with its own failure ([#851](https://github.com/aruizrab/rusty-core/pull/851))
- **sctp:** do not change back to an address of ours that is gone ([#1084](https://github.com/aruizrab/rusty-core/pull/1084))
- **dataset:** list phones that were added to a live run ([#1079](https://github.com/aruizrab/rusty-core/pull/1079))
- **console:** name lost answers, and highlight the line that a click opens ([#1024](https://github.com/aruizrab/rusty-core/pull/1024))
- **amf:** repeat requests between core functions until they are answered ([#1006](https://github.com/aruizrab/rusty-core/pull/1006))
- **sctp:** keep connections up while a peer has no room, and use small windows ([#789](https://github.com/aruizrab/rusty-core/pull/789))

### Performance

- **console:** keep the events of a live run packed ([#1056](https://github.com/aruizrab/rusty-core/pull/1056))
- record phones with fewer instructions ([#1058](https://github.com/aruizrab/rusty-core/pull/1058))

## [0.4.0] - 2026-12-30

Rusty Core can be installed with one command, and everything that happens in a scenario is now a step with a name. Phones can
have profiles and several apps at once, a network can have several UPFs, a run can have limits, and each dataset
says itself whether it is valid.

**If you used 0.3.0:** scenario files need changes, and scripts that start runs or read recordings may need some too.

- **Scenario files** have `format: 2`, and files in `format: 1` are refused. `rusty-core validate` says for each place what
  to write instead, and [Files in format 1](docs/scenarios.md#files-in-format-1) shows how in short. Some of it:
  - A step has a name, and `who` says whom it is for. Faults and the arrival of groups are steps too.
  - `traffic` holds streams with names. `every` is exact, `timing` is gone, and packets have at least 40 octets.
  - The configuration of `run` and `serve` stays in format 1.
- **Snapshots** that 0.3.0 saved cannot be restored.
- **Exit codes:** a run that failed gives 3 and no longer 1. Wrong input, or a directory that exists, gives 2.
- **Events:** the same table with the same columns, but some of the contents have other names or places:
  - Each step is an event of the new kind `step`. The node `timeline` has no `started` row and no timers any more.
  - In `CreateSmContextResponse`, `result.Ok` is now `result.Ok.context`.
  - In `HandOver`, `identity` is now `command.identity`. `Arrive` was a number and has `identity` and `code` now.
  - `StartTraffic` is gone, and traffic names its `stream`.
  - The timer `PowerOff` of a phone that leaves is now `Release`.
  - A phone that asks for nothing for a minute, after five requests without an answer, now gives the reason `Pausing`. For
    pings and traffic it was `NoUserPlane`, and for data sessions `NoAnswer`. Both reasons remain for other cases.
- **Control API:** steps are events of their own, and `NODE_KIND_TIMELINE` is gone. A run of `serve` that
  plays for 24 hours, or gets very large, now fails at [a limit](docs/control-api.md#calls), which the configuration can raise.
- **`run`:** the core asks gNBs to protect packets of phones on the radio. A gNB that cannot do that refuses the data
  session, unless `user_traffic` in the [configuration](docs/run.md#configuration) allows less.
- **The core in your own page:** serve `recorder.js` and its wasm file too, or the page cannot record.

Everything that is new or different:

- A network can keep [devices that are not allowed](docs/scenarios.md#devices-that-are-not-allowed) out, such as stolen
  ones: `eir` in the section `network` of a scenario adds an equipment identity register (5G-EIR), and the core asks
  each phone that registers which device it is.
- Every recording has a report, [`validation.json`](docs/datasets.md#is-the-dataset-valid), that says whether
  the dataset is valid, and why not. `sim` and `play` also print what is wrong, and `batch` names the invalid
  datasets. Because of the new file, the checksum of a dataset differs from that of earlier versions.
- `batch` has the new option [`--part`](docs/scenarios.md#several-machines), which splits the runs over several machines.
  Next to each recording it writes [a line about the run](docs/scenarios.md#which-runs-there-are). Started again, it goes on
  where it was, and no longer fails for each recording that is there.
- `batch` has the new option [`--then`](docs/scenarios.md#a-program-of-your-own), which gives each recording to a program of
  yours, for example to compress it and send it away. With `--then-delete`, the local copy is deleted afterwards.
- [On servers and clusters](docs/clusters.md) has a service for a server and a job for Kubernetes that run a batch, and says what
  programs that start many runs can rely on.
- **Breaking:** scenario files have format 2, in which everything that happens is a step with a name in
  [`timeline`](docs/scenarios.md#steps), and files in format 1 are refused. `rusty-core validate` says for each place in
  an old file what to write instead, and [Files in format 1](docs/scenarios.md#files-in-format-1) lists the changes.
  So `arrival` of groups and `faults` are gone, and phones of a group can do what single phones can. The
  configuration of `run` and `serve` stays in format 1.
- A [step](docs/scenarios.md#who-does-a-step) of a scenario can be for a list, for a share or number of a group, for the
  phones at a gNB, or for those who did another step. It can happen all at once, over some time, in stages, or again and
  again. Phones that open a data session by themselves (`open_session_after`) now do so after the steps of the same
  moment, so a scenario can give another run than before.
- A step of a scenario can begin at a random time in a range, after or with another step, or when something happens in
  the run, such as the first handover. See [When a step begins](docs/scenarios.md#when-a-step-begins).
- Phones and groups can [vanish](docs/scenarios.md#phones-that-vanish) without a word, as with an empty battery, and join
  again, with the new step `vanish`. The gNB and the core notice it by themselves, and the event tables tell such a phone from
  one that left. `scenarios/dead-battery.yaml` shows it.
- Several steps can change the policy of a slice or of all phones, or take a slice away, at the same time. The newest one counts.
- A [skill](docs/ai-agents.md) teaches AI agents, such as Claude Code, Codex, Gemini CLI and Kiro, to use Rusty Core from the
  command line. It is in `skills/rusty-core`, and in the archive of each release.
- **Breaking:** the events of a run have the new kind [`step`](docs/datasets.md#events), for each step that begins or is
  undone, and it is the cause of what nodes do then. The `timeline` has no `started` row and no timers any more. In
  the control API, steps are events of their own and `NODE_KIND_TIMELINE` is gone. `serve` limits how often phones
  do a step in one run. The same scenario gives other bytes than before.
- In the web console, a line of the network opens a window with its messages, which can be saved for Wireshark.
- The web console says what is wrong with a recording that is damaged, or made to be too much for a browser, and does not freeze.
- The web console opens a run in which something goes wrong on a phone that a fault strikes, and shows in the list where a lost
  message was going.
- In the web console, *Why it happened* says how strong a phone heard its gNB when it asked for another one, and takes
  what repeats, such as a timer, as one line.
- One command installs, updates and removes Rusty Core on Linux, without root. See [Installing](docs/install.md). The readme and
  the landing page use it, and the quick start uses a released program too, so nobody has to build Rusty Core to try it.
  [Building it yourself](CONTRIBUTING.md#build-and-run) is described for contributors.
- A network can have [several UPFs and servers](docs/scenarios.md#upfs-and-servers), with the new keys `upfs` and `servers` in
  the section `network`. Each phone uses a UPF that reaches its gNB, and `server` of a `ping` or a group says which
  server it is for. In the events of a run with `upfs`, the message `CreateSmContext` also names the `gnb`.
- With several UPFs, `slices` and `weight` of each one and `upf_choice` in the section `network` decide
  [which one a data session gets](docs/scenarios.md#upfs-and-servers). The SMF reports `UpfChosen` with the reason, or `NoUpf`.
- `sim` names the UPF that the SMF lost or cannot use, and says why.
- A phone proves to its new gNB after a handover that it has the right key, so a mistake of the core with these keys
  shows. A new way to [misbehave](docs/scenarios.md#misbehaving-phones), `take_over`, tries to get the connection of
  another phone. In the events of a run, `HandOver` has a `command`, `Arrive` has a `code`, and the message `NewKey` on
  the radio is new. A gNB reports `ArrivalRefused` for a phone without the key.
- Phones, groups and steps, such as faults, can be [added to a run](docs/control-api.md) of `serve` while it plays,
  also 20 more phones like those of a group that it has. Whatever follows from it has it as its cause, and a saved
  run repeats it.
- A run that `serve` or the core in a browser pauses in real time keeps the time that passed since its last event.
- If a phone moves to another gNB before a message of the AMF has reached it, and its old gNB says so with a NAS Non
  Delivery Indication, the AMF sends the message again through the new gNB. Before, it reported the indication as
  `Unreadable`.
- The new command `call` makes every call of the [control API](docs/control-api.md) from the command line,
  one at a time for scripts or as a prompt, on this machine or another. See [Command line](docs/control-api.md#command-line).
- `Step` of the [control API](docs/control-api.md) can go on by a number of `messages`.
- Speeds of `play` go from 0.001 to 1000 now, as in the control API. Before, any speed above zero worked.
- The PCF can also limit how much all data sessions of a phone may use together, with
  [`phone_rate`](docs/scenarios.md#policies-that-change) in a step with `change_policy`. In the events of a run,
  `PhonesLimited` and `LimitEnded` of the PCF, `PhoneLimited` of a gNB, and `LimitChanged`, `LimitNotChanged` and
  `NoPolicy` of the AMF are new.
- The core tells gNBs that all data sessions of a phone together may use 1 Gbit/s each way, in every scenario and with
  the command `run`. Before, it told them nothing, which a gNB of another vendor may refuse, and after that a handover
  said 4 Tbit/s.
- When the SMF or the AMF restarts, the other functions notice it at the next contact and drop the sessions and
  phones that it lost. Before, they kept them, a phone could go on sending into a session that nobody served, and
  two phones could have the same address. See [Faults](docs/scenarios.md#faults). In the events of a run,
  `PeerRestarted` of the AMF, the SMF, the UDM and the PCF, the message `SessionReleased` on the radio and
  the field `recovery_time` in messages between the core functions are new.
- The first data session after a restart of the UPF is no longer refused. It opens 5 seconds later, or at once at another
  UPF that reaches the gNB. That one also takes it if the first UPF does not answer. In the events of a run,
  `DataSessionWaits` of the SMF is new.
- When the UPF does not know the tunnel of a session any more, the gNB lets the session go and tells the core with
  the new message `PduSessionResourceNotify`. So the first packet after a restart of the UPF is enough to find out.
- A message between core functions that arrives late does not undo what a later one did, and a copy does nothing.
  Before, a late request could end a good data session, bring old limits back, or send packets to the old gNB after a
  handover, without the phone knowing. In the events of a run, the SMF can answer `LateOverlappingRequest` and
  `TimedOutRequest`, the AMF `TimedOutRequest`, and `N1N2MessageTransfer` names the `context`.
- On a machine with more than one processor, recording hardly slows a core in real time, and recorded simulations take up to
  40% less time. Only at the highest speed does recording [still cost](docs/performance.md#recording-in-real-time) a quarter
  of it or more. If `run` gets more events than it can record, it waits, as before. With the new key `allow_gaps: true` under
  `capture`, it goes on, and [`missing`](docs/datasets.md#repeat-a-run) in the manifest says which events are not there.
- A phone that updates its registration or registers again while a slice is away gets the slice when it is back, or in an
  area that has it.
- A data session in a slice that a phone lost ends at once, also if the phone updates its registration twice in a row.
  Before, the phone could keep it for 16 seconds, and got no answer in it.
- A phone that asks for service while it is handed over learns which slices changed meanwhile. If it does that or updates its
  registration then, its gNB learns a new rate limit too. Before, both waited for the next change.
- When messages about [slices that go away](docs/scenarios.md#slices-that-go-away) are lost, the AMF tells the NSSF again
  which slices its gNBs have, and asks a connected phone again that did not confirm its slices. The NSSF forgets what an
  AMF had when its last gNB is gone, and a gNB learns the new slices of a phone that is connected.
- The core repeats a request to the AUSF, the UDM or the NSSF that nobody answers during a registration.
  So one lost message between them delays a phone by 1 or 2 seconds, where it kept it away for 12
  minutes. A scenario with such faults gives another run.
- `sim` tells everything in words, also what it showed as the inside of the program before. A phone that asks for nothing
  for a minute after five requests without an answer now says so. In the events, the reason is then
  `Pausing`. It was `NoUserPlane` for pings and traffic, and `NoAnswer` for data sessions.
- Each run of the [control API](docs/control-api.md#calls) has limits of its events, its real time and its memory, besides that of its
  phones. `limits` in `CreateRun` and `RestoreRun` asks for stricter ones, and in the configuration of `serve` it sets the highest.
  `sim`, `batch`, `play`, `restore` and `fork` have [options](docs/scenarios.md#limits) for the same, such as `--max-events`.
- The manifest of a recording that ended because of a limit [says which one](docs/datasets.md#runs-with-limits), also one of `run`
  that got too large.
- A phone keeps its connection and its data sessions if the message with which it connects comes twice, and if it asks for
  service during a handover. After a handover, the new gNB no longer keeps sessions that ended or stayed behind.
  A scenario with such faults gives another run.
- A phone whose data session ends while it goes to another gNB over Xn learns it as soon as it is there. Before, it could
  lose its connection, and kept the session for 16 seconds. A gNB now gives every message back to the core that it cannot
  deliver, because the phone has left or is lost. If a phone opens a data session at that moment, it gets it 2 seconds
  later at the new gNB, and not after 16.
- A gNB that restarts goes on counting where it stopped. Before, a late message for one phone could reach another one, or
  end its connection.
- If the network closes a data session while the phone updates its registration, the phone learns it 2 seconds later, and
  no longer after 16.
- A step of a scenario can send phones to a place or let them [move in another way](docs/scenarios.md#moving-phones-during-a-run)
  with `move`, and have their gNB hand them over to another one with `hand_over`. `scenarios/on-the-move.yaml` shows both.
- A phone that left, was refused or should register again ends its connection by itself after 10 seconds, if it misses
  that the network has ended it, or as soon as it connects to another gNB. A phone that should register again does not
  do so while it has a data session that can carry packets. In the events of a run, its timer `PowerOff` is now
  `Release`, and the timer `ReleaseForUpdate` of a phone that should register again is new.
- A phone that is refused in one tracking area and can go to another keeps the data sessions that it is told to open
  meanwhile, and opens them once it is registered there. Before, it dropped them.
- A gNB does not report an unexpected message any more if a phone ends a connection that has already ended.
- The phones of a group can have different [profiles](docs/scenarios.md#profiles), in exact shares, and a step can be for the phones
  with one of them. A recording has the new table [`phones`](docs/datasets.md#phones), which says what each phone is. `area` and
  `points` are now keys of the group, next to `mobility`, and `validate` gives hints about a file that is valid.
- **Breaking:** a group can have [several streams of traffic](docs/scenarios.md#traffic) at the same time, such as one for
  each app, so `traffic` holds names now. Times, sizes and rates can be random, for each phone or for each burst,
  also with an exponential or a log-normal distribution. A burst can be a size or a rate instead of a number of packets, and a stream can use a data
  session that the timeline opens. `every` is exact now, `timing` is gone, and packets have at least 40 octets
  and no longer 32. `rusty-core validate` says what to write instead. The same scenario gives other bytes than before.
- Servers can send to phones by themselves, in a stream without `uplink`, and so [wake up](docs/scenarios.md#quiet-phones) phones that
  sleep. The new [`apps.yaml`](scenarios/apps.yaml) shows it.
  The last line of a run says how many packets were dropped because too many waited for a phone that slept.
- **Breaking:** in the events of a run, traffic has the name of its `stream` and its data session, and each stream has a UDP
  port of its own. `StartTraffic` is gone, because traffic belongs to the phone and starts with the data session. New are
  `TrafficOrdered` and the timer `Push` of a data network.
- Packets of traffic have numbers, with which phones notice those that come twice. They report them as `TrafficRepeated`, and
  the last line of a run says how many there were. Before, they counted as received.
- Fixed: a phone that comes back from sleep just when packets for it arrive no longer loses what it sends first.
- The table [`phones`](docs/datasets.md#phones) of a recording says which times, sizes and rates each phone drew once for its
  traffic.
- A run to which somebody added phones or faults through the control API can be recorded: save it, then use `restore` or
  `fork`, or `Core.record` in a browser. [The dataset](docs/datasets.md#runs-that-somebody-changed) has everything that was added.
- The web console explains the parts of a network, such as the AMF and the UPF, and its lines and signs under *What is what*.
- The SMF tells gNBs to encrypt the packets of phones on the radio and to protect them against changes, also after a
  handover (TS 33.501 §6.6.1). A gNB that cannot do that refuses the data session, also a gNB of another vendor
  at `run`. The new key [`user_traffic`](docs/scenarios.md#protection-of-packets) makes that weaker, and with
  `cannot_protect` a simulated gNB cannot do it. In the events of a run, `SessionSetUp` of a gNB says what was `wanted` and
  what is `protected`. The same scenario gives other bytes than before.
- **Breaking:** the [exit code](docs/command-line.md#what-they-have-in-common) says whether trying again can help. It is 3
  instead of 1 if a run of `sim`, `play`, `restore`, `fork` or `batch` failed. It is 2 instead of 1 if the directory exists
  already, or if the scenario, snapshot or configuration is wrong, also for `validate`, `run` and `serve`. `call` is as it
  was. A script that only asks whether it is 0 needs no change. One that looks for 1 to find failed runs has to look for 3.
- An error that nobody reads, for example behind `2>&1 | head -1`, no longer ends the program with a panic and the exit code 101.
- `sim` has the new option `--seed`, which takes the place of the seed in the file.
- `sim` gives a recording [its name only once it is complete](docs/scenarios.md#run), so what a killed run left is no longer in
  the way of the next.
- The archives and the container image have all license, notice and copyright texts of the crates in the program, in `THIRD-PARTY-CRATES.txt`.
  A few were missing, and `MIMALLOC.txt` is part of it now. The [core for a browser](docs/browser.md) comes with such files too.
- A page that uses [the core in a browser](docs/browser.md) and never records loads 12% less. The first recording loads the
  recorder, which is now `recorder.js` with a wasm file of its own, so serve all files that `scripts/build-browser.sh` makes.

### Breaking changes

- **scenario:** give phones several streams of traffic with random sizes and times ([#995](https://github.com/aruizrab/rusty-core/pull/995))
- make single runs easy to start from other programs ([#989](https://github.com/aruizrab/rusty-core/pull/989))
- write everything that happens in one timeline ([#810](https://github.com/aruizrab/rusty-core/pull/810))

### Features

- **scenario:** move phones and hand them over during a run ([#1016](https://github.com/aruizrab/rusty-core/pull/1016))
- give runs limits of events, time, memory and recordings ([#1021](https://github.com/aruizrab/rusty-core/pull/1021))
- **gnb:** send packets of a phone through both of its gNBs ([#1004](https://github.com/aruizrab/rusty-core/pull/1004))
- **console:** explain the parts, lines and signs of a network ([#993](https://github.com/aruizrab/rusty-core/pull/993))
- record runs to which something was added ([#1001](https://github.com/aruizrab/rusty-core/pull/1001))
- **scenario:** give the phones of a group different profiles ([#991](https://github.com/aruizrab/rusty-core/pull/991))
- **run:** warn when N2 and N3 to other machines are open ([#999](https://github.com/aruizrab/rusty-core/pull/999))
- **smf:** tell gNBs to protect user packets on the radio ([#1009](https://github.com/aruizrab/rusty-core/pull/1009))
- phones and groups can vanish and join again ([#985](https://github.com/aruizrab/rusty-core/pull/985))
- **scenario:** keep devices that are not allowed out of a network ([#974](https://github.com/aruizrab/rusty-core/pull/974))
- **gnb:** let two gNBs serve a phone together ([#888](https://github.com/aruizrab/rusty-core/pull/888))
- **ops:** protect N2 and N3 to other machines with IPsec ([#972](https://github.com/aruizrab/rusty-core/pull/972))
- **console:** say why a phone was handed over, without a list of timers ([#958](https://github.com/aruizrab/rusty-core/pull/958))
- run batches on servers and Kubernetes with files to copy ([#962](https://github.com/aruizrab/rusty-core/pull/962))
- **scenario:** start steps at random times or when something happens ([#912](https://github.com/aruizrab/rusty-core/pull/912))
- **run:** warn when phones can reach real networks ([#807](https://github.com/aruizrab/rusty-core/pull/807))
- prepare links that can fill up, which no scenario can set yet ([#943](https://github.com/aruizrab/rusty-core/pull/943))
- **gnb:** prepare cells that can fill up, which no scenario can set yet ([#852](https://github.com/aruizrab/rusty-core/pull/852))
- say in every dataset whether it is valid ([#711](https://github.com/aruizrab/rusty-core/pull/711))
- choose a UPF by place, slice and weight, and say why ([#889](https://github.com/aruizrab/rusty-core/pull/889))
- control a live core from the command line ([#894](https://github.com/aruizrab/rusty-core/pull/894))
- call a program of the user after each dataset of a batch ([#898](https://github.com/aruizrab/rusty-core/pull/898))
- **scenario:** spread steps over many phones ([#833](https://github.com/aruizrab/rusty-core/pull/833))
- split a batch over several machines ([#708](https://github.com/aruizrab/rusty-core/pull/708))
- **codec:** read and write flows with a guaranteed rate ([#887](https://github.com/aruizrab/rusty-core/pull/887))
- **control:** add phones and faults to a live run ([#853](https://github.com/aruizrab/rusty-core/pull/853))
- install a release with one command ([#872](https://github.com/aruizrab/rusty-core/pull/872))
- let a network have several UPFs ([#817](https://github.com/aruizrab/rusty-core/pull/817))
- offer a skill that teaches AI agents the command line ([#804](https://github.com/aruizrab/rusty-core/pull/804))
- show the messages of a line in the web console, and save them for Wireshark ([#837](https://github.com/aruizrab/rusty-core/pull/837))
- **core:** let phones prove a handover with their keys ([#825](https://github.com/aruizrab/rusty-core/pull/825))
- limit how much whole phones may use together during a run ([#680](https://github.com/aruizrab/rusty-core/pull/680))
- **site:** open the web console from the landing page ([#688](https://github.com/aruizrab/rusty-core/pull/688))

### Fixes

- phones notice by themselves that the network has ended their connection ([#1012](https://github.com/aruizrab/rusty-core/pull/1012))
- **ops:** bring IPsec links back in seconds after the core's machine crashes ([#1020](https://github.com/aruizrab/rusty-core/pull/1020))
- ship the licenses of all code in the website and the releases ([#979](https://github.com/aruizrab/rusty-core/pull/979))
- keep connections and sessions when a message comes twice or a handover ends unusually ([#987](https://github.com/aruizrab/rusty-core/pull/987))
- **smf:** let no late request undo a later one ([#950](https://github.com/aruizrab/rusty-core/pull/950))
- **amf:** send what waited for a handover that a request ends ([#953](https://github.com/aruizrab/rusty-core/pull/953))
- tell everything in words in the output of sim ([#944](https://github.com/aruizrab/rusty-core/pull/944))
- **console:** open a run where a fault is seen, and show where lost messages go ([#948](https://github.com/aruizrab/rusty-core/pull/948))
- **amf:** give a phone the slice back that it could not ask for ([#925](https://github.com/aruizrab/rusty-core/pull/925))
- **gnb:** let sessions go that the UPF has lost ([#926](https://github.com/aruizrab/rusty-core/pull/926))
- **console:** end damaged and hostile recordings with a message ([#886](https://github.com/aruizrab/rusty-core/pull/886))
- let phones register although a message in the core is lost ([#707](https://github.com/aruizrab/rusty-core/pull/707))
- **smf:** let the first session after a UPF restart wait ([#910](https://github.com/aruizrab/rusty-core/pull/910))
- **amf:** repeat lost slice reports and tell gNBs of new slices ([#908](https://github.com/aruizrab/rusty-core/pull/908))
- **core:** drop what a restarted function lost ([#705](https://github.com/aruizrab/rusty-core/pull/705))

### Performance

- load a recorder in the browser only when a page records ([#1015](https://github.com/aruizrab/rusty-core/pull/1015))
- make the core for browsers 1% smaller ([#1008](https://github.com/aruizrab/rusty-core/pull/1008))
- record simulated runs 5 to 10% faster ([#952](https://github.com/aruizrab/rusty-core/pull/952))
- make the core for browsers 8% smaller ([#914](https://github.com/aruizrab/rusty-core/pull/914))
- record on a second processor instead of slowing the core ([#662](https://github.com/aruizrab/rusty-core/pull/662))

## [0.3.0] - 2026-12-28

Phones now move between gNBs, and sleep until something happens. Radios and phones from outside can use the core in real
time, other programs can control simulated runs, and a run can be paused, saved and continued.

**If you used 0.2.0:** this version reads the same scenario files. They give other runs than before, as with every new
version. Scripts that read recordings may need changes:

- There is no `events.jsonl` unless you ask for it. The next list begins with how.
- What belongs to the challenge of 5G-AKA has moved: in `GenerateAuthDataResponse` from `result.Ok.vector` to
  `result.Ok.vector.FiveGAka`, and in `AuthenticateResponse` from `result.Ok` to `result.Ok.method.FiveGAka`.
- The reason `NotConnected` of `PingNotSent` and `BurstNotSent` is gone, because a phone without a connection now asks for
  one. If it still cannot send, the reason says what else is missing: mostly `NotRegistered`, `NotOpen` for a data
  session that is not open, or the new `NoUserPlane` for one without a user plane at that time.
- The AMF numbers its phones from 1 and not from 0.
- A gNB answers a phone without a connection with `NoConnection` on the radio, and no longer with `Release`.

**The next version** will need changes in scenario files. It brings `format: 2`, in which everything that happens in a run
is a step with a name in one `timeline`, and refuses `format: 1`. For each place in an old file, `rusty-core validate`
will then say what to write instead. [ADR 20](docs/adr/0020-one-timeline.md#files-of-format-1) has the whole list.

Everything that is new or different:

- **Breaking:** a run writes its events only as `events.parquet`, and no longer as `events.jsonl` too, because JSONL
  took most of the space and time of a recording. To get it back, add
  [`tables: [parquet, jsonl]`](docs/datasets.md#events) to `capture` in the scenario, or in the configuration of
  `run`. `[jsonl]` alone works as well.
- `compose.yaml` has a profile with PacketRusher too. With it and with the one of UERANSIM, phones now reach a server and
  public addresses through the core, and no longer only a simulated host.
- The AMF numbers its phones from 1 and not from 0, because UERANSIM cannot use 0. In the events and captures of
  a run, the number that the AMF gives to a phone is one higher than with version 0.2.0.
- The new command `run` runs the core in real time for radios and phones outside, such as UERANSIM and
  PacketRusher, on Linux. Before others can reach it, read
  [who may attach](docs/run.md#who-may-attach).
- Each release has a [container image](docs/container.md), `ghcr.io/aruizrab/rusty-core`, with signed provenance.
- The new command `play` runs a scenario step by step, message by message or in real time, and `save`
  in it writes a snapshot. `restore` goes on from one and gives the same dataset as a run that never
  stopped. `fork` does so as a new run, whose dataset names its parent. See
  [Playing](docs/playing.md).
- The new command `serve` offers runs to other programs over gRPC and REST: they start a scenario,
  play, pause and step through it, save, restore and fork it, and read its state and events while
  it runs. It listens on this machine only, unless it has a TLS certificate, and every call needs
  a token. See
  [The control API](docs/control-api.md).
- Phones can prove who they are with EAP-AKA' instead of 5G-AKA, with the new key
  [`authentication`](docs/scenarios.md#format) of a phone or group. In the events of a run, the challenge of 5G-AKA in
  `GenerateAuthDataResponse` and `AuthenticateResponse`, and what is expected as its answer, are now inside of `FiveGAka`.
  `EapChallengeRefused` of a phone and the messages `ContinueEap` and `ContinueEapResponse` are new.
- A web console plays a recorded run on a drawing of its network, message by message, and shows what happened to each
  phone and why, in the browser and without a server. gNBs with a position and moving phones are on a map, with the average signal
  around each gNB and the handovers of the phone that is followed. For that, the `started` row of such a gNB now has [its `antenna`](docs/datasets.md#where-phones-are).
  It also runs scenarios itself, on a core in the browser that plays, pauses and steps with it. It is published
  [below the landing page](https://aruizrab.github.io/rusty-core/console/). See [Web console](docs/console.md).
- A landing page presents the project and runs a small network in the browser, in which visitors can lose
  messages and restart functions. See [Landing page](docs/landing-page.md).
- Faults in messages have the new key [`skip`](docs/scenarios.md#faults), which lets some messages pass first. So a
  fault can hit one message of a procedure whose messages all happen at the same time.
- The core can be built for a browser, where it runs in a Web Worker, answers the control API and
  records datasets. See [Browser](docs/browser.md).
- Phones that lost their connection ask the network for it when they have something to send. In the
  events of a run, the reason `NotConnected` of `PingNotSent` and `BurstNotSent` is gone, and
  `NoUserPlane` is new. If a phone cannot send, the reason is now mostly `NotRegistered`, `NotOpen` or `NoUserPlane`.
- Phones with traffic therefore notice that the AMF restarted, and register again. A scenario with
  lost connections or restarts gives another run than with version 0.2.0.
- A phone that drops a data session because nobody answers its request to close it tells the AMF
  at once, and the core ends the session too. In the events of a run, `RegistrationUpdated` and `RegistrationUpdateFailed` are new.
- The phones of a group can stay at a place, follow a path or walk around, and choose their gNB by
  the signal. See [Movement](docs/scenarios.md#movement). They report where they are in the events of
  a run as `Measured`. Its numbers can be negative, unlike all others so far.
- Packets for a phone without a connection wait in the UPF, up to 32 messages for each session and
  64 MiB for all of them, and reach the phone once it is back. In the events of a run, `Buffered` (also for early packets of a phone that moves), `NotReported`
  and the reason `AllBuffersFull` of `Dropped` are new.
- The core pages a phone without a connection when packets for it arrive. New in the events of a run
  are `Paged` and `NotReached` of the AMF, `PhonePaged` of a gNB, `Paged` of a phone, and the messages
  `Listen`, `StopListening` and `Page` on the radio.
- A gNB with the new key `inactivity_timer` in the scenario ends the connection of a quiet phone, which
  then sleeps until it has something to send or the core calls it.
- A phone that loses its connection while it opens or closes a data session no longer gives up, but
  asks again on a new connection, also without an `inactivity_timer`. A scenario with lost connections
  or restarts therefore gives another run. The gNB answers a phone that has no connection with the
  new message `NoConnection` on the radio, where it sent `Release` before.
- A moving phone with a data session is handed over to a gNB that it hears clearly better, and its
  session goes on there. The key [`handover`](docs/scenarios.md#movement) of `radio` says when. Runs with
  moving phones therefore differ from before. If a handover fails, the gNB waits before it asks again, from
  1 second up to a minute. New in the events are `HandoverStarted`, `HandoverUnderWay`, `HandedOver`
  and `HandoverFailed` of the AMF, `HandoverRequested`, `HandoverFailed`, `PhoneSentAway`,
  `PhoneExpected`, `PhoneNotTaken`, `PhoneArrived` and `PhoneNotArrived` of a gNB, `HandedOver` and
  `NotArrived` of a phone, and the messages `HearsBetter`, `HandOver`, `Arrive` and `Arrived` on the
  radio.
- gNBs that are connected over Xn hand phones over directly, and the core hears of it afterwards.
  `HandoverRequested` of a gNB says in `path` whether it asked over `Xn` or `N2`. New are its event
  `PathSwitched`, and `HandedOver` and `PathNotSwitched` as the `reason` of `PhoneReleased`.
- Packets that reach the old gNB of a phone go on to the new one if the two are connected over Xn, so none get
  lost there. The new capture `xn-u.pcapng` holds them, and in the events of a run they are on `xn`.
  `TunnelNotEnded` of a gNB and the message `XnU` are new.
- gNBs without a connection over Xn pass such packets on through the UPF. A phone that is handed over through
  the AMF therefore loses none either, and the session of the UPF has a third pair of rules for up to 30 seconds.
  If the UPF is too slow for that, `NotForwarded` of the SMF says so.
- If a data session does not move with a phone to its new gNB, the phone now asks for its user plane when it needs it,
  instead of sending into nothing. The events name such sessions with `without`.
- A phone without a connection tells the core every hour that it is still there, and the core gives up one that is
  silent for longer. The new key [`periodic_update`](docs/scenarios.md#quiet-phones) of `network` sets another
  time, also for `run`. New in the events of a run is the `departure` `Silent` of `Deregistered`.
- A phone that comes to another tracking area updates its registration there, and then asks again for slices that were
  refused only in the old area. Before, the core could not reach it there while it slept.
- A moving phone that is rejected in one tracking area tries again in the next, and then keeps away from the first for
  12 hours. Before, it stayed silent for good.
- The last line of `sim` no longer counts phones as registered that the core has given up.
- Runs with many moving phones are about four times faster.
- `NotForwarded` of the SMF has the new reason `Unusable`: the new gNB or the UPF gave an address for forwarding that
  nobody can use.
- A phone that missed that its gNB let it go no longer sends into nothing. The gNB tells it with the first packet.
- Messages of a handover that name radio bearers are understood. Recordings of them keep everything but the keys, instead
  of only zeros.
- With `run`, what a phone sends right after it moved or opened a session is no longer lost. It waits in the UPF until
  the SMF has said at which gNB the phone is.
- SMF and UPF repeat a message over PFCP after half a second without an answer, then after longer pauses of up to
  3 seconds. Before, it was always 3 seconds, so a single lost message made a handover fail.
- After a handover, the AMF lets the old gNB forget the phone a second later than before, so that the last packets get
  through. `UeContextReleaseCommand` and `PhoneReleased` come later in the events of a run.
- During a handover, the AMF passes on how far the old gNB got with the packets of a phone (RAN Status Transfer). Our own gNBs do not
  send that.
- A dataset says for each interval and gNB how many handovers were prepared, agreed to and carried out, why
  others failed, and how long phones were on their way, with the names of
  [TS 28.552](docs/datasets.md#measurements).
- After a handover, the UPF tells the old gNB with a GTP-U end marker that no more packets come there. In the
  events of a run, `TunnelEnded` of a gNB is new. A gNB that has already forgotten the phone reports
  nothing. Before, a UPF refused a request for an end marker.
- The last line of a run says how many packets were lost because a phone had just left for another
  gNB. A run does not fail because of them.
- The new command [`batch`](docs/scenarios.md#many-at-once) runs many scenarios and seeds side by side, on all
  processors. The released binaries use the memory allocator mimalloc, so that they gain from more
  processors too.
- Phones can ask for slices, with the new key [`requested_slices`](docs/scenarios.md#format) in the scenario. The
  core tells each phone which of them it may not use and why. In the events of a run, `SlicesRefused` is new.
- A network slice selection function (NSSF) can choose the slices of phones. With the new key
  [`nssf`](docs/scenarios.md#slices-that-go-away) in the scenario, slices go away and come back during a run. In the
  events of a run, the interface `nnssf`, the node `nssf` and the events `SlicesAvailable` and `BetterServedBy` of the
  AMF are new.
- When a slice goes away or comes back, the core tells the registered phones, and their data sessions in a slice that
  went away end. In the events of a run, `SlicesChanged` of a phone, and `SlicesChanged` and `SlicesNotConfirmed` of
  the AMF are new.
- A policy control function (PCF) can decide how much data sessions may send and receive, and how they are treated.
  With the new key [`pcf`](docs/scenarios.md#policies-that-change) in the scenario, that changes during a run, also
  for open data sessions. In the events of a run, the interface `npcf`, the node `pcf`, `SessionChanged` of a phone,
  and `DataSessionChanged` and `DataSessionNotChanged` of the SMF are new.
- gNBs whose phones can move between them connect to each other over Xn. `capture` and `faults` in a
  scenario know the new interface `xn`, and the key [`xn`](docs/scenarios.md#movement) of a gNB says to
  which others it connects. New in the events of a gNB are `XnSetUp`, `XnRefused`, `XnNotSetUp`,
  `XnNotAnswered`, `XnUndecodable` and `ReportedByGnb`.
- Releases are signed in a run on `main` instead of one for their tag. Before, whoever could push to the
  repository could have signed a release of other code. So the command that
  [checks a download](README.md#download-and-verify) has changed. Version 0.2.0 keeps its old one.

### Breaking changes

- write events only as Parquet unless a scenario asks for JSONL ([#568](https://github.com/aruizrab/rusty-core/pull/568))

### Features

- run a network in the web console, on a core in the browser ([#801](https://github.com/aruizrab/rusty-core/pull/801))
- **control:** step, save, restore and fork through the control API ([#710](https://github.com/aruizrab/rusty-core/pull/710))
- **core:** notice silent phones and find those in another area ([#661](https://github.com/aruizrab/rusty-core/pull/661))
- show phones, coverage and handovers on a map ([#696](https://github.com/aruizrab/rusty-core/pull/696))
- offer the control API over gRPC and REST ([#542](https://github.com/aruizrab/rusty-core/pull/542))
- move and zoom the network with two fingers ([#674](https://github.com/aruizrab/rusty-core/pull/674))
- make the 3D design the landing page ([#641](https://github.com/aruizrab/rusty-core/pull/641))
- change the policy of open data sessions during a run ([#621](https://github.com/aruizrab/rusty-core/pull/621))
- **run:** run a core for outside radios from released programs ([#624](https://github.com/aruizrab/rusty-core/pull/624))
- play a recorded run on a drawing of its network ([#632](https://github.com/aruizrab/rusty-core/pull/632))
- **core:** tell phones and gNBs what did not move in a handover ([#644](https://github.com/aruizrab/rusty-core/pull/644))
- **core:** lose no packets in a handover through the core ([#608](https://github.com/aruizrab/rusty-core/pull/608))
- show a recorded run in the web console ([#601](https://github.com/aruizrab/rusty-core/pull/601))
- phones and gNBs follow a change of an open data session ([#612](https://github.com/aruizrab/rusty-core/pull/612))
- publish a container image with each release ([#587](https://github.com/aruizrab/rusty-core/pull/587))
- **run:** end a recording at a size, and let only the user open it ([#563](https://github.com/aruizrab/rusty-core/pull/563))
- **core:** forward packets to the new gNB in a handover over Xn ([#603](https://github.com/aruizrab/rusty-core/pull/603))
- publish a landing page that runs the core ([#588](https://github.com/aruizrab/rusty-core/pull/588))
- **core:** tell the old gNB after a handover that nothing more comes ([#595](https://github.com/aruizrab/rusty-core/pull/595))
- tell phones when their slices change, and end sessions in lost ones ([#549](https://github.com/aruizrab/rusty-core/pull/549))
- **dataset:** measure the handovers of each gNB ([#551](https://github.com/aruizrab/rusty-core/pull/551))
- run the core in a browser ([#543](https://github.com/aruizrab/rusty-core/pull/543))
- let an NSSF choose slices, which can go away and come back ([#511](https://github.com/aruizrab/rusty-core/pull/511))
- **control:** answer the control API without a network ([#469](https://github.com/aruizrab/rusty-core/pull/469))
- hand phones over between gNBs over Xn ([#501](https://github.com/aruizrab/rusty-core/pull/501))
- authenticate phones with EAP-AKA' ([#517](https://github.com/aruizrab/rusty-core/pull/517))
- run many scenarios and seeds side by side ([#482](https://github.com/aruizrab/rusty-core/pull/482))
- play a scenario step by step or in real time, and save and fork it ([#476](https://github.com/aruizrab/rusty-core/pull/476))
- **run:** let Prometheus ask a live core for its measurements ([#491](https://github.com/aruizrab/rusty-core/pull/491))
- let phones ask for slices and learn which are refused ([#474](https://github.com/aruizrab/rusty-core/pull/474))
- connect gNBs to each other over Xn ([#462](https://github.com/aruizrab/rusty-core/pull/462))
- run the core in a container, also with UERANSIM ([#461](https://github.com/aruizrab/rusty-core/pull/461))
- **n6:** let phones use TCP to real networks without a TUN device ([#423](https://github.com/aruizrab/rusty-core/pull/423))
- **playback:** pause, step, save and fork a simulated run ([#465](https://github.com/aruizrab/rusty-core/pull/465))
- **codec:** encode and decode the messages between gNBs (XnAP) ([#447](https://github.com/aruizrab/rusty-core/pull/447))
- **core:** follow a phone that moved between gNBs over Xn ([#443](https://github.com/aruizrab/rusty-core/pull/443))
- **gnb:** hand moving phones over to the gNB that they hear best ([#440](https://github.com/aruizrab/rusty-core/pull/440))
- **amf:** hand phones over to another gNB over N2 ([#437](https://github.com/aruizrab/rusty-core/pull/437))
- **smf:** move the tunnel of a session in an N2 handover ([#435](https://github.com/aruizrab/rusty-core/pull/435))
- **codec:** read and write the messages of an N2 handover ([#432](https://github.com/aruizrab/rusty-core/pull/432))
- let quiet phones fall asleep ([#430](https://github.com/aruizrab/rusty-core/pull/430))
- call a phone when packets for it arrive ([#427](https://github.com/aruizrab/rusty-core/pull/427))
- keep packets for a phone without a connection ([#422](https://github.com/aruizrab/rusty-core/pull/422))
- let groups of phones move and choose their gNB by the signal ([#421](https://github.com/aruizrab/rusty-core/pull/421))
- **run:** let phones reach real networks through a TUN device ([#403](https://github.com/aruizrab/rusty-core/pull/403))
- **ue:** update the registration when a phone dropped a data session ([#400](https://github.com/aruizrab/rusty-core/pull/400))
- **ue:** send pings and traffic after a phone lost its connection ([#395](https://github.com/aruizrab/rusty-core/pull/395))
- **run:** let phones reach real networks with pings and UDP ([#391](https://github.com/aruizrab/rusty-core/pull/391))
- **core:** bring the user plane back when a phone asks for it ([#392](https://github.com/aruizrab/rusty-core/pull/392))
- **run:** leave identities and user packets out of recordings ([#386](https://github.com/aruizrab/rusty-core/pull/386))
- **core:** take the user plane down when a connection ends ([#380](https://github.com/aruizrab/rusty-core/pull/380))
- **run:** limit what strangers can make the AMF remember ([#383](https://github.com/aruizrab/rusty-core/pull/383))
- **run:** decide which gNBs may attach ([#378](https://github.com/aruizrab/rusty-core/pull/378))
- **core:** let idle phones ask for service ([#375](https://github.com/aruizrab/rusty-core/pull/375))
- run the core in real time for outside radios, not in released programs yet ([#371](https://github.com/aruizrab/rusty-core/pull/371))
- **radio:** model how well phones hear each gNB ([#367](https://github.com/aruizrab/rusty-core/pull/367))
- **crypto:** derive the keys for handovers ([#358](https://github.com/aruizrab/rusty-core/pull/358))

### Fixes

- let the radio of UERANSIM wait until the core listens ([#839](https://github.com/aruizrab/rusty-core/pull/839))
- **run:** refuse radios that pretend to have an allowed address ([#678](https://github.com/aruizrab/rusty-core/pull/678))
- say when the core of a page cannot start ([#606](https://github.com/aruizrab/rusty-core/pull/606))
- **run:** withstand strangers and floods better ([#615](https://github.com/aruizrab/rusty-core/pull/615))
- **amf:** tell a phone its slices again if its answer was lost ([#602](https://github.com/aruizrab/rusty-core/pull/602))
- sign releases only in a run on main ([#562](https://github.com/aruizrab/rusty-core/pull/562))
- **ue:** accept EAP-AKA' from a network that offers more functions ([#546](https://github.com/aruizrab/rusty-core/pull/546))
- **core:** bring a session back whose setup message was lost ([#534](https://github.com/aruizrab/rusty-core/pull/534))
- **run:** limit what one client can ask of the page for Prometheus ([#530](https://github.com/aruizrab/rusty-core/pull/530))
- leave no directories when a recording cannot start ([#523](https://github.com/aruizrab/rusty-core/pull/523))
- **amf:** never give a phone the number 0 ([#506](https://github.com/aruizrab/rusty-core/pull/506))
- **sctp:** limit what one packet of a connected peer can cost ([#484](https://github.com/aruizrab/rusty-core/pull/484))
- **run:** limit what waits for slow gNBs by its size ([#481](https://github.com/aruizrab/rusty-core/pull/481))
- **ran:** let handovers cope with repeated messages and failures ([#452](https://github.com/aruizrab/rusty-core/pull/452))
- end a service request cleanly when a phone registers anew or gets no answer ([#413](https://github.com/aruizrab/rusty-core/pull/413))
- **run:** keep phones away from the gNBs and their tunnels ([#399](https://github.com/aruizrab/rusty-core/pull/399))
- **transport:** start again while the kernel closes old associations ([#357](https://github.com/aruizrab/rusty-core/pull/357))

### Performance

- **run:** do not describe messages that are not printed ([#645](https://github.com/aruizrab/rusty-core/pull/645))
- **n3:** ask for room for bursts, and measure how fast phones are ([#519](https://github.com/aruizrab/rusty-core/pull/519))
- **setup:** need a twelfth less memory for each phone ([#388](https://github.com/aruizrab/rusty-core/pull/388))
- **dataset:** record a run in less time ([#385](https://github.com/aruizrab/rusty-core/pull/385))

### Dependencies and build

- **browser:** make the core's download for browsers smaller ([#835](https://github.com/aruizrab/rusty-core/pull/835))
- run the tests in half the time ([#503](https://github.com/aruizrab/rusty-core/pull/503))

## [0.2.0] - 2026-12-26

The first release: a 5G core and its simulated phones and radios in one program, for Linux.
The same scenario and seed give the same run in the same version, byte for byte.

- Phones register with 5G-AKA, encrypted identities and protected signaling, open IPv4 data
  sessions, send traffic and leave again. AMF, SMF, UPF, AUSF and UDM serve them.
- A [scenario file](docs/scenarios.md) describes an experiment: groups of phones and their traffic,
  steps of single phones, faults, and phones that misbehave.
- `rusty-core sim` runs it, and can [record the run](docs/datasets.md): captures for Wireshark, every
  event as a table in JSONL and Parquet with labels for faults, and measurements after TS 28.552.
- 100,000 phones run and are recorded within our [targets for time and memory](docs/performance.md).
- Everything is simulated in one process. The core opens no sockets yet, so outside phones and
  radios cannot connect.

The [quick start](docs/quick-start.md) goes from here to a recorded run, and
[Download and verify](README.md#download-and-verify) shows how to check a file.

### Features

- **sctp:** choose user space or kernel SCTP at startup ([#344](https://github.com/aruizrab/rusty-core/pull/344))
- **dataset:** add a decrypted copy of the messages of phones to a run ([#337](https://github.com/aruizrab/rusty-core/pull/337))
- **sctp:** implement SCTP in user space, not used for N2 yet ([#338](https://github.com/aruizrab/rusty-core/pull/338))
- **dataset:** name the commit in the manifest and the version ([#321](https://github.com/aruizrab/rusty-core/pull/321))
- **dataset:** capture N1 by itself ([#315](https://github.com/aruizrab/rusty-core/pull/315))
- **dataset:** measure every run after TS 28.552 ([#309](https://github.com/aruizrab/rusty-core/pull/309))
- **dataset:** label what follows from a fault ([#292](https://github.com/aruizrab/rusty-core/pull/292))
- **ue:** simulate phones that misbehave ([#277](https://github.com/aruizrab/rusty-core/pull/277))
- **dataset:** write every event as JSONL and Parquet ([#245](https://github.com/aruizrab/rusty-core/pull/245))
- **amf:** limit what waits for a phone that changes its keys ([#274](https://github.com/aruizrab/rusty-core/pull/274))
- **sim:** inject faults into a run ([#272](https://github.com/aruizrab/rusty-core/pull/272))
- handle resets, errors and a lost association on N2 ([#264](https://github.com/aruizrab/rusty-core/pull/264))
- **gnb:** forget lost phones when N2 loses messages ([#261](https://github.com/aruizrab/rusty-core/pull/261))
- let the network release a data session ([#254](https://github.com/aruizrab/rusty-core/pull/254))
- **scenario:** give groups of phones their traffic ([#256](https://github.com/aruizrab/rusty-core/pull/256))
- **ue:** conceal the permanent identity ([#255](https://github.com/aruizrab/rusty-core/pull/255))
- **amf:** let phones leave the network ([#247](https://github.com/aruizrab/rusty-core/pull/247))
- **smf:** keep phone addresses apart and get them back ([#251](https://github.com/aruizrab/rusty-core/pull/251))
- **scenario:** describe groups of phones ([#244](https://github.com/aruizrab/rusty-core/pull/244))
- send a ping from a phone through the core ([#177](https://github.com/aruizrab/rusty-core/pull/177))
- **amf:** connect data sessions between phones, gNBs and SMFs ([#174](https://github.com/aruizrab/rusty-core/pull/174))
- **smf:** accept data sessions ([#165](https://github.com/aruizrab/rusty-core/pull/165))
- forward user packets in the UPF ([#171](https://github.com/aruizrab/rusty-core/pull/171))
- control the user plane with PFCP ([#162](https://github.com/aruizrab/rusty-core/pull/162))
- **ue:** open and close data sessions ([#159](https://github.com/aruizrab/rusty-core/pull/159))
- **amf:** let an SMF reach a phone and its gNB ([#156](https://github.com/aruizrab/rusty-core/pull/156))
- **codec:** read and write PFCP and GTP-U messages ([#139](https://github.com/aruizrab/rusty-core/pull/139))
- **codec:** read and write the messages of a data session ([#137](https://github.com/aruizrab/rusty-core/pull/137))
- recover from silence, collisions and lost messages in a registration ([#142](https://github.com/aruizrab/rusty-core/pull/142))
- run a simulated core in which a phone registers ([#149](https://github.com/aruizrab/rusty-core/pull/149))

### Fixes

- **dataset:** notice a new commit in repositories with reftable ([#347](https://github.com/aruizrab/rusty-core/pull/347))
- **dataset:** say exactly what differs in the decrypted copy of N1 ([#345](https://github.com/aruizrab/rusty-core/pull/345))
- **release:** give the SBOM a serial number so that it can be signed ([#332](https://github.com/aruizrab/rusty-core/pull/332))
- **ue:** open data sessions after a late registration ([#320](https://github.com/aruizrab/rusty-core/pull/320))
- **sim:** expect only answers and notices that can arrive ([#305](https://github.com/aruizrab/rusty-core/pull/305))
- **amf:** tell the SMF when a message for a phone could not be sent ([#279](https://github.com/aruizrab/rusty-core/pull/279))
- **ue:** doubt a refusal that has no protection ([#284](https://github.com/aruizrab/rusty-core/pull/284))
- **nas:** check the header of a session message before its content ([#278](https://github.com/aruizrab/rusty-core/pull/278))
- **sim:** expect no session of a phone that only starts to register ([#275](https://github.com/aruizrab/rusty-core/pull/275))
- **gnb:** release both phones when the AMF reuses a number ([#273](https://github.com/aruizrab/rusty-core/pull/273))
- **gnb:** repeat the setup until the AMF accepts or refuses ([#266](https://github.com/aruizrab/rusty-core/pull/266))
- **codec:** refuse PFCP elements that need a flag and have none ([#249](https://github.com/aruizrab/rusty-core/pull/249))

### Performance

- **dataset:** record 100,000 phones within the scale targets ([#293](https://github.com/aruizrab/rusty-core/pull/293))
- halve the memory of a run with many phones ([#268](https://github.com/aruizrab/rusty-core/pull/268))

[Unreleased]: https://github.com/aruizrab/rusty-core/commits/main
[0.11.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.11.0
[0.10.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.10.0
[0.9.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.9.0
[0.8.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.8.0
[0.7.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.7.0
[0.6.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.6.0
[0.5.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.5.0
[0.4.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.4.0
[0.3.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.3.0
[0.2.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.2.0
