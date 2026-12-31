# 20. One timeline of named steps

Date: 2026-12-27. Status: accepted. Built in [#672](https://github.com/aruizrab/rusty-core/issues/672) and the other
issues of its milestone.

## Context

The maintainer wants a scenario to describe [whatever happens in a
network](https://github.com/aruizrab/rusty-core/issues/664): one timeline for phones, gNBs, core functions, links and
settings, with faults as ordinary steps. Phones and gNBs follow an average or a timeline. A step says when it starts,
who does it and how it spreads.

Format 1 can't grow into that. Its `timeline` is a list of steps for single phones, a group registers once through
`arrival`, `faults` are a section of their own, and slices and policies change under `network`. Each has its own words
for the same things: `at` and `from`, `for` and `until`, `phone` and `node`.

People, agents and the console will write these files, and vary them, so the form is costly to change later.

## Decision

`timeline` maps the name of a step to the step. Every step answers the same four questions, whoever acts:

```yaml
timeline:
  # name       when                         who                               what               how it spreads
  doors:      {at: 60s,                     who: fans,                        do: register,      over: 20min}
  show:       {after: doors, wait: 10min,   who: {of: fans, share: "80%"},    do: change_traffic, behavior: stream}
```

The words after `do` and their keys grow with the issues that build them. The four parts below don't.

### When

| Key | The step begins |
|---|---|
| `at` | at this time since the start of the run |
| `after` | when this other step is over, see below |
| `with` | when this other step begins |
| `each_after` | for each one on its own, when its own part of that step is over. Those who did that step do this one, so `who` is absent |
| `when` | when an event happens for the first time, or with `nth: 3` in it for the third time. It looks from the start of the run, or from when `at`, `after` or `with` says |
| `wait` | this much later than the keys above say. Not with `at` alone |
| `within` | only with `when`: how long it waits for the event. Until the end of the run if absent |

A step has exactly one of `at`, `after`, `with` and `each_after`. `when` can come instead, or in addition to the first
three.

- **A step is over when the time that the file gives it has passed**: all of `over`, `stages` and rounds, and then
  `for`. Or when it was undone. When the last member really began does not matter, so one more phone does not move the
  steps that follow. Only `gap` is different: a queue is over when its last one has begun, so a longer queue takes
  longer.
- **A step with `each_after` has no common start.** For steps that name it, it begins when the step before it begins,
  plus `wait`, and is over when that one is over, plus `wait`, `over`, all rounds and `for`.
- **`when` describes a row of the [event tables](../datasets.md#events)** with the names of their columns: `kind`
  (`sent`, `received` or `reported`), `name`, `node`, `peer` and `interface`. Who sees something in a dataset can wait
  for it in the next run. `node` and `peer` can also name a group, which means any of its members. What the tables
  show without a name, such as encrypted NAS messages, can't be waited for. The reports of the nodes can, such as
  `Secured`.
- **It sees all events, also those that `capture` leaves out**, so what is recorded never changes a run.
- **A step begins once.** So steps can't run in circles, and a circle of steps that wait for each other is refused.
- **A step that never begins says so**, in the event tables and in the last lines of the output, with what it waited
  for. The steps that wait for it don't begin either.
- **`optional: true` says that this is fine**, for a step that is only there in case something happens, such as a way
  back. It also covers a fault that finds nothing to strike, and the steps that wait for it. For all other steps, the
  results count it as something that the file asked for and did not get.
- **At the same moment**, a step comes after the one that it names in `after` or `with`. Others go in the order of
  their names, as faults do today. The order in the file means nothing, as everywhere in a scenario.

### Who

`who` is a name, a list of names of the same kind, or a choice among them:

| `who` | Means |
|---|---|
| `phone-1`, `fans`, `fans-7`, `gnb-2`, `masts` | One phone or gNB, a whole group, or one of its members |
| `amf`, `nssf`, `internet` and so on | A core function, or the host in the data network |
| `{of: fans, share: "80%"}` | A share: each member with this chance |
| `{of: masts, count: 2}` | Exactly so many members |
| `{at_gnb: west}` | The phones that use this gNB, or a gNB of this group, when the step begins. With `of`, only those of a group |
| `{step: show}` | Those who have begun this other step |
| `{of: fans, except: show}` | All others |
| `{of: city, profile: resident}` | Those of a mixed group with this [profile](0021-phone-profiles.md). `contract` works like that for [contracts](0023-contracts.md) |
| `{interface: n2, from: amf, to: gnb-1}` | A link: the messages there, with `from` and `to` as in `faults` today |

- **All names are different**: phones, gNBs, their groups, core functions and `internet`. So a name needs no kind.
- **`share` is a chance, and `count` is exact.** Each member gets a number from the seed, the name of the step and its
  own identity. A share takes those below a limit, so new members change nothing for the others, but a small group can
  miss the share. `count` takes the lowest numbers, so a new member can take the place of one other. Both work with
  `at_gnb` too.
- **They are chosen once**, when the step begins, also if it repeats.
- **`gnb_groups` is a new section** for gNBs that are alike, as `groups` is for phones. They have `count`, `first_id`,
  the keys of a gNB that are the same for all, such as `tracking_area` and `height`, and a `grid` with the position of
  the first gNB, the `spacing` in meters and the number of `columns`. They are called `masts-1`, `masts-2` and so on.
  `gnbs` of a group of phones can name such a group. gNBs with different settings stay in `gnbs`, and a list in `who`
  makes them act together.
- **gNBs are on from the start**, unless they have `on_at_start: false`. Phones are off until they register.

### What

`do` is one word, and the other keys depend on it. These are planned:

| Who | `do` |
|---|---|
| Phones | All words of today, and `vanish` with `keeps_keys` ([#665](https://github.com/aruizrab/rusty-core/issues/665)), `change_traffic` with `behavior` or `traffic`, `resume_habits` ([ADR 21](0021-phone-profiles.md#when-a-step-begins-and-ends)), `send` for one burst ([#666](https://github.com/aruizrab/rusty-core/issues/666)), `push` for a burst from the host ([#416](https://github.com/aruizrab/rusty-core/issues/416)), `move` with `to` or `mobility`, `hand_over` with `to` ([#667](https://github.com/aruizrab/rusty-core/issues/667)), and `change_contract`, `add_data`, `use_up_data`, `renew_data` and `add_money` ([ADR 23](0023-contracts.md#changes-during-a-run)) |
| gNBs | `switch_on`, `switch_off` ([#669](https://github.com/aruizrab/rusty-core/issues/669)), `fail`, `restart`, `disconnect` ([#670](https://github.com/aruizrab/rusty-core/issues/670)), `weaken` with `by` in dB ([#671](https://github.com/aruizrab/rusty-core/issues/671)) |
| Core functions, `internet` | `restart`, `fail`, `switch_on` ([#672](https://github.com/aruizrab/rusty-core/issues/672)). `internet` also `answer_late` with `by` ([#720](https://github.com/aruizrab/rusty-core/issues/720)) |
| Links | `drop`, `delay`, `change`, `duplicate`, with `chance`, `skip`, `count` and `by` as today |
| Settings, by the function that has them | `nssf`: `withdraw_slice`. `pcf`: `change_policy`, also for single [`phones`](0023-contracts.md#changes-during-a-run). More with [#184](https://github.com/aruizrab/rusty-core/issues/184) |
| Groups of phones or gNBs | `keep_online`, see [below](#averages) |
| Another step | `undo`, with its name in `step` and without `who` |

- **`for` undoes a step** after this time, for everyone from when they began: a gNB that failed starts again, a slice
  comes back, a phone that vanished registers again if it was registered before. Things go back to what they would be
  now without the step, which can differ from what they were before. If another step has changed the same thing
  meanwhile, that one counts, and nothing is undone. Without `for`, what the step did stays. The key is for `vanish`,
  `change_traffic`, `switch_on`, `switch_off`, `fail`, `answer_late`, `disconnect`, `weaken`, the words
  for links, `withdraw_slice`, `change_policy`, `change_contract` and `keep_online`.
- **`restart` and `disconnect` are over at once**, as today: a node that restarts is back at the same moment, and a
  gNB that loses its link sets it up again by itself. With `for`, `disconnect` keeps the link away for that time.
  `fail` is the word for a node that stays away.
- **`undo` ends another step** as `for` does, but at a moment of its own, such as when something happens. Whoever has
  not begun that step yet does not do it any more, and it does not repeat again. What `for` can't undo, such as a
  `register`, stays.
- **`fault` says whether the step is a fault**, `true` or `false`. If absent, the word decides: `fail`, `restart`,
  `answer_late`, `disconnect`, `weaken`, the four words for links and the misbehavior of phones are faults, and others
  are not. So a planned restart need not count as one, and a wrong setting can. [Below](#what-the-recording-says) is
  what that changes in the recording.
- **`groups` say what phones are, and the timeline what happens to them.** So `arrival` goes away.
  `open_session_after`, `traffic` and `mobility` stay, because they are what a phone does by itself, now each time that
  it registers. Listed phones can have them too, and `gnbs` instead of `gnb`. [ADR 21](0021-phone-profiles.md) puts
  them into profiles, which replace `device`.

### How it spreads

| Key | They do it |
|---|---|
| None | all at once |
| `over` | each at a random time of its own before this much has passed |
| `gap` | one after the other in the order of their numbers, with this time in between |
| `stages` | in parts: `[{share: "1%"}, {share: "10%", wait: 1h}, {share: "100%", wait: 1h}]`. `share` or `count` says how many have done it by then, so it has to rise. `wait` is the time since the stage before began. Each stage can spread by `over` or `gap` |
| `every`, `times` | again and again: the whole step repeats after this time, so often or until the run ends. `over`, or the whole queue of `gap`, and `for` together may not be longer than `every`, so that rounds don't overlap |

`stages` and `every` exclude each other, and a change of an average has only `every`, for example each day.
`each_after` works with `over` and `every`, but not with `gap` and `stages`, because everyone has a start of their
own.

A phone that misbehaves sends one message in each round. As today, it is told so once, and then does all rounds by
itself. A later step that makes it `register`, `deregister`, `switch_off` or misbehave in another way ends its rounds.

### Averages

```yaml
night:   {at: 0s, who: residents, do: keep_online, average: "30%", stay: 20min, abrupt: "5%"}
morning: {at: {from: 7h, to: 9h}, who: residents, do: keep_online, average: {from: "80%", to: "90%"}, stay: 1h, ramp: 2h}
```

An average is a step, so that another step can change it, as every other thing. It is for whole groups, of phones or
gNBs.

| Key | Says | If absent |
|---|---|---|
| `average` | How many are there on average, as a share or a number | Required |
| `stay` | How long one stays, on average | Required |
| `abrupt` | The share of departures without a word: a phone that vanishes, a gNB that fails | None |
| `ramp` | How long the average takes to get to the new value, in a straight line | It changes at once |

- **Each member comes and goes by itself.** How long it stays is random, and so is the time away, whose average
  follows: `stay × (1 − share) ÷ share`. So the count moves around the average as by chance, and nothing has to count.
- **Both times follow an exponential distribution**, so that how long somebody is there already says nothing about how
  long they stay. Only then the average holds at every moment, and not only after some time.
- **A share keeps members independent.** A number is a share of `count`, so changing `count` changes what all members
  do.
- **A change does not wait for `stay`.** When the share falls from `a` to `b`, each one who is there leaves at once
  with the chance `(a − b) ÷ a`. When it rises, each one who is away comes with the chance `(b − a) ÷ (1 − a)`. Before
  the first average, `a` is 1 for a member that is on from the start, as gNBs are, and 0 for others. So a first
  average of 40% at 0s has 40% of the gNBs on from the start. With a `ramp`, this happens little by little along the
  line from `a` to `b`. So the new average holds at once, and still each member decides by itself.
- **At a change, those who don't change sides draw their remaining time anew**, with the new averages. With the old
  times, a change from 30% to 85% would drop to about 75% after 30 minutes. During a `ramp`, the chance to
  come or go grows by just what the line needs. So nobody has to draw again on the way.
- **The newest average counts** until the end of the run. `average: "0%"` sends everybody away, and with `"100%"`
  nobody leaves.
- **A phone can still misbehave.** After that, it registers again, because its average wants it there.
- **A gNB that fails by `abrupt` is labelled as a fault**, each time, although `keep_online` is none. When it
  starts again, the `fault` row of the failure is the cause of that, as after `fail` with `for`. So the return has the
  label too. A phone that vanishes is no fault, because that is everyday life.
- **`ramp` is not `over`.** `over` spreads who begins when. `ramp` changes a value little by little, also that of
  `weaken`.

### Random values

`at`, `wait`, `for`, `average` and `by` can be a value or a range, `{from: 1min, to: 5min}`. The value is drawn once for
the step and is the same for everybody in it. With `every`, this is so for `at` and `wait`: they say when the first
round begins, and each other one follows after exactly `every`. `for`, `average` and `by` are drawn anew for each
round, and so are the random times of `over`. What differs between members is `over`. This is about ranges in steps.
Elsewhere, whatever a range describes decides who shares its value.

### Repeating a run

- **Each random value comes from a hash** of the seed, the name of the step, what it is for, the round, and the
  identity of the member if it is about one. So other steps, phones and gNBs don't change it. A new name does change
  it, and names of steps count for the hash of the scenario, as those of faults do today.
- **Conditions see only the events of the simulation**, never the real clock. So the same scenario, seed and version
  still give the same bytes.
- **What a member does on its own does not depend on how many others there are**, unless the file asks for something
  about all of them: an average as a number, an exact `count`, a queue with `gap`, or a `when` that any of them can
  meet. What nodes do to each other through the shared core can still change, as today.

### What the recording says

- **A row of a new kind, `step`**, says when a step `Began`, when it was `Undone`, or that it `NeverBegan`. It has the
  name of the step, whether it is a fault, the values that were drawn and the event that it waited for. Each further
  round and stage has such a row too, `NextRound` or `NextStage`, with what was drawn for it. What a member does has
  the row of its round or stage as its cause. The rounds of a phone that misbehaves have no such rows: everything it
  sends follows from its one `Misbehaves` row, as today, and so has its label.
- **`Undone` is written for each member at the moment when it goes back**, because they can do so at different times.
  It is the cause of what the member does then. A step that `undo` ends also has one row for the step itself.
- **`Began`, `NextRound`, `NextStage` and `Undone` have no cause themselves.** Otherwise, everything that waits for a
  fault, such as the way home of the audience, would get the label of that fault, although only the file wanted it.
- **Labels still come from causes alone** ([ADR 13](0013-event-tables.md)), but the file has a say in where they
  begin. A label leads to one of these rows:
  - the `fault` row of what a fault did to a message or node, as today. Each abrupt failure of a gNB with an average
    writes one too
  - the `Misbehaves` row of a phone, as today, unless its step has `fault: false`
  - the `step` row of any other step that is a fault, such as a wrong setting, also that of a round or stage
  - the `Undone` row of any step that is a fault. So the label is also on what follows when a gNB starts again after a
    `fail` with `for`

  [Limits](0022-limits-and-congestion.md#labels) and [rates](0023-contracts.md#who-enforces-a-rate) have the one
  exception: while a step that is a fault holds for a limit, most rows of this limit get the label of its `step` row
  directly.
- **With `fault: false`, no row of kind `fault` is written.** What the step does to a message or node, such as
  `Restarted`, is then a row of kind `step`, with the same `name`, `data` and `cause`. It starts no label, but passes
  on the one that its cause has.

### What `validate` refuses

It refuses what the file alone shows to be wrong. What depends on the run is reported when it happens.

- a step that its times can put after the end of the run, even if only for some seeds
- a name that does not exist, a word that does not fit to `who`, and a key that does not fit to the word
- `after` or `each_after` with a step that repeats without `times`, and steps that wait for each other in a circle
- an event that this version does not know, or that the nodes in the file can't have
- a share of one phone, and stages that don't rise
- two averages for groups that share members, if they are not for the same groups
- **a step that makes members come or go against their average**: `register`, `deregister`, `switch_off`, `vanish`,
  `network_deregister`, `switch_on` or `fail` for a group with an average, also through `at_gnb` if that group can use
  the gNB. The average would quietly bring back what the step changed. With `for` it is fine: the average waits so
  long, as in a power cut
- the order of steps for one phone, as today, as far as set times decide it
- a condition in `expect` with both `who` and `event`, or neither, and more than there are, such as `at_least: 3` of
  two phones

At the end, a run still checks what the file promises, but only of phones for which neither chance nor a condition
decides whether they are there.

### What must be true

The section `expect` maps names to conditions. It can be absent. A run says of each whether it passed.

```yaml
expect:
  still-in:  {who: phone-1, is: registered}                                          # At the end of the run.
  all-back:  {after: crash, within: 1min, who: walkers, is: registered, at_least: "95%"}  # At some moment in this minute.
  moved:     {event: {kind: reported, node: walkers, name: HandedOver}, at_least: 10}
  no-answer: {after: replay, within: 10s, event: {kind: sent, node: amf, peer: gnb-1}, at_most: 0}
```

- **A condition is about a state or about events.** `who` and `is` ask how somebody is: `registered`, `connected`,
  `in_session`, `running` or `away`, and more words later. `event` counts the events that fit, in the form of `when`.
- **`at`, `after`, `with`, `wait` and `within` say when**, as for a step. Without them, a state is checked at the end,
  and events count from the start to the end. A state with `within` has to be true at one moment in that time, and
  without it at the moment itself. Events count from that moment on, until `within` has passed or the run ends.
- **`at_least` and `at_most` say how many**, as a number, or for `who` also as a share. If both are absent, a state
  must hold for all, and an event must happen at least once.
- **A condition whose moment never comes has failed**, because nobody can say that it is true. If the step that it
  names is `optional`, it is only reported as not checked.
- **A failed condition makes the run fail**, also with faults. The dataset is complete and stays.
- **Conditions only watch.** They change nothing that happens, and no step can wait for them. Each result is a row of
  the event tables with the condition's name, and names the event that decided it if there was one.

Every dataset also gets a report on whether it is valid. That is separate work, which reads these results and the
`step` rows.

### Files of format 1

**The new form is `format: 2`, and format 1 is refused.** The message names each place that changed and says what to
write instead. Every old file can be written in the new form:

| Format 1 | Format 2 |
|---|---|
| `- {at: 1s, phone: phone-1, do: register}` | `join: {at: 1s, who: phone-1, do: register}` |
| Order in the list, for steps at the same moment | `with` or `after`, or else the order of their names |
| `count: 500` of `flood` and the like | `times: 500`, and `every: 100ms` if there was no `every` |
| `arrival: {start: 1s, pattern: together}` of a group | `join: {at: 1s, who: sensors, do: register}` |
| `pattern: steady, every: 1s` | `gap: 1s` |
| `pattern: random, within: 30s` | `over: 30s` |
| `faults: {crash: {at: 30s, do: restart, node: amf}}` | `crash: {at: 30s, who: amf, do: restart}` |
| `cut: {at: 20s, do: disconnect, node: gnb-2}` | `cut: {at: 20s, who: gnb-2, do: disconnect}`, with the same effect |
| `lossy: {at: 5s, for: 10s, do: drop, interface: n2, to: amf, chance: "10%"}` | `lossy: {at: 5s, for: 10s, who: {interface: n2, to: amf}, do: drop, chance: "10%"}` |
| `nssf: {outages: [{slice: "2", from: 3s, until: 7s}]}` | `nssf: {}`, and `away: {at: 3s, for: 4s, who: nssf, do: withdraw_slice, slice: "2"}` |
| `pcf: {changes: […]}` | `pcf: {}`, and steps with `do: change_policy` |

The first pull request, for #672, brings format 2 with everything that format 1 can do, and rewrites the examples.
After that, new words and keys don't need a new format.

## Examples

Two whole files are next to this record, for after the milestone. [`one-phone.yaml`](0020-examples/one-phone.yaml)
follows a phone that registers, rests, streams, changes its gNB meanwhile, browses and leaves.
[`concert.yaml`](0020-examples/concert.yaml) has a crowd that arrives, streams at the same moment and trickles out,
while gNBs fail and come back, and residents who come and go by an average.

Only the timelines of others:

```yaml
# The AMF crashes during the first handover, and again as soon as it is back.
timeline:
  join:  {at: 1s, who: walkers, do: register, over: 10s}
  crash: {when: {kind: sent, interface: xn, name: HandoverRequest}, within: 5min, who: amf, do: fail, for: 3s}
  again: {after: crash, who: amf, do: restart}
expect:
  recovers: {after: again, within: 2min, who: walkers, is: registered, at_least: "95%"}
```

```yaml
# A power cut in one district. Its gNBs and phones vanish at the same moment. The gNBs are back first, and then all phones together.
timeline:
  life:       {at: 0s, who: residents, do: keep_online, average: "60%", stay: 1h}
  dark:       {at: {from: 1h, to: 2h}, who: {at_gnb: district}, do: vanish, for: 10min}
  masts-dark: {with: dark, who: district, do: fail, for: 8min}
```

```yaml
# Day and night for a week, and meters that all report every 15 minutes.
timeline:
  night:   {at: 0s, who: residents, do: keep_online, average: "30%", stay: 30min, ramp: 1h, every: 24h}
  day:     {at: {from: 7h, to: 9h}, who: residents, do: keep_online, average: {from: "80%", to: "90%"}, stay: 1h, ramp: 2h, every: 24h}
  install: {at: 1s, who: meters, do: register, gap: 10ms}
  report:  {at: 15min, who: meters, do: send, uplink: {packets: 1, octets: 200}, every: 15min}
```

```yaml
# New settings go to 1% of the devices, then 10%, then all. If the core loses a gNB meanwhile, the rollout stops and everybody goes back.
timeline:
  start:    {at: 1s, who: devices, do: register, over: 1min}
  roll-out: {after: start, wait: 5min, who: devices, do: change_traffic, behavior: stream, stages: [{share: "1%"}, {share: "10%", wait: 1h}, {share: "100%", wait: 1h}]}
  go-back:  {with: roll-out, when: {kind: reported, node: amf, name: GnbLost}, do: undo, step: roll-out, optional: true}
```

```yaml
# A tenth of an ordinary group is infected and floods the network together. A policy limits the slice, and that was a mistake.
timeline:
  start:    {at: 1s, who: cameras, do: register, over: 1min}
  infected: {at: {from: 5min, to: 10min}, who: {of: cameras, share: "10%"}, do: flood, every: 100ms, times: 500, over: 50ms}
  limit:    {with: infected, wait: 30s, who: pcf, do: change_policy, slice: "2", session_rate: {uplink: 1kbps}, for: 5min, fault: true}
```

```yaml
# Each phone stays between 30 and 60 minutes after its own arrival. Slice 2 is away while most of them are there.
timeline:
  arrive: {at: 0s, who: visitors, do: register, over: 1h}
  leave:  {each_after: arrive, wait: 30min, do: deregister, over: 30min}
  outage: {at: 40min, for: 5min, who: nssf, do: withdraw_slice, slice: "2"}
```

## Consequences

- Everything that happens is in one place, in the same words for everything that acts. The console, the control API
  ([#182](https://github.com/aruizrab/rusty-core/issues/182),
  [#184](https://github.com/aruizrab/rusty-core/issues/184)) and the export of a session
  ([#65](https://github.com/aruizrab/rusty-core/issues/65)) can use them too: what somebody does by hand is a step
  with `who` and `do`, and its time and name come from the recording.
- Every step needs a name, also in a small file. It appears in the results, and a tool can vary one value of a step by
  its name.
- The time of a step with `when` is only known after the run. The maintainer accepted that.
- Since times can depend on the run, `validate` finds fewer mistakes than before in files that use this. A phone that
  can't do what it is told already reports that.
- The timeline can't be a finished list of steps any more. It has to draw steps when they begin, keep only the next
  round of each that repeats, and watch the events. What it waits for is part of the state of a run ([ADR
  17](0017-snapshots.md)).
- Few lines can now mean very many steps, so the control API has to count them before it accepts a file ([ADR
  18](0018-control-api.md)).
- Runs of old examples get other random times, hashes and checksums.
- Old files have to be changed by hand. Until 1.0, [better beats compatible](../principles.md#product).

## Left out

- **Loops, variables and if-else.** The file would be a program that nobody can check before it runs. A step that
  waits for something to go wrong, and an `undo`, cover a way back. For more, there is the control API.
- **Steps that wait for a state**, such as 500 phones that are registered. `when` with `nth` counts events, not who is
  there now. Only `expect` looks at states.
- **Many different runs from one file.** That is a goal of its own, and
  [#698](https://github.com/aruizrab/rusty-core/issues/698) decides its form. Every step has a name, so a file can say
  which value of which step varies. A range in a step is what the seed draws inside one run. What varies between runs
  needs a form that nobody can take for that.
- **A start that is random in each round**, such as another time each morning. `every` keeps the same distance. A
  later key can add it.
- **Shapes of `over`** other than an even chance, such as a wave with a peak. A later key can add them.

## Alternatives

- **A list of steps, with a name where one is needed.** Shorter for a few phones. But waiting, faults, random values
  and recordings all need names, so almost every step would have one, and the rest would be exceptions to remember.
- **Order from the file for steps at the same moment.** Many tools don't keep the order of keys in a map. `after` says
  it openly.
- **Averages in `groups`.** Then a step that changes one would need a second form for the same thing.
- **Reading both formats, or a converter.** Both would have to be tested and documented until 1.0, for the few files
  that exist. The message and the table above are enough.
- **`start` and `end` for each step.** An end can't be a set time if the start isn't, and `for` works with both.
