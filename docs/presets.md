# Presets

A preset has values that come with Rusty Core, so that a scenario can have typical phones or a crowded network without
numbers of your own. Most are [profiles](scenarios.md#profiles) of phones, and three are [limits of a
network](#ready-made-limits). A group names a profile as it is, or a profile of its own changes some of the values:

```yaml
profiles:
  reader:
    preset: simple_phone/1
    traffic:
      app: {every: {each_time: {average: 1min}}} # Only this key of the stream changes.
      news: {every: 10min, downlink: {size: 200kB}} # A stream that the preset does not have.

groups:
  village:
    # and everything else that a group needs
    profile: {reader: "80%", simple_camera/1: "20%"}
```

`rusty-core presets` lists them, and `rusty-core presets simple_phone/1` prints one so that you can copy it into a profile, or into
`limits`.

## How a profile changes a preset

- **Streams are changed one by one**, by their names. Those that the profile does not name stay as they are.
- **Every other key replaces the whole value**, also in a stream. With `uplink: {size: 1kB}`, nothing is left of the
  `uplink` of the preset.
- **`none` takes something out**, such as `traffic: none`, `open_session_after: none` or `traffic: {app: none}`.
- **What the preset leaves out** has the default of [every group](scenarios.md#groups): the subscription, the slices and the
  server.
- A profile builds on one preset, and not on another profile.

## Ready-made limits

Without [`limits`](scenarios.md#limits-of-the-network), nothing takes time or gets full. One line gives a network realistic ones:

```yaml
limits: {preset: crowded_place/1}
```

| Preset | Stands for | What it does |
|---|---|---|
| `normal_day/1` | Good cells and room for everybody | A cell carries 800 Mbit/s to phones and 100 Mbit/s from them. Core functions need no time |
| `crowded_place/1` | A stadium, where hundreds of phones share each cell | A cell carries 270 and 20 Mbit/s |
| `small_core/1` | A normal day with a core on a small computer | Core functions need time for each message, so many phones at once are too much for it |

[Limits of the network](scenarios.md#limits-of-the-network) says how to change single numbers.

**How close they come.** A test runs each of them and compares it with what others measured:

| Measured | There | Here |
|---|---|---|
| One phone downloads as fast as it can, in speed tests of [one](https://arxiv.org/abs/2310.11000) study and of [another](https://www.cs.princeton.edu/courses/archive/spring21/cos563/papers/5G_measurement.pdf) | 819 and 880 Mbit/s | about 800 Mbit/s with `normal_day/1`. Its number comes from these studies, so this only shows that it arrives |
| Sending a picture of 1 MB [during a football game](https://arxiv.org/abs/2607.16008), in the median | 14.9 and 16.9 s with two operators | 14.4 s with `crowded_place/1`, if 36 phones send at once. How many it were at the game is not known, and 36 is our choice |
| The same without a game | 1.4 s | 0.1 s with `normal_day/1`, if one phone sends. **Ours is much too fast**: every phone has the best signal unless it [moves](scenarios.md#movement), and nothing waits for answers of a server |
| Phones that register, [with a core for research](https://arxiv.org/abs/2603.27618) on four processors | all of them, at 50 per second | all of them, at 50 per second with `small_core/1`. That takes a phone 67 ms. If 500 come at 300 per second, about 330 get in, in 0.8 s in the median, and the AMF [turns the others away](scenarios.md#phones-that-the-core-turns-away) for 15 to 30 minutes |

**What they cannot show:**

- **They are not a certain network.** The numbers come from different countries, operators and years, and the delays and
  queues are our own assumption.
- **A small core is a free one.** We found no public number for the core of an operator.
- **Registering takes longer in reality.** Most cores answer here within milliseconds, but the study measured about 0.4 s,
  most of it in its simulated phones. Our phones think in no time.
- **A small run is not crowded by itself.** Two phones in a stadium have the cell for themselves. Take as many phones as the
  real place has for each cell, or fewer with [`scale`](scenarios.md#limits-of-the-network).
- **At most 1800 phones can be connected to a cell at once.** The gNB sends others away, and they try again.
- **Neighboring cells do not disturb each other** more when more phones send. The lower numbers of `crowded_place/1` stand for that.

## Versions

The version is part of the name, and you have to write it. **The values of a version never change** once a release has it,
also a release candidate. Better values get a new version, and the old one stays, so an old scenario still means the
same. `validate` gives a hint if there is a newer version, but never takes it by itself.

The hash of a scenario and its recording have the values and not only the name:

- A preset and the same values written by hand give the same [hash](scenarios.md#hash).
- A recording of a scenario with presets has the file [`scenario-full.yaml`](datasets.md#repeat-a-run), in which all of their
  values are written out.

## Where the values come from

Every value has a source next to it, [below](#the-presets) and in what `rusty-core presets smart_meter/1` prints:

| It says | So the value |
|---|---|
| measured | was measured in a real network or on real devices |
| from a specification | is a typical value or an assumption in a document of 3GPP or the IETF, which others can look up. 3GPP uses many of them for its own simulations. **They are not measurements** |
| from a maker | is what a maker says about its devices, or the default of common software |
| our own assumption | is a guess of ours, because we found no source that can be trusted |

| Presets | For | Where most values come from |
|---|---|---|
| `camera_drone`, `factory_sensor`, `smart_meter`, `traffic_camera`, `vehicle_tracker` | Typical devices | Specifications. When they open their session, how their bursts are spread and most of how they move are our own assumptions |
| `everyday_phone`, `streaming_phone`, `gaming_phone` | People | Measurements of apps, games and 36 people. The hours of `streaming_phone` and `gaming_phone` are our own assumptions |
| `smart_watch` | A watch with a SIM | Measurements of how long it is active each day and how much it sends then. When, how often and how it moves are our own assumptions |
| `connected_car` | A car that reports by itself | A maker says how much. When it drives and how often it sends are our own assumptions |
| `simple_camera`, `simple_phone`, `simple_sensor` | Trying things out | Round numbers of our own |
| `crowded_place`, `normal_day`, `small_core` | Limits of a network | Measurements. Delays, links and queues are our own assumptions |

Know this before you use them for a study:

- **A preset is typical, and not a real product or person.** What is measured comes from few people or devices, or from
  scripts that used the apps.
- **All phones of a preset have the same habits.** Of the 36 people, some used their phone five times as much as others. For
  such differences, mix several profiles with other `habits`.
- **We found no public measurement of the devices of the first row** in a mobile network, so we can't say how close they are.
- **Real devices can be very quiet.** 40% of the meters report once a day, so a run of ten minutes has hardly a report.
  `validate` gives a hint if fewer than 10% of the phones get to begin a stream before the end, counted
  from the moment at which the first of them can have its data session. It does not count what
  steps do, such as ending sessions early or giving the phones other traffic. Then make the run longer, or give the stream a
  shorter `every` on purpose. The hint can be missing if `habits` have short turns whose streams seldom begin.
- **Pictures of a video all have the same size** here. Real ones have a large picture now and then, and small ones in between.
- **Traffic is UDP**, so nothing slows down if the network is full, and what is lost is not sent again.
- They do not [sleep](https://github.com/aruizrab/rusty-core/issues/721) to save power, or [try
  again](https://github.com/aruizrab/rusty-core/issues/720) if nobody answers.

Phones of people, watches and cars change what they do over the day, by [habits](scenarios.md#habits). So the scenario needs
`starts_at`, and the result depends on it: at 03:00, nearly everybody sleeps.

Try [`devices.yaml`](../scenarios/devices.yaml) with things, and [`people.yaml`](../scenarios/people.yaml) with an evening of
people, watches and cars.

### Compared with real devices

We ran each of these presets for a day, from midnight, and compared it with what others measured. The gNB released a
connection after 10 seconds without data. How long the real network waited is not known, and a longer wait gives fewer and longer
connections.

| | Here | Real devices |
|---|---|---|
| `everyday_phone`: connections an hour, in the quietest and the busiest hour | 13 and 28 | 12 and 26, [23,388 phones](https://arxiv.org/abs/2212.13248) |
| `everyday_phone`: share of the time with a connection | 16% | 16%, the same phones |
| `everyday_phone`: data a month | 46 GB | 25 GB, an [average smartphone](https://www.ericsson.com/en/reports-and-papers/mobility-report) in 2026 |
| `connected_car`: connections an hour, in the quietest and the busiest hour | 3 and 9 | 2.4 and 8.7, [9,308 cars](https://arxiv.org/abs/2212.13248) |
| `connected_car`: share of the time with a connection | **2%** | **7%**, the same cars |

- **How often phones and cars connect fits by design.** We chose how often they send something in the background so that it
  does. That was in a 4G network in the USA in 2022. The share of the time and the amount of data we did not adjust.
- **The phone uses more data than the average one**, because it does everything over the mobile network. Real people also have Wi-Fi.
- **The car is connected too briefly.** Real ones keep their connection longer or send more often in small pieces, and we found no
  source that says which.
- **For `smart_watch`, there is nothing to compare.** A study gives the size of its transfers and its 3 hours of use on a day, and the
  preset has these already. It does not say how often a watch sends.
- **`streaming_phone` and `gaming_phone` are not average people.** They stream 100 GB a month, or play for about 2 hours a day. There is
  no measurement of such a group to compare them with.

## To add or improve one

Each version has a file in `crates/portable/scenario/presets/`, with what it is, its values, and for each value where it comes
from. `kind` at the top says what it is for, `profile` or `limits`. Each source has one too:

| `kind` of a source | The value |
|---|---|
| `assumption` | is our own |
| `measured` | was measured by others. `from` says by whom and where to read it |
| `specification` | is from a specification that `from` names |
| `maker` | is from the maker of such devices. `from` says where to read it |

Write out every key that has a default, because defaults can change, and tests refuse a preset without them. Then add
the file to the table in `presets.rs`, its line to `checksums.txt`, which a test prints, and run `scripts/document-presets.sh`.
`scripts/check-presets.sh` compares the checksums with those of all releases. A source can be corrected without a new
version. A source can have a `note`, such as how the value differs from what the source says.

## The presets

### `camera_drone/1`

```yaml
# camera_drone/1: Flies by remote control and sends its video.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption. Note: it never stops
#   mobility.speed: from a specification, TS 22.125 table 7.1-1, note 4. Note: the average
#   traffic.video: our own assumption
#   traffic.video.every: from a specification, TS 22.125 table 7.2-2. Note: 30 pictures a second, here all of the same size
#   traffic.video.uplink: from a specification, TS 22.125 table 7.1-1, video streaming. Note: 720p and 1080p. That half of the drones have each is our own assumption
#   traffic.control: our own assumption
#   traffic.control.every: from a specification, TS 22.125 table 7.2-1, direct stick steering
#   traffic.control.downlink: from a specification, TS 22.125 table 7.2-1, direct stick steering. Note: 24 octets, and 28 of headers
#   traffic.status: our own assumption
#   traffic.status.every: from a specification, TS 22.125 table 7.2-1, direct stick steering
#   traffic.status.uplink: from a specification, TS 22.125 table 7.2-1, direct stick steering. Note: 84 to 140 octets, and 28 of headers
based_on: camera_drone/1
open_session_after: 1s
mobility:
  model: random_waypoint
  speed: 60km/h
  pause: 0s
traffic:
  video:
    every: 33ms
    first: random
    uplink: {rate: {one_of: {4Mbps: "50%", 9Mbps: "50%"}}}
    session: 1
  control: {every: 40ms, first: random, downlink: {packets: 1, octets: 52}, session: 1}
  status:
    every: 40ms
    first: random
    uplink: {packets: 1, octets: {each_time: {from: 112, to: 168}}}
    session: 1
```

### `connected_car/1`

```yaml
# connected_car/1: Reports what it does while it drives, about an hour a day, and rarely when parked.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption. Note: it always moves, also while it is parked, because movement does not follow habits
#   behaviors.parked: our own assumption
#   behaviors.parked.traffic.state.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: as often as cars came there by night, 2.4 times an hour. The few drives by night come on top, so it is 3 to 4 times here
#   behaviors.drive.lasts: from a maker, Cisco, 2018, https://blogs.cisco.com/gcs/ciscoblogs/1/5ca718932290f.pdf, figure 4. Note: about 26 minutes for one way to work
#   behaviors.drive.traffic.telemetry: our own assumption
#   behaviors.drive.traffic.telemetry.uplink: from a maker, Cisco, 2018, https://blogs.cisco.com/gcs/ciscoblogs/1/5ca718932290f.pdf, figure 4. Note: 12 MB in 54 minutes
#   behaviors.drive.traffic.navigation: our own assumption
#   behaviors.drive.traffic.navigation.downlink: from a maker, Cisco, 2018, https://blogs.cisco.com/gcs/ciscoblogs/1/5ca718932290f.pdf, figure 4. Note: 5 MB in 54 minutes
#   habits: from a maker, Cisco, 2018, https://blogs.cisco.com/gcs/ciscoblogs/1/5ca718932290f.pdf, figure 4. Note: 54 minutes a day. The hours are our own assumption
#   early_or_late: our own assumption
based_on: connected_car/1
open_session_after: 1s
mobility:
  model: random_waypoint
  speed: 50km/h
  pause: 0s
behaviors:
  parked:
    lasts: 4h
    traffic:
      state:
        every: {each_time: {average: 25min}}
        first: every
        uplink: {size: 1kB}
        downlink: {size: 1kB}
        session: 1
  drive:
    lasts: 25min
    traffic:
      telemetry:
        every: {each_time: {average: 1min}}
        first: every
        uplink: {size: 220kB}
        session: 1
      navigation:
        every: {each_time: {average: 1min}}
        first: 1s
        uplink: {size: 1kB}
        downlink: {size: 90kB}
        session: 1
habits:
  night: {from: "22:00", spend: {parked: "99%", drive: "1%"}}
  day: {from: "06:00", spend: {parked: "95%", drive: "5%"}}
early_or_late: 1h
```

### `crowded_place/1`

```yaml
# crowded_place/1: Limits of a network whose cells are shared by hundreds of phones, as in a stadium.
# Sources:
#   cell.downlink: measured, counters of the 293 cells at 3.5 GHz with 100 MHz of an operator in Slovakia, doi.org/10.5281/zenodo.17815388. Note: worked out by us: what a cell carried, divided by the share of the radio that it used, if that was over 20%. The median with 200 phones and more is 269 Mbit/s
#   cell.uplink: measured, counters of the 293 cells at 3.5 GHz with 100 MHz of an operator in Slovakia, doi.org/10.5281/zenodo.17815388. Note: worked out by us: the median of the 75 quarters of an hour in which 20 phones and more sent at once
#   cell.delay: our own assumption. Note: between the 2.1 and 6.9 ms of arxiv.org/abs/2310.11000, which does not say whether they are for one direction
#   cell.queue: our own assumption
#   cell.phones: measured, counters of the 293 cells at 3.5 GHz with 100 MHz of an operator in Slovakia, doi.org/10.5281/zenodo.17815388. Note: rounded up from 1,753, the most that were connected at once. The real limit is unknown
#   links: our own assumption. Note: for n3 alone, TS 23.501 table 5.7.4-1 sets 20 ms aside for most traffic, and 1 to 5 ms for the most urgent
based_on: crowded_place/1
cell:
  downlink: 270Mbps
  uplink: 20Mbps
  delay: 4ms
  queue: 2MB
  phones: 1800
links:
  n2: {delay: 5ms}
  n3: {rate: 10Gbps, delay: 5ms, queue: 5MB}
  n6: {delay: 5ms}
```

### `everyday_phone/1`

```yaml
# everyday_phone/1: Chats, reads, watches and plays now and then, and is idle most of the day.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption. Note: a walk now and then, whatever the phone does
#   behaviors.idle: our own assumption. Note: what goes on in the background, half of it begun by a server
#   behaviors.idle.traffic.apps.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: chosen so that a phone comes about as often by day as phones did there, 26 times an hour
#   behaviors.idle.traffic.push.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: as for apps
#   behaviors.sleep: our own assumption. Note: as idle
#   behaviors.sleep.traffic.apps.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: chosen so that a phone comes about as often by night as phones did there, 12 times an hour
#   behaviors.sleep.traffic.push.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: as for apps
#   behaviors.chat.lasts: measured, Mining Mobile Software Use in the Wild, https://doi.org/10.5281/zenodo.24133771. Note: each activity took 122 to 133 seconds on average, with 36 people. News and shopping count as browsing, and if one of these follows another, they are one turn
#   behaviors.chat.traffic: measured, What-App?, https://doi.org/10.5281/zenodo.17722145. Note: the averages of 9 chat apps with text. Scripts used them, not people. We count the direction with more data as down, although the data calls it up
#   behaviors.social.lasts: measured, Mining Mobile Software Use in the Wild, https://doi.org/10.5281/zenodo.24133771. Note: as for chat
#   behaviors.social.traffic: measured, What-App?, https://doi.org/10.5281/zenodo.17722145. Note: 7 apps with feeds and short videos, used by scripts. That each size in this range is as likely is our own assumption
#   behaviors.browse.lasts: measured, Mining Mobile Software Use in the Wild, https://doi.org/10.5281/zenodo.24133771. Note: as for chat
#   behaviors.browse.traffic: from a specification, TR 36.814 §A.2.1.3.1. Note: FTP model 2, without the time that a page takes to load. What the phone sends is our own assumption
#   behaviors.watch.lasts: measured, Mining Mobile Software Use in the Wild, https://doi.org/10.5281/zenodo.24133771. Note: as for chat
#   behaviors.watch.traffic.video: our own assumption
#   behaviors.watch.traffic.video.every: measured, What-App?, https://doi.org/10.5281/zenodo.17722145. Note: video apps there loaded about every 4 to 5 seconds. Scripts used them, not people
#   behaviors.watch.traffic.video.uplink: measured, What-App?, https://doi.org/10.5281/zenodo.17722145. Note: 5 to 11 kB went the other way each time
#   behaviors.watch.traffic.video.downlink: from a specification, TR 26.925 §5.1. Note: 720p. Each phone keeps one rate
#   behaviors.listen.lasts: measured, Mining Mobile Software Use in the Wild, https://doi.org/10.5281/zenodo.24133771. Note: as for chat
#   behaviors.listen.traffic: measured, What-App?, https://doi.org/10.5281/zenodo.17722145. Note: 7 music apps, used by scripts
#   behaviors.play.lasts: measured, Mining Mobile Software Use in the Wild, https://doi.org/10.5281/zenodo.24133771. Note: as for chat
#   behaviors.play.traffic.moves: measured, Mobile Gaming QoE Dataset, https://doi.org/10.5281/zenodo.24051689. Note: the averages of 9 matches of three shooters. Each phone keeps one value
#   behaviors.play.traffic.world: measured, Mobile Gaming QoE Dataset, https://doi.org/10.5281/zenodo.24051689. Note: as for moves
#   habits: measured, Mining Mobile Software Use in the Wild, https://doi.org/10.5281/zenodo.24133771. Note: the average of 36 people over 3 days each, in whole percent. News and shopping count as browsing. All other use, such as maps and the camera, counts as idle. Real people differ by a factor of five
#   early_or_late: our own assumption
based_on: everyday_phone/1
open_session_after: 1s
mobility:
  model: random_waypoint
  speed: 5km/h
  pause: 30min
behaviors:
  sleep:
    lasts: 1h
    traffic:
      apps:
        every: {each_time: {average: 11min}}
        first: every
        uplink: {size: 1kB}
        downlink: {size: 2kB}
        session: 1
      push: {every: {each_time: {average: 11min}}, first: every, downlink: {size: 2kB}, session: 1}
  idle:
    lasts: 20min
    traffic:
      apps:
        every: {each_time: {average: 6min}}
        first: every
        uplink: {size: 1kB}
        downlink: {size: 2kB}
        session: 1
      push: {every: {each_time: {average: 6min}}, first: every, downlink: {size: 2kB}, session: 1}
  chat:
    lasts: 2min
    traffic:
      messages:
        every: {each_time: {average: 4s}}
        first: every
        uplink: {size: {each_time: {median: 400B, average: 2500B, at_most: 1MB}}}
        downlink: {size: {each_time: {median: 300B, average: 4300B, at_most: 1MB}}}
        session: 1
  social:
    lasts: 2min
    traffic:
      feed:
        every: {each_time: {average: 4s}}
        first: 1s
        uplink: {size: 15kB}
        downlink: {size: {each_time: {from: 340kB, to: 1200kB}}}
        session: 1
  browse:
    lasts: 2min
    traffic:
      pages:
        every: {each_time: {average: 5s}}
        first: 1s
        uplink: {size: 2kB}
        downlink: {size: 500kB}
        session: 1
  watch:
    lasts: 2min
    traffic:
      video:
        every: 5s
        first: 1s
        uplink: {size: 10kB}
        downlink: {rate: {from: 2Mbps, to: 5Mbps}}
        session: 1
  listen:
    lasts: 2min
    traffic:
      music:
        every: 4s
        first: 1s
        uplink: {size: 6kB}
        downlink: {rate: {from: 110kbps, to: 460kbps}}
        session: 1
  play:
    lasts: 2min
    traffic:
      moves:
        every: {from: 17ms, to: 43ms}
        first: every
        uplink: {packets: 1, octets: {from: 53, to: 80}}
        session: 1
      world:
        every: {from: 19ms, to: 50ms}
        first: every
        downlink: {packets: 1, octets: {from: 67, to: 196}}
        session: 1
habits:
  night: {from: "02:00", spend: {sleep: "98%", chat: "1%", browse: "1%"}}
  morning:
    from: "07:00"
    spend: {idle: "90%", chat: "2%", social: "3%", browse: "2%", watch: "1%", listen: "2%"}
  day:
    from: "10:00"
    spend:
      idle: "87%"
      chat: "3%"
      social: "3%"
      browse: "3%"
      watch: "2%"
      listen: "1%"
      play: "1%"
  evening:
    from: "18:00"
    spend:
      idle: "82%"
      chat: "4%"
      social: "5%"
      browse: "3%"
      watch: "3%"
      listen: "1%"
      play: "2%"
early_or_late: 1h
```

### `factory_sensor/1`

```yaml
# factory_sensor/1: Measures something slow in a factory, such as a temperature.
# Sources:
#   open_session_after: our own assumption
#   mobility: from a specification, TS 22.104 table 5.2-2
#   traffic.reading: our own assumption. Note: nobody answers
#   traffic.reading.every: from a specification, TS 22.104 table 5.2-2, process monitoring. Note: each sensor keeps its own time, without the deviation of up to 25% that is allowed there
#   traffic.reading.uplink: from a specification, TS 22.104 table 5.2-2, process monitoring. Note: 20 octets, and 28 of headers. Over Ethernet, as is typical there, no frame has less than 64
based_on: factory_sensor/1
open_session_after: 1s
mobility:
  model: still
traffic:
  reading:
    every: {from: 100ms, to: 60s}
    first: random
    uplink: {packets: 1, octets: 48}
    session: 1
```

### `gaming_phone/1`

```yaml
# gaming_phone/1: Plays an online game for about two hours a day.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption. Note: a walk now and then, whatever the phone does
#   behaviors.idle: our own assumption. Note: what goes on in the background, half of it begun by a server
#   behaviors.idle.traffic.apps.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: as everyday_phone, which comes about as often by day as phones did there, 26 times an hour. This one only comes about 20 times, because it does less besides
#   behaviors.idle.traffic.push.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: as for apps
#   behaviors.sleep: our own assumption. Note: as idle
#   behaviors.sleep.traffic.apps.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: as everyday_phone, which comes about as often by night as phones did there, 12 times an hour. This one only comes 10 or 11 times, because it does less besides
#   behaviors.sleep.traffic.push.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: as for apps
#   behaviors.play.lasts: measured, Mobile Gaming QoE Dataset, https://doi.org/10.5281/zenodo.24051689. Note: the average of the same 9 matches
#   behaviors.play.traffic.moves: measured, Mobile Gaming QoE Dataset, https://doi.org/10.5281/zenodo.24051689. Note: the averages of 9 matches of three shooters. Each phone keeps one value
#   behaviors.play.traffic.world: measured, Mobile Gaming QoE Dataset, https://doi.org/10.5281/zenodo.24051689. Note: as for moves
#   habits: our own assumption. Note: far more than the average phone
#   early_or_late: our own assumption
based_on: gaming_phone/1
open_session_after: 1s
mobility:
  model: random_waypoint
  speed: 5km/h
  pause: 30min
behaviors:
  sleep:
    lasts: 1h
    traffic:
      apps:
        every: {each_time: {average: 11min}}
        first: every
        uplink: {size: 1kB}
        downlink: {size: 2kB}
        session: 1
      push: {every: {each_time: {average: 11min}}, first: every, downlink: {size: 2kB}, session: 1}
  idle:
    lasts: 20min
    traffic:
      apps:
        every: {each_time: {average: 6min}}
        first: every
        uplink: {size: 1kB}
        downlink: {size: 2kB}
        session: 1
      push: {every: {each_time: {average: 6min}}, first: every, downlink: {size: 2kB}, session: 1}
  play:
    lasts: 6min
    traffic:
      moves:
        every: {from: 17ms, to: 43ms}
        first: every
        uplink: {packets: 1, octets: {from: 53, to: 80}}
        session: 1
      world:
        every: {from: 19ms, to: 50ms}
        first: every
        downlink: {packets: 1, octets: {from: 67, to: 196}}
        session: 1
habits:
  night: {from: "00:00", spend: {sleep: "100%"}}
  day: {from: "07:00", spend: {idle: "94%", play: "6%"}}
  evening: {from: "18:00", spend: {idle: "75%", play: "25%"}}
early_or_late: 1h
```

### `normal_day/1`

```yaml
# normal_day/1: Limits of a network with good cells and room for everybody.
# Sources:
#   cell.downlink: measured, speed tests of 819 Mbit/s with 80 MHz, arxiv.org/abs/2310.11000, and of 880 with 100 MHz, Xu et al., SIGCOMM 2020. Note: rounded down. They are of one phone with a good signal
#   cell.uplink: measured, arxiv.org/abs/2310.11000. Note: the best operator there reaches little more
#   cell.delay: our own assumption. Note: between the 2.1 and 6.9 ms of arxiv.org/abs/2310.11000, which does not say whether they are for one direction
#   cell.queue: our own assumption
#   cell.phones: measured, counters of the 293 cells at 3.5 GHz with 100 MHz of an operator in Slovakia, doi.org/10.5281/zenodo.17815388. Note: rounded up from 1,753, the most that were connected at once. The real limit is unknown
#   links: our own assumption. Note: for n3 alone, TS 23.501 table 5.7.4-1 sets 20 ms aside for most traffic, and 1 to 5 ms for the most urgent
based_on: normal_day/1
cell:
  downlink: 800Mbps
  uplink: 100Mbps
  delay: 4ms
  queue: 2MB
  phones: 1800
links:
  n2: {delay: 5ms}
  n3: {rate: 10Gbps, delay: 5ms, queue: 5MB}
  n6: {delay: 5ms}
```

### `simple_camera/1`

```yaml
# simple_camera/1: Sends video all the time.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption
#   traffic: our own assumption
based_on: simple_camera/1
open_session_after: 1s
mobility:
  model: still
traffic:
  video:
    every: 1s
    first: every
    uplink: {packets: 100, octets: 1358}
    downlink: {packets: 5, octets: 60}
    session: 1
```

### `simple_phone/1`

```yaml
# simple_phone/1: Mostly receives, about every 20 seconds.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption
#   traffic: our own assumption
based_on: simple_phone/1
open_session_after: 1s
mobility:
  model: still
traffic:
  app:
    every: {each_time: {from: 0s, to: 40s}}
    first: every
    uplink: {packets: 20, octets: 100}
    downlink: {packets: 100, octets: 1358}
    session: 1
```

### `simple_sensor/1`

```yaml
# simple_sensor/1: Rarely sends, and little.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption
#   traffic: our own assumption
based_on: simple_sensor/1
open_session_after: 1s
mobility:
  model: still
traffic:
  readings:
    every: {each_time: {from: 0s, to: 2min}}
    first: every
    uplink: {packets: 1, octets: 100}
    downlink: {packets: 1, octets: 60}
    session: 1
```

### `small_core/1`

```yaml
# small_core/1: Limits of a normal day, and a core on a small computer that has too much to do when many phones come at once.
# Sources:
#   cell.downlink: measured, speed tests of 819 Mbit/s with 80 MHz, arxiv.org/abs/2310.11000, and of 880 with 100 MHz, Xu et al., SIGCOMM 2020. Note: rounded down. They are of one phone with a good signal
#   cell.uplink: measured, arxiv.org/abs/2310.11000. Note: the best operator there reaches little more
#   cell.delay: our own assumption. Note: between the 2.1 and 6.9 ms of arxiv.org/abs/2310.11000, which does not say whether they are for one direction
#   cell.queue: our own assumption
#   cell.phones: measured, counters of the 293 cells at 3.5 GHz with 100 MHz of an operator in Slovakia, doi.org/10.5281/zenodo.17815388. Note: rounded up from 1,753, the most that were connected at once. The real limit is unknown
#   links: our own assumption. Note: for n3 alone, TS 23.501 table 5.7.4-1 sets 20 ms aside for most traffic, and 1 to 5 ms for the most urgent
#   functions: our own assumption
#   functions.amf.time: measured, Serverless5GC, arxiv.org/abs/2603.27618, table VI. Note: a research core. A registration with a data session takes its AMF 7.68 ms once and 2.33 ms twice, and here 14 messages, over which we split these 12.3 ms evenly, rounded up. The paper does not say whether the 7.68 ms contain waiting for others
#   functions.ausf.time: measured, Serverless5GC, arxiv.org/abs/2603.27618, table VI. Note: 0.80 ms for the step, split evenly over two messages
#   functions.udm.time: measured, Serverless5GC, arxiv.org/abs/2603.27618, table VI. Note: 0.74 to 0.84 ms for a step
#   functions.smf.time: measured, Serverless5GC, arxiv.org/abs/2603.27618, table VI. Note: 0.93 ms for the step, split evenly over the messages of a new data session
#   functions.upf.user_plane.packets: measured, Open5GS and free5GC on a virtual machine with two processors, github.com/s5uishida/simple_measurement_of_upf_performance_8. Note: about 166,000 packets were sent per second
#   functions.upf.user_plane.rate: measured, the same, 1.80 and 1.85 Gbit/s
based_on: small_core/1
cell:
  downlink: 800Mbps
  uplink: 100Mbps
  delay: 4ms
  queue: 2MB
  phones: 1800
links:
  n2: {delay: 5ms}
  n3: {rate: 10Gbps, delay: 5ms, queue: 5MB}
  n6: {delay: 5ms}
functions:
  amf: {at_once: 1, time: 900us, queue: 1000}
  ausf: {at_once: 1, time: 400us, queue: 1000}
  udm: {at_once: 1, time: 800us, queue: 1000}
  smf: {at_once: 1, time: 130us, queue: 1000}
  upf: {user_plane: {packets: 160000, rate: 1800Mbps, queue: 2MB}}
```

### `smart_meter/1`

```yaml
# smart_meter/1: Reports what a home uses, most often only once a day or every two hours.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption. Note: it is fixed to a wall
#   traffic.report: our own assumption
#   traffic.report.every: from a specification, TR 45.820 table E.2-1
#   traffic.report.uplink: from a specification, TR 45.820 tables E.2-1 and E.2-3. Note: the least and the average are as there, but without its few reports of up to 245 octets, and with the headers of IPv4 instead of IPv6
#   traffic.report.downlink: from a specification, TR 45.820 §E.2.2 and table E.2-3. Note: only the headers. There, half of the reports get an answer, and here all
based_on: smart_meter/1
open_session_after: 1s
mobility:
  model: still
traffic:
  report:
    every: {one_of: {24h: "40%", 2h: "40%", 1h: "15%", 30min: "5%"}}
    first: random
    uplink: {packets: 1, octets: {each_time: {from: 65, to: 91}}}
    downlink: {packets: 1, octets: 45}
    session: 1
```

### `smart_watch/1`

```yaml
# smart_watch/1: Uses its own connection for about three hours of the day.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption. Note: a walk now and then
#   behaviors.rest: our own assumption. Note: it sends nothing, because the phone of its owner is near
#   behaviors.active: our own assumption
#   behaviors.active.traffic.apps.uplink: measured, IMC 2018, https://conferences.sigcomm.org/imc/2018/papers/imc18-final33.pdf. Note: 3 kB in all, the average there. How much goes which way is our own assumption
#   behaviors.active.traffic.apps.downlink: measured, IMC 2018, https://conferences.sigcomm.org/imc/2018/papers/imc18-final33.pdf. Note: as for uplink
#   habits: measured, IMC 2018, https://conferences.sigcomm.org/imc/2018/papers/imc18-final33.pdf. Note: 3 hours a day there, but only on one day of the week, and only 34% of the watches sent anything. This one does so each day. The hours are our own assumption
#   early_or_late: our own assumption
based_on: smart_watch/1
open_session_after: 1s
mobility:
  model: random_waypoint
  speed: 5km/h
  pause: 30min
behaviors:
  rest: {lasts: 2h}
  active:
    lasts: 30min
    traffic:
      apps:
        every: {each_time: {average: 2min}}
        first: every
        uplink: {size: 500B}
        downlink: {size: 2500B}
        session: 1
habits:
  night: {from: "23:00", spend: {rest: "100%"}}
  day: {from: "07:00", spend: {rest: "81%", active: "19%"}}
early_or_late: 1h
```

### `streaming_phone/1`

```yaml
# streaming_phone/1: Watches videos for about two hours a day.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption. Note: a walk now and then, whatever the phone does
#   behaviors.idle: our own assumption. Note: what goes on in the background, half of it begun by a server
#   behaviors.idle.traffic.apps.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: as everyday_phone, which comes about as often by day as phones did there, 26 times an hour. This one only comes about 20 times, because it does less besides
#   behaviors.idle.traffic.push.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: as for apps
#   behaviors.sleep: our own assumption. Note: as idle
#   behaviors.sleep.traffic.apps.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: as everyday_phone, which comes about as often by night as phones did there, 12 times an hour. This one only comes 10 or 11 times, because it does less besides
#   behaviors.sleep.traffic.push.every: measured, https://arxiv.org/abs/2212.13248 §3.2. Note: as for apps
#   behaviors.watch.lasts: our own assumption
#   behaviors.watch.traffic.video: our own assumption
#   behaviors.watch.traffic.video.every: measured, What-App?, https://doi.org/10.5281/zenodo.17722145. Note: video apps there loaded about every 4 to 5 seconds. Scripts used them, not people. We count the direction with more data as down, although the data calls it up
#   behaviors.watch.traffic.video.uplink: measured, What-App?, https://doi.org/10.5281/zenodo.17722145. Note: 5 to 11 kB went the other way each time
#   behaviors.watch.traffic.video.downlink: from a specification, TR 26.925 §5.1. Note: 720p. Each phone keeps one rate
#   habits: our own assumption. Note: far more than the average phone
#   early_or_late: our own assumption
based_on: streaming_phone/1
open_session_after: 1s
mobility:
  model: random_waypoint
  speed: 5km/h
  pause: 30min
behaviors:
  sleep:
    lasts: 1h
    traffic:
      apps:
        every: {each_time: {average: 11min}}
        first: every
        uplink: {size: 1kB}
        downlink: {size: 2kB}
        session: 1
      push: {every: {each_time: {average: 11min}}, first: every, downlink: {size: 2kB}, session: 1}
  idle:
    lasts: 20min
    traffic:
      apps:
        every: {each_time: {average: 6min}}
        first: every
        uplink: {size: 1kB}
        downlink: {size: 2kB}
        session: 1
      push: {every: {each_time: {average: 6min}}, first: every, downlink: {size: 2kB}, session: 1}
  watch:
    lasts: 15min
    traffic:
      video:
        every: 5s
        first: 1s
        uplink: {size: 10kB}
        downlink: {rate: {from: 2Mbps, to: 5Mbps}}
        session: 1
habits:
  night: {from: "00:00", spend: {sleep: "100%"}}
  day: {from: "07:00", spend: {idle: "94%", watch: "6%"}}
  evening: {from: "18:00", spend: {idle: "75%", watch: "25%"}}
early_or_late: 1h
```

### `traffic_camera/1`

```yaml
# traffic_camera/1: Films a street and sends the video all day.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption. Note: it is fixed to a pole
#   traffic.video: our own assumption. Note: 25 pictures a second, all of the same size
#   traffic.video.uplink: from a specification, TR 38.875 §4, video surveillance. Note: each camera keeps one rate
#   traffic.video.downlink: from a specification, RFC 9293 §3.8.6.3 and RFC 7323 §3.2. Note: TCP confirms every second packet, here with the 12 of an average picture
based_on: traffic_camera/1
open_session_after: 1s
mobility:
  model: still
traffic:
  video:
    every: 40ms
    first: random
    uplink: {rate: {from: 2Mbps, to: 4Mbps}}
    downlink: {packets: 6, octets: 52}
    session: 1
```

### `vehicle_tracker/1`

```yaml
# vehicle_tracker/1: Says where a taxi or van is while it drives through a city.
# Sources:
#   open_session_after: our own assumption
#   mobility: our own assumption. Note: it never stops
#   mobility.speed: from a specification, TR 37.868 §B.2. Note: the average that is assumed there
#   traffic.position: our own assumption. Note: nobody answers
#   traffic.position.every: from a specification, TR 37.868 §B.2. Note: typical for taxis in Beijing, in 2011
#   traffic.position.uplink: from a specification, TR 37.868 §B.2. Note: about 100 octets, and 28 of headers
based_on: vehicle_tracker/1
open_session_after: 1s
mobility:
  model: random_waypoint
  speed: 40km/h
  pause: 0s
traffic:
  position:
    every: {from: 10s, to: 15s}
    first: random
    uplink: {packets: 1, octets: 128}
    session: 1
```
