# 22. Limits stand between the nodes

Date: 2026-12-28. Status: accepted. Built in [#727](https://github.com/aruizrab/rusty-core/issues/727) to
[#733](https://github.com/aruizrab/rusty-core/issues/733).

## Context

The maintainer wants networks that [can get full](https://github.com/aruizrab/rusty-core/issues/726): off by default,
with ready-made settings that mimic real life, or with limits of one's own. Today, messages take no time ([ADR
10](0010-node-interface.md)), and cells, links and core functions take any number of them at once.

A limit decides when every message arrives. So it is part of the bytes of a dataset, and all later work on congestion
builds on its form. A run of 100,000 phones also has [little time and memory left](../performance.md).

## Decision

- **Waiting, sharing and losing happen between the nodes.** The part of the runtime that also makes
  [faults](0010-node-interface.md) happen holds the messages that wait. Nodes do not know how they travel.
- **Refusing happens in the nodes**, because 3GPP says how to refuse, and a refusal is a message.
- **There are three kinds of limits**: of a cell, a link and a core function. A message can meet several, one after
  the other: that of the cell or link that carries it, and then that of the function that it reaches.
- **What a message waits is how much later it goes on than if it had the limit for itself.** So a smaller share of a
  cell is waiting too, and so is the time until it is sent again. What it takes alone is not: the `delay` of a link,
  being sent at full speed, also with a weak signal, and being handled by a function. Packets that come together wait
  for each other, so [a message that stands for many](#one-message-for-many-packets) waits as long as the last of
  them.
- **Without a limit in the file, nothing of this exists.** The bytes stay the same, and it costs [next to
  nothing](#what-it-costs).

| What happens | Where |
|---|---|
| It **waits** for others | Everywhere |
| It gets a **smaller share**, so it waits while it is sent | Cells |
| It is **dropped**, because the queue is full | Everywhere but for signaling in cells. On N2 and Xn, signaling is sent again |
| It is **refused**, with a time to wait | Phones in a cell with too many, handovers, and requests to a function that defends itself |

## In a scenario

```yaml
limits:
  preset: crowded_place/1
  scale: "5%"
  cell: {downlink: 800Mbps, uplink: 80Mbps, delay: 4ms, queue: 2MB, phones: 400}
  links:
    n2: {delay: 5ms}
    n3: {rate: 10Gbps, delay: 5ms, queue: 5MB}
  functions:
    amf: {at_once: 4, time: 1ms, times: {InitialUEMessage: 5ms}, queue: 5000}
    upf: {user_plane: {packets: 1000000, rate: 10Gbps, queue: 5MB}}

gnbs:
  village:
    id: 000009/24
    tracking_area: "000001"
    limits: {cell: {downlink: 100Mbps}, links: {n3: {rate: 1Gbps}}}

timeline:
  # Half of what the file says, for ten minutes.
  digger: {at: 5m, for: 10m, who: {interface: n3, from: upf, to: village}, do: change_limits, rate: "50%"}
```

- **Each number can be there alone.** What is absent has no limit and takes no time. So `links: {n2: {delay: 5ms}}` is
  all that a scenario needs for messages that take time ([#558](https://github.com/aruizrab/rusty-core/issues/558)).
- **`cell` holds for every cell, and each of `links` for every link of its kind.** Each link and each direction has
  all of it for itself. The names of the links are those of the interfaces: `n2`, `n3`, `n4`, `n6`, `xn`, and `sbi`
  for the calls between functions, which can only have a `delay`, because they have no size here.
- **A gNB can have `limits` of its own**, for its cell and its links. For `xn`, that is what it sends. A gNB group can
  have them too.
- **The gNB's own number counts first, then that of the section, then that of the preset.** Each number is looked up
  alone, and `none` takes a limit away. A step wins over all three while it holds.
- **`change_limits` is a new word of the [timeline](0020-one-timeline.md#what).** A gNB as `who` means its cell, a
  link is named as for a fault, and a core function by its name. The keys are those above. A share, such as `"50%"`,
  is of what holds without any step, so two steps do not multiply. It is refused where there is no limit, while a
  number can also set a new one. `for` and `undo` work. It counts as a fault only with `fault: true`, and then [labels
  what it does](#labels).
- **A change does not lose what already waits.** Those messages go on at the new speed, also if the queue is now too
  long. Only new ones have to fit. When `phones` falls, nobody has to leave.
- **`preset` works as for [phones](https://github.com/aruizrab/rusty-core/issues/715)**: a name with a version that
  never changes, and the recording holds all its numbers.
- **`run` has no limits.** Its radios and networks are real and have their own, and a limit of ours on top would look
  like theirs.

### Fewer phones than in real life

A crowded place has tens of thousands of phones. `scale: "5%"` says that the scenario has 5% of them, and that all
limits are written for the real place. Rates, packets per second, `phones`, and the queues of links and functions are
then 5% of what is written, also in steps. At least one phone and one message always fit. Delays and the queue of a
phone in a cell stay. A message still takes a function its usual time, but keeps it busy 20 times as long, as if 19
other phones had asked the same. One phone alone is then slower than in the real place, because the whole cell is
smaller.

## Cells

A cell is a gNB, and its two directions do not disturb each other.

- **`downlink` and `uplink` are what the cell carries if every phone hears it as well as possible.** They count the
  octets of IP packets, without headers of the radio, as speed tests do.
- **A weak signal takes more of it.** TR 38.803 §5.2.7 approximates the throughput that a signal allows
  ([document](https://www.3gpp.org/ftp/Specs/archive/38_series/38.803/)). What counts is its value for this signal,
  divided by that for the best one: 30 dB down and 22 dB up. Below -10 dB the document says zero. We take the value at
  -10 dB there, because a weak signal [loses no message](../scenarios.md#movement) in this model. Both directions use
  the `sinr` that the phone measured last. What counts is the signal when the turn of a message begins. Without the
  section `radio`, or for a phone without `mobility`, the signal is the best.
- **The queue belongs to a phone and direction.** It counts all that is not sent yet, also of the message whose turn
  it is. What finds no room is dropped.
- **Who goes first:**
  1. signaling, which is never dropped, and takes time only for the octets of NAS messages, because the rest has no
     encoding here
  2. flows with a guaranteed rate, up to that rate
  3. all else by the priority level of its flow, the lowest number first (TS 23.501 §5.7.3.3)
- **Within a step of this list, all who wait get the same time on air, all at once.** So a phone with a weak signal
  gets less data, and does not slow down the others more than anyone else does. This is an ideal, as a real scheduler
  hands out slots. Without slots, it costs one step for each message, whatever its size.
- **What is not sent yet when a phone leaves goes back to the one who sent it.** The gNB forwards it to the new gNB as
  it does with late packets today, and the phone sends it there. Without a new gNB, it is lost. NAS messages of the
  AMF can't go through the tunnel to the new gNB. The old one reports each to the AMF with a NAS Non Delivery
  Indication (TS 38.413 §8.6.4), and [#727](https://github.com/aruizrab/rusty-core/issues/727) builds this and what
  the AMF does then. So nothing is sent in a cell that the phone has left.
- **A phone with something in the cell is not quiet.** When its `inactivity_timer` expires, the gNB asks the runtime
  whether something for or from the phone is not sent yet, or when the last of it left. If there is something, the
  timer starts again. If not, it counts from when the last left. So nobody is let go before everything is sent, and it
  costs nothing for each message. The answer is not recorded. Without limits, the gNB does not ask.
- **`phones` is the most that can be connected.** The gNB refuses others with a time to wait, random between 1 and 16
  s, which is the range of TS 38.331 §6.3.2. A handover to it is refused because there are no radio resources (TS
  38.413 §9.3.1.2), and the phone stays or tries another gNB. Emergency calls, priority users and phones that answer a
  page get in anyway, which is our choice.

## Links

- **A link sends one message after the other**, each for as long as its octets need at `rate`. Then `delay` passes. It
  counts the octets of the IP packets of the interface, with the headers of the tunnel, and those of the messages
  themselves on N2, N4 and Xn.
- **`queue` is how many octets can be there that are not sent yet.** What does not fit on N3, N4, N6 and in the
  tunnels between gNBs is lost, because UDP and IP do not repeat it. PFCP on N4 repeats its requests by itself.
- **On N2 and for signaling on Xn, it is sent again**, because SCTP does that: after 1 s, then 2, 4 and so on, up to
  60 s, the values that RFC 9260 §16 recommends. Signaling that was sent later on this link waits for it, so signaling
  becomes slow and is not lost. This is simpler than SCTP in three ways:
  - Real associations are often faster, because they also notice a loss from what arrives after it.
  - Only messages of the same stream wait for a lost one there (RFC 9260 §6.6), and NGAP has a stream of its own for
    what is not about a single phone (TS 38.412 §7). Here, all signaling on the link waits, also an Overload Start.
  - SCTP gives up after 10 attempts in a row (§8.1 and §16), and the association is lost. Here it tries for as long as
    the queue is full. A `fail` in the timeline can end N2.
- **Nothing overtakes on a link**, also when its delay becomes shorter. Only a fault can change the order, as today.
  On Xn, this holds among signaling and among packets, each for itself, because packets do not wait for signaling that
  is sent again.
- **`validate` refuses a queue that is too short for the longest packet**, on links and in cells.

## Core functions

- **`at_once` messages are handled at the same time, each for its `time`.** One that is absent is 1. `times` has
  others for single kinds of messages, by their `name` in the [event tables](../datasets.md#events). The function
  handles the message, and answers it, when its time is over.
- **Only messages cost time.** Timers expire while messages wait. So a slow function makes others ask again, and that
  makes it slower.
- **`queue` is how many messages can wait.** One more is lost, and whoever asked waits for an answer until its timer
  expires.
- **The UPF has a second queue for user packets**, `user_plane`, because it handles them apart from N4. A packet takes
  as long as `packets` per second or `rate` say, whichever is longer.
- **What waits in a function that fails or restarts is lost.** What is still on a link to it arrives, as today.
- **A function is told when it is too full, and when that is over**, at the same moments as the rows `Full` and `Free`
  [below](#in-the-dataset), which are the causes of what it does then. That is like a gNB that is told that N2 is
  lost. No interface carries this. What it does then, 3GPP decides (TS 23.501 §5.19):
  [#730](https://github.com/aruizrab/rusty-core/issues/730) builds it, and a scenario can turn each reaction off.

## One message for many packets

Without `real_packets`, one message [stands for a burst](../scenarios.md#traffic).

- **It counts as all its packets**, also with the headers of each, and goes on when the last of them would. It waits
  as long as that one: all of this time, but for what a single packet takes alone. So one burst on an empty link can
  make it full, as its real packets do.
- **If only some fit, the message goes on for these**, with a smaller `stands_for`, and the others are dropped and
  counted. It keeps the first packet, as a queue does that fills up. If none fits, the message is lost.
- **It carries how far its packets are spread in time**, in `stands_for`: the time from when the turn of the burst at
  the last limit began until its last packet left. Real packets leave a slow cell one by one, so they hardly wait at a
  faster link behind it. Without this, the burst would come there all at once and wait again as a whole.
- **The next limit counts from the first packet.** If it had nothing to do for a part of that time, right before the
  burst comes, it counts that part as used for the burst. Only what would not be sent or handled by then has to wait
  and to fit in the queue. The last packet is still sent after it comes. This is one subtraction, and nothing that
  others have used is given twice.
- **Whoever keeps a burst and sends it later sends it at once**, with no spread, such as a UPF for a phone that is
  idle. A host's answer has none either. Without limits, it is always zero, and no row shows it.
- **When a phone leaves a cell in the middle of its burst**, the packets that are sent already go on, with a smaller
  `stands_for`, and the others go back. A packet that is only partly sent goes back too.
- [#168](https://github.com/aruizrab/rusty-core/issues/168) uses the same rules for the rates of sessions.

So a burst that has its limits for itself waits as long as its real packets and loses as many, but for the rounding of
a packet or two, also at several limits in a row. It has one `received` row, with what its last packet waited. With
others around, it is close, but not the same:

- **Others do not see it before its last packet comes**, and those that came in the meantime go before all of it, not
  between its packets. So it, or one of the others, can arrive earlier or later than with real packets.
- **In a cell that is busy with others, a burst that comes from a slow link starts late.** It gets nothing for the
  time before, so it can wait longer and lose more. Most links are faster than a cell, so this is rare.
- **It has one signal**, the one when its turn begins. Real packets take the newest one each.
- **A function that fails loses all of a burst that it handles**, also the packets that would be through.
- **A host answers a burst when all of it is there**, and not its first packet. In a cell that is full in both
  directions, answers come later than with real packets.

A small model outside of the core compared this, with bursts of 20 to 250 packets that each leave a cell of 4 Mbit/s
and then share a link of 5 and one of 6 Mbit/s, both with queues of 250 kB. It ran 60 times for each load:

| Load of the first link | Lost, real packets | Lost, bursts with their spread | Lost, bursts without it |
|---|---|---|---|
| 9% | 0.0% | 0.0% | 7.5% |
| 50% | 2.3% | 3.0% | 17.2% |
| 91% | 13.5% | 14.9% | 28.9% |

In 3,000 random rows of one to four links, a burst alone lost at most two packets more or less than its real packets,
and arrived earlier or later by less than three packets take on the slowest link. The prototype below had no spread,
and met only one limit where bursts were compared. [#728](https://github.com/aruizrab/rusty-core/issues/728) builds it
for links, and compares bursts with real packets at two limits in a row. A study that needs each packet uses
`real_packets`.

## In the dataset

- **Congestion is not a fault, and starts no label**, unless [a step that is a fault](#labels) made it. Its rows have
  a kind of their own, `limit`, and pass on the label of their cause, if it has one.

| `name` | Says | `cause` |
|---|---|---|
| `Dropped` | A message, or a part of it, found no room. `data` has the packets and octets | What happened to the message before: its `sent` row, a `fault`, or a row of this kind |
| `SentAgain` | It found no room on N2 or Xn. `data` says when it is tried again | The same |
| `Returned` | It was not sent yet when the phone left the cell | The same |
| `Full`, `Free` | The limit became full, or that is over | None |

- **Each row names its limit** in `data`: what it is, and the steps that hold for it at this moment, if there are any.
  `node` is the gNB, the sender on a link, or the function. `peer` is the other end.
- **A message that waited says so where it arrives.** Its `received` row has in `data` how long it waited for which
  limit. Its cause is the last row that is about this message, as with faults.
- **A limit is full** from when it drops something, or something has [waited](#decision) there for longer than
  `full_after`, until it is over: a cell, a link or the queue for user packets is empty, with nothing to send again,
  and a function has no more messages than it handles at the same time. For `phones`, it is from the first refusal
  until there is room. `full_after` is a key of the section, 100 ms if absent, which is our choice. There is no row
  for each short wait.
- **Refusals are reported by the node that refuses**, with the limit that made it do so.
- **`when` and `expect` can also name rows of the kind `limit`**, next to the kinds of [ADR
  20](0020-one-timeline.md#when). So a step can begin when a cell is full.
- **With a limit, a run succeeds as with faults**: nobody can say what should happen, so the last line says what would
  be wrong without limits. `expect` says what must be true.
- Measurements ([#732](https://github.com/aruizrab/rusty-core/issues/732)) are computed from these events, as all
  others ([ADR 14](0014-measurements.md)).

### Labels

While a `change_limits` step with `fault: true` holds for a limit, the rows `Dropped`, `SentAgain`, `Full` and `Free`
of this limit have the label of this step: the number of its `Began` row, or that of its round or stage. If several
hold, it is the newest of them. What follows from them has it too, by its causes.

- **This is the one exception to labels that [come from causes alone](0020-one-timeline.md#what-the-recording-says).**
  The cause of such a row stays the message, because a row has one cause, and a message has many limits on its way.
- **A message that only waits gets no label from this.** Its `received` row names the limit and the steps.
- **A refusal gets none either.** It names the limit, and the row `Full` of the limit has the label.
- **After `Undone`, new rows get no such label**, also if the queue is still full from before.
- **It does not say that this would not have happened without the step.** A queue can also overflow by itself. The
  same run without the step shows that, as for any other fault.

What follows from congestion in other ways has no trail of causes, such as a phone that asks again since its timer
expired. That is so for faults too. The same run without `limits` shows it.

## How apps react

That belongs to the [profiles of phones](https://github.com/aruizrab/rusty-core/issues/715), not here. Traffic never
sees a limit. It learns what a real app learns: how much came back, and when. Whether it then sends less, and when it
tries again, is part of its description. Waits that the network asks for are 3GPP behavior of every phone
([#376](https://github.com/aruizrab/rusty-core/issues/376)), unless its profile is broken on purpose.

## How it repeats

- **Integers only.** Rates, times and shares are integers, rounded always in the same way. The signal is the one float
  before that, from the [radio model](../architecture.md#rules), and a table of whole dB turns it into an integer.
- **Between the nodes, limits use no random numbers.** Only the time to wait in a refusal is one, from the node that
  refuses. At the same moment, messages keep the order of their events.
- **A fault comes first.** It strikes a message when it is sent, and what is left of the message meets the limits when
  the delay of the fault is over. A lost one uses no capacity.
- **What waits is part of the state of a run**, so [snapshots and forks](0017-snapshots.md) include it.

## What it costs

A prototype had cells, links and functions as above, without the rows, signal and guaranteed rates. It ran the [scale
target](../performance.md), 100,000 phones, three times without recording and twice with everything recorded. All
three programs ran side by side:

| | Nothing recorded | Everything recorded | Memory at most, recorded | Instructions per phone, nothing recorded |
|---|---|---|---|---|
| `main` | 23.6 to 24.1 s | 51.4 and 52.3 s | 999 MiB | 2.33 million |
| Prototype, no limits | 23.9 to 24.9 s | 52.1 and 52.6 s | 1,000 MiB | 2.35 million |
| Prototype, every message meets limits | 28.3 to 28.9 s | 59.5 and 61.1 s | 1,001 MiB | 2.41 million |

- **Switched off, it costs 1% more instructions**, and the recorded files of 500 phones are the same, except for the
  version in the manifest.
- **Switched on, a run takes about a fifth longer**, a seventh with everything recorded, and with traffic of 20,000
  smartphones, not recorded, a fourth to a third longer.
- **The target of 60 s has no room for limits in a recorded run.** It is meant for the default settings, which have no
  limits, so it still holds. But a recorded run in which every message meets limits is right at 60 s here, and will
  need more, because the prototype wrote no rows of the kind `limit` and no waits. Runs side by side share the disk
  and the memory, so one alone may be faster. #732 measures it again when all of it is built, and
  [performance.md](../performance.md) then says what holds with limits.
- **A full queue of real packets needs memory.** 200 cameras in cells that are too small needed 0.5 GB, and 13 MB in
  cells with room. A message that stands for many packets needs no more than one packet.
- 30 phones with real packets, and the same ones with one message for each burst, needed the same longest time to get
  through a busy cell, waiting and being sent together, to the nanosecond. The prototype did not count waits alone.
  With queues that overflow in one direction, both lost the same 49,744 packets. With both directions full, one lost
  38,915 and the other 33,193, for the reason [above](#one-message-for-many-packets).

Instructions are from Valgrind with 1,000 phones, and the times from a shared cloud machine with 4 processors, on 28
December 2026.

## Ready-made settings

[#733](https://github.com/aruizrab/rusty-core/issues/733) chooses the numbers for `normal_day`, `crowded_place` and
`small_core`, and compares runs with measurements. This is what we found so far:

| About | Found | Source |
|---|---|---|
| What one phone gets from a cell, down | 819 Mbit/s on average with 80 MHz and a good signal. 880 Mbit/s by day with 100 MHz | [Europe and US, 2023](https://arxiv.org/pdf/2310.11000), [China, 2020](https://www.cs.princeton.edu/courses/archive/spring21/cos563/papers/5G_measurement.pdf) |
| The same, up | Mostly 20 to 80 Mbit/s, and little more than 100 at best | [Europe and US, 2023](https://arxiv.org/pdf/2310.11000) |
| Delay between gNB and N6 | 20 ms are set aside for it for most traffic. That is a budget, not a measurement | TS 23.501 table 5.7.4-1 |
| A stadium with 77,622 people | One operator fell from a median of 270 Mbit/s to between 53 and 61. Sending a picture took 15 to 17 s instead of 1.4 s with two others | [Notre Dame, 2025](https://arxiv.org/pdf/2607.16008) |
| Queues in 3G and 4G | Delays of up to 10 s | [Bufferbloat, 2012](https://techrep.csc.ncsu.edu/2012/TR-2012-6.pdf) |
| Time that a core needs | 0.7 to 7.7 ms for each step of a registration, in a core built from serverless functions | [Serverless5GC, 2026](https://arxiv.org/html/2603.27618v1) |

- **We found no public number** for the queue of a phone in a 5G cell, for how many phones a real gNB accepts, or for
  how much a commercial core can take. These will be our own choice, and the documentation says so for each.
- The numbers of the papers were read with an automatic reader. #733 checks them again before it uses one.
- **Every number in the scenario above is an example**, not a recommendation.

## Consequences

- [ADR 10](0010-node-interface.md) says that a node learns nothing about the result of a send. Limits change that in
  three places: a function is told that it is full, a gNB can ask whether something for a phone is not sent yet, and
  what was not sent when a phone left comes back to its sender. In real life, all three happen inside one device, not
  between two.

- Messages can now overtake each other between a phone and its gNB: signaling goes before data. Nodes must not rely on
  the order there.
- A phone's timers can expire while its messages wait. That is wanted, and it will find mistakes in nodes that so far
  only saw answers at once.
- The scheduler gets two more places where the runtime can keep a message: when it leaves its sender, and when it
  reaches its receiver.
- The message with a packet for a phone has to name its flow, which it does not today.
- A restart, a lost association or a phone that vanishes now also takes the messages with it that wait there.
- Overload can last: what waits at the end of a run never arrives, and traffic no longer adds up to what was sent.

## Left out

- **Slots, resource blocks, antennas, the random access channel, and repeated transmissions on the radio.** They would
  cost events for each millisecond of each cell, and no core function sees them.
- **A signal that gets worse because neighbor cells are busy.** All cells always send with full power, as the radio
  model says.
- **Queues for each priority on a link**, by the marking of packets. A later key can add them.
- **Time for timers and for a start.** Functions do these at once.
- **Limits of the host in the data network.** How it answers belongs to the profiles.

## Alternatives

- **Limits inside the nodes.** gNB, phone and functions would each need queues, timers and events for them, all in
  different forms. An uplink that phones share would need messages to ask for turns. The links would still need
  something in between.
- **Computing the arrival when a message is sent.** Enough for a link that never changes, and the cheapest. But in a
  cell the share of a phone depends on who comes later, and a change of a limit could not reach what already waits.
- **Random loss and delay that grow with the load.** Simple, but nothing would really wait, so no cause could be
  named, and phones would not feel each other.
- **A network simulator such as ns-3.** Exact, but it has its own scheduler and event order, and is far larger than
  the rest of this project. It could not run in the same deterministic loop.
- **A general switch, `congestion: true`.** Which numbers it means would be hidden. A preset with a name and a version
  says it.
- **Times instead of octets for a queue.** Easier to imagine, but if a link loses half its rate, the memory of its
  router does not change.
