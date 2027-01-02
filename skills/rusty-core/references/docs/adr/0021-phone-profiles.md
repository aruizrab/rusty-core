# 21. Profiles say what a phone is and does by itself

Date: 2026-12-28. Status: accepted. Built in [#716](https://github.com/aruizrab/rusty-core/issues/716) and the other
issues of its milestone.

## Context

The maintainer wants phones that [behave like real devices](https://github.com/aruizrab/rusty-core/issues/715): one
group that mixes several kinds in exact shares, ready-made kinds with fixed versions, habits, and different reactions
when something fails.

Today a group has one `device` out of three, or one kind of `traffic`, for the whole run. [ADR
20](0020-one-timeline.md) gives every event a step in the timeline. A thousand phones that each switch between resting
and browsing would need steps for each of them, so habits need another place.

## Decision

**What a phone would do by itself in an empty network is its profile. What happens to it, and what several phones do
together, is a step of the timeline.** So are coming, staying, leaving and vanishing. A step wins while it lasts, and
then the phone goes back to its habits.

```yaml
profiles:
  crossing:                                   # A preset with one value changed.
    preset: traffic_camera/1
    traffic: {video: {uplink: {rate: 6Mbps}}}
  resident:                                   # No preset.
    open_session_after: 1s
    behaviors:
      rest:   {lasts: 20min}
      stream: {lasts: 15min, traffic: {video: {every: 2s, uplink: {size: 1kB}, downlink: {rate: 4Mbps}}}}
    habits:
      always: {spend: {rest: "90%", stream: "10%"}}

groups:
  city:
    count: 1000
    first_supi: imsi-999700000001001
    gnbs: [west, east]
    profile: {resident: "70%", crossing: "20%", smart_meter/1: "10%"}
```

### Where a key belongs

| Place | Keys |
|---|---|
| Only the group or phone | How many and `real_packets` for a group, which identities, `gnbs`, the place (`area`, `points`, or `position` for a phone) |
| The profile | `open_session_after`, `traffic`, `behaviors`, `habits`, `early_or_late`, `mobility`, `on_failure`, and what later issues add about the device, such as how it [sleeps](https://github.com/aruizrab/rusty-core/issues/721) |
| Either | What concerns the subscriber: `subscription`, `authentication`, `requested_slices`, and `contract` ([ADR 23](0023-contracts.md)) or `slice`. Also `server`, because a preset can't know the servers of a network |

- **`profile` of a phone is one name. That of a group is a name, a list for equal parts, or names with shares** that
  add up to 100%. A name is a profile of the file, or a preset with its version. Names of the file's own profiles have
  no `/`.
- **A phone or group without `profile` can have the keys of a profile itself**, apart from `preset`. So a small file
  needs no section `profiles`. With `profile`, it can't have them. Whoever wants a preset with another value writes a
  profile.
- **A key about the subscriber is in the group or in its profiles, never in both.** `validate` refuses it even if only
  one of several profiles has it too. So nobody has to know which one would win.
- **The place is not in the profile**, because a preset can't know the map. `mobility` says how a phone moves:
  `model`, `speed` and `pause`. The group says where: `area` for `still` and `random_waypoint`, `points` for `path`,
  or both if its profiles need both. With a place, a profile without `mobility` stands still. `validate` refuses a
  group whose place does not fit one of its profiles, such as `path` without `points`. Without any place, phones
  always hear their gNB and `mobility` has no effect, and `validate` says so.

### The exact mix

Each phone gets a number from the seed and its permanent identity. The profiles take the phones in the order of these
numbers, in the order in which their names sort, each up to its rounded limit: with shares of 70 and 20%, the second
one ends after 90% of the phones, rounded to a whole phone.

- **No profile is off by a whole phone.** We tried that for groups of 1 to 300 phones, with six mixes and three seeds.
  An independent draw for each phone would mostly give 5 to 16 of 100 phones for a share of 10%.
- **One more phone changes the profile of few others**: at most as many as there are profiles, minus one.
- **A profile can get no phone** in a small group. `validate` says so, and does not refuse it.

A step chooses one kind with `profile` in `who`: `{of: city, profile: resident}`, a list of them, or `{profile:
resident}` for all phones that have it. It goes together with every other way to choose phones, and applies before
`share` and `count`. So `share: "10%"` is 10% of the residents. It works in `expect` too. An
[average](0020-one-timeline.md#averages) stays for whole groups: for another average, make another group.

### Traffic

`traffic` maps names to streams, which run at the same time, such as video and control of a drone. There is only this
form, in a profile and in a step. The name of a stream is in the dataset.

| Key of a stream | Says | If absent |
|---|---|---|
| `every` | Time from one burst to the next | Required |
| `first` | Time from the start of the stream to its first burst. `random` is a time within one `every`, drawn once by each phone | One `every` |
| `uplink` | What the phone sends in a burst | The host begins by itself ([#416](https://github.com/aruizrab/rusty-core/issues/416)) |
| `downlink` | What the host sends: an answer to `uplink`, or by itself without it | Nothing. One of the two is required |
| `session` | Number of the data session that it uses | 1 |
| `adapts_down_to` | The stream gets smaller when answers come late or not at all, down to this share of its size, such as `"25%"` ([#731](https://github.com/aruizrab/rusty-core/issues/731)) | `"100%"`, so it never adapts |

A burst is `{packets: 2, octets: 200}` as today, `{size: 500kB}`, which fills as many packets as it needs, or `{rate:
4Mbps}`, which is what this rate gives until the next burst. All of them count IP packets with their headers, as the
UPF does.

`every: 5s` is exactly 5 seconds, as in a step. `timing` goes away, because the next section covers it, and so does
the key `push` that [#416](https://github.com/aruizrab/rusty-core/issues/416) may bring first, because a stream
without `uplink` says the same.

### Who draws a value

| Written | Drawn |
|---|---|
| `{from: 2Mbps, to: 4Mbps}` in a profile, or in `traffic`, `mobility` or `speed` of a step | once by each phone, which then keeps it |
| `{one_of: {24h: "40%", 2h: "60%"}}` in the same places | once by each phone, with these chances, which add up to 100% |
| `{each_time: {from: 20, to: 200}}` | anew for each burst |
| `{from: 1min, to: 5min}` as `at`, `wait`, `for`, `average` or `by` of a step | once for the step, or for its round ([ADR 20](0020-one-timeline.md#random-values)) |
| What varies between runs | once for each run, in a form of its own ([#698](https://github.com/aruizrab/rusty-core/issues/698)) |

- **Any time, size, rate, speed or number in a profile can be a range or `one_of`**, but not shares and times of day.
- **`each_time` is for `every` and the numbers of a burst.** It holds a range, where each value has the same chance,
  or `{average: 5s}` for an exponential distribution, or `{median: 50kB, average: 500kB}` for a log-normal one: mostly
  small, with a few very large. `at_most` can cut the last two, which lowers the average a little.
- **`average` outside `each_time` is refused**, because it would look like a random time and be a fixed one.
- **These forms are not nested** in each other, apart from the range in `each_time`, and `average` has to be above
  `median`.
- **What can't be is refused, or cut if chance decides.** A burst has at most 10,000 packets, as today. A plain value
  or range beyond that is an error, and a draw of the last two forms is cut.

### Habits

A profile has either `traffic`, which it does all the time, or `behaviors`.

- **A behavior** has a name, `traffic`, and in `lasts` how long it takes on average. Without `traffic`, the phone
  rests.
- **`habits` divide the time.** Each part has a name and `spend`, with the share of the time for each behavior, which
  add up to 100%. A single part has no `from`. Several each say when they begin, as a time of day, and last until the
  next one. A profile with one behavior needs no habits.
- **The time of day comes from `starts_at: "06:00"`**, a new key of the scenario. Whoever uses `from` needs it, also
  through a preset, and `validate` says so. Steps still count from the start of the run.
- **`early_or_late: 30min`** lets each phone begin its day up to this much earlier or later than the file says, always
  by the same amount.
- **Random switching** is several behaviors in one part, and **a fixed schedule** is one behavior with 100% in each
  part. Both can be mixed. A behavior that has 100% wherever it appears needs no `lasts`. One that only steps use
  needs none either.

**Each phone does one behavior after the other, in turns.** The length of a turn is random, exponentially distributed
with the average `lasts`.

- When a part begins, the first turn is chosen by the shares of the time.
- When a turn ends, the next is chosen with weights of share ÷ `lasts`, because short ones have to come more often.
  The same behavior can come again, as a new turn, whose streams start over.
- A behavior with 100% of a part has a single turn, which takes the whole part, whatever its `lasts`.
- When the next part begins, the turn ends, and the phone chooses from the new shares. The start of the run counts as
  the start of the part that it falls into.

So the shares hold from the first moment of each part, not only after a while. We tried it with 60,000 phones, 70%
rest of 20 minutes, 20% browsing of 3 and 10% streaming of 15: after 0, 1, 5, 20 and 60 minutes, each share was within
0.3 points. If the first turn were chosen like the later ones, only 32% would rest at the start.

**Habits run on a clock of their own.** Which turn a phone is in follows from the seed, its identity, its profile and
the time since the start of the run. No step, fault or other phone changes it. They only decide whether it shows.

**A stream runs while its turn lasts and the phone has the data session that the stream uses.** When that becomes true
again, it starts over with `first`. A step does not change it, because it only hides the turn. So phones that come one
by one also send one by one, and a meter with `every: 24h` needs `first: random` if not all shall report at the same
time after a common start.

A stream with a long `every` in a short turn may never send, because it starts over in the next turn. `validate` says
so if its first burst comes later than the average `lasts`. `{each_time: {average: 30min}}` has no such problem: the
chance of a burst is the same at every moment, however long the turn.

### When a step begins and ends

From strongest to weakest:

1. **What is possible.** Without a data session there is no traffic.
2. **A step**, `change_traffic` or one that makes the phone misbehave, which lasts until the phone registers again.
   `change_traffic` takes `traffic`, with streams or `none`, or `behavior`, a name from the profile of everybody that
   `who` can choose, or else the file is refused. Meanwhile the habits go on hidden: what they would send is not sent,
   and nobody counts it as missing.
3. **The habits.**

- **After `for` or `undo`, a phone does what it would do at that moment without the step**: an earlier step that still
  holds, or else its habits. It is in the turn where it would be, and in the middle of its streams. So a step of a
  minute does not delay a daily report by a day.
- **Without `for`, a step stays**, also when the phone leaves and comes back, until another `change_traffic` or
  `resume_habits`.
- **`resume_habits` is a new word for phones** that ends every `change_traffic` before it. Unlike `undo`, it has a
  `who` and can spread: `calm: {after: show, wait: 5min, who: {step: show}, do: resume_habits, over: 5min}`.
- **A phone that left does nothing.** One that comes back does what a step that still holds says, or else its habits.
- **`move` replaces how and where a phone moves** until another `move`. Its `mobility` has the keys of a profile, with
  `area` or `points` next to it. Phones start from where they are, so `still` does not go there: `to` and `speed` say
  the same without a jump ([#667](https://github.com/aruizrab/rusty-core/issues/667)).

### Devices that misbehave by themselves

A behavior can have `misbehave` instead of `traffic`, for a device that is infected or broken:

```yaml
attack: {lasts: 2min, misbehave: {do: flood, every: 100ms}}
```

The words and keys are those of the steps, without `times`, because the turn says how long it goes on. The turn only
shows while the timeline wants the phone in the network. Each one writes the `Misbehaves` row of today, which labels
what follows. When it is over or something else ends it, the phone registers again, if the timeline still wants it
there. An attack at one certain moment is a step, so `change_traffic` cannot choose such a behavior.

### When something fails

How the 5G part of a phone tries again is fixed by 3GPP and the same for all
([#720](https://github.com/aruizrab/rusty-core/issues/720) lists the clauses). The app on top is free. `on_failure`
names a reaction, or takes one and changes values: `{like: stubborn, answer_within: 10s}`. Without `like`, all keys
have to be there that mean something for it, so `rest_for` not with `tries: unlimited`.

| Key | Says | `patient` | `stubborn` | `broken` |
|---|---|---|---|---|
| `answer_within` | How long the app waits for an answer | 10s* | 5s [b] | 10s* |
| `first_wait` | Time from then until it tries again | 1s [a] | 0s [b] | 50s [c] |
| `grows_by` | What each further wait is multiplied by | 2* | 1 | 1 |
| `longest_wait` | The wait does not grow beyond this. Never less than `first_wait` | 128s [a] | 0s | 50s |
| `random_part` | Share of each wait that is random, from nothing up to all of this part | `"50%"`* | `"0%"` | `"0%"` |
| `tries` | How often it tries before it gives up | 10* | `unlimited` | `unlimited` |
| `rest_for` | How long it then sends nothing in this stream, before it goes on with the planned bursts | 15min* | | |
| `each_try` | `send_again`, `reopen_session` or `restart_modem` | `send_again` | `send_again` | `restart_modem` [c] |
| `ignores_waits` | Whether it asks again although the network told it to wait | `false` | `false` | `true`* |

\* Our own assumption, no public source found. [a] Default of the [AWS library for
devices](https://aws.github.io/aws-iot-device-sdk-js-v2/browser/variables/mqtt.DEFAULT_RECONNECT_MAX_SEC.html). [b]
and [c] Cases that the [GSMA
describes](https://www.gsma.com/iot/annex-a-connection-efficiency-use-cases-informative-section/): picture frames that
asked their server every 5 seconds, and home devices that restarted their modems "every minute or so". So `stubborn`
asks every 5 seconds and `broken` restarts every minute: one wait for the answer, and then `first_wait`.

- **`patient` is the default.**
- **Only a stream with `uplink` and `downlink` notices a failure**, because only it waits for an answer. Each burst
  waits for its own, and bursts can overlap. Once one has waited too long, the stream fails: its planned bursts are
  not sent, and only the new tries are. Any answer from the host ends that, also a late one.
- **A failure ends with the stream.** When the turn ends, a step hides it, or the data session ends for another reason
  than the reaction itself, the app stops trying. What comes next begins without a memory of it, except that a modem
  that is just restarting still registers.
- **`send_again` repeats the burst that failed.** `reopen_session` closes the data session and opens it again first.
  `restart_modem` drops everything without a word and registers again first. Both then send the burst as soon as the
  session is open, and the stream does not start over. The wait for the answer begins with the try and not with the
  burst, so the next try comes at its time also if the session does not open again. If the network told the phone to
  wait longer, that counts, unless it `ignores_waits`.
- **What `broken` does is labelled as a fault, and what `stubborn` does is not**, because it is allowed. The label
  begins with a `Misbehaves` row whenever a phone restarts its modem because of a failure, or asks although it was
  told to wait. So a broken phone is no fault as long as all goes well, and the label follows from these two keys and
  not from the name of the reaction.
- **A server fails in the timeline**, with `who: internet` and `do: fail`, or `do: answer_late` with `by`.

### Presets

A preset is a profile that ships with Rusty Core. Its name has a version, which must be written: `traffic_camera/1`.

- **Changing a preset has one rule.** Behaviors, streams and parts of the day have names, and are merged by them.
  Every other key replaces the whole value of the preset: `uplink`, `mobility`, `spend` or a range is never mixed from
  two places. `none` takes something out, such as `control: none`.
- **A profile builds on one preset, and a preset on none.**
- **A preset writes out every key that has a default**, also those of its streams and its reaction, because defaults
  can change. Only keys that mean nothing for it are absent, such as `early_or_late` without a time of day. A check
  refuses a preset that relies on a default.
- **It leaves open what depends on the network of the file**: everything about the subscriber, and the place.
- **Once it was in a release, also a candidate, its values never change**, and CI compares their checksum. Better
  values get the next number. `validate` says when there is a newer version, and never takes it by itself.
- **Each value has its source next to it in the file of the preset**: measured, from a specification, from a maker, or
  our own assumption. A check refuses one without. The documentation is made from that. Sources can be corrected
  without a new version.
- **Old versions stay as long as possible.** Before 1.0, one can go if it costs too much to keep. The message then
  says what to write instead. From 1.0 on, they stay as long as the format of scenarios does
  ([#214](https://github.com/aruizrab/rusty-core/issues/214)).

A command lists the presets and prints one as a plain profile. A preset is a typical device and never a certain
product.

**`device` goes away** with [#717](https://github.com/aruizrab/rusty-core/issues/717). Its three kinds become the
first presets, `simple_phone/1`, `simple_sensor/1` and `simple_camera/1`, with their numbers of today, which are our
own assumptions. The message for `device` names them. The ten realistic ones follow with
[#722](https://github.com/aruizrab/rusty-core/issues/722).

### What the recording says

- **`scenario.yaml` stays a copy of the file.** If it uses presets, `scenario-full.yaml` is next to it, with each
  preset written out as a profile of the same name. In it, `based_on: traffic_camera/1` replaces `preset`. This key
  only informs, and a profile that has it may have a `/` in its name. The same version of Rusty Core makes the same
  events from both files, so a dataset can be understood and repeated without the preset.
- **The hash covers the values and the names**, but not `preset` and `based_on`. So both files have the same hash.
- **A new table `phones`** has a row for each phone: its name, group, profile, preset, and the values that it drew
  once.
- **A phone reports `Behaves`** when what it does changes, and when its data session opens: the behavior and the part
  of the day, or the step. A hidden turn writes nothing. This is no fault, and has no cause if it follows from the
  habits. If a step begins or ends it, the row that says so is its cause.

### Repeating a run

Each random value comes from a hash of the seed, the identity of the phone, and the names on the way to the value,
such as the behavior or step, the stream and the key. What is drawn again and again also has the number of the turn or
burst. The name of the profile is not part of it. So other phones and profiles change nothing, and a phone whose group
gets another mix keeps its number for the mix.

Phones of one profile share its values in memory. A phone holds only its own turn and streams, and what it drew once
can be computed again.

## Examples

These files are for after the milestone. Their numbers are our own assumptions if nothing else is said.

| File | Shows |
|---|---|
| [`city.yaml`](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/adr/0021-examples/city.yaml) | A mixed group with a preset as it is, one with changed values and own profiles. A step makes the residents stream, then the server fails |
| [`day.yaml`](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/adr/0021-examples/day.yaml) | A day with habits by the time of day, a fixed schedule and early birds |
| [`drone.yaml`](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/adr/0021-examples/drone.yaml) | One phone without the section `profiles`, with several streams, and an infected camera |
| [`traffic_camera.yaml`](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/adr/0021-examples/traffic_camera.yaml) | How the file of a preset looks inside, with its sources |

## Changes to ADR 20

Its text and examples are adapted. `change_traffic` takes `behavior` instead of `device`, `resume_habits` is new,
`area` and `points` stand next to `mobility`, `who` has the key `profile`, and `internet` can `answer_late`.
[#672](https://github.com/aruizrab/rusty-core/issues/672) builds format 2 with the groups of today. The issues of this
milestone then change them, and refuse the old keys with a message that says what to write.

## Consequences

- One word of a scenario can now mean many values. `scenario-full.yaml` and the command that prints a preset show
  them.
- `every` in traffic was random by default and is exact now. Old examples need `each_time`, or get waves of phones
  that send together.
- Two profiles that differ only in one value need two entries, and a third level, such as a profile on top of another,
  does not exist.
- People differ more than one profile can say, because shares can't be ranges. Light and heavy users are two profiles
  in a mix.
- A dataset gets one more table, and more rows for phones that switch often.

## Left out

- **Days of the week.** A later key can say on which days a part holds.
- **Movement that follows habits**, such as a commuter who only drives at certain hours. A behavior can get `mobility`
  later. Until then, a step moves them.
- **Turns with a few very long ones.** `lasts` can get `median` later. The shares would then no longer hold from the
  first moment.
- **Bands and antennas**, because they would change nothing in this simulation.

## Alternatives

- **All of it in the timeline.** Phones that switch independently would need steps of their own.
- **All of it in the profile.** A concert where everybody streams at once is no property of a phone.
- **A default in the group that its profiles override**, or the other way round. Shorter in some files, but a reader
  has to know the order.
- **Merging a preset down to single values.** A changed `size` would meet the `rate` of the preset, and a changed
  `model` its `speed`.
- **A chance for each behavior to be chosen, instead of a share of the time.** That is not what people mean or what
  studies measure.
- **Freezing the habits during a step.** Then a step would change everything that a phone does afterwards.
- **Presets without a version, or with the newest by default.** The same file would quietly mean another device after
  an update.
