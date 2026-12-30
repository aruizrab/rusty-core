# Presets

A preset is a [profile](scenarios.md#profiles) that comes with Rusty Core, so that a scenario can have typical phones without
numbers of your own. A group names one as it is, or a profile changes some of its values:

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

`rusty-core presets` lists them, and `rusty-core presets simple_phone/1` prints one as a profile that you can copy.

## How a profile changes a preset

- **Streams are changed one by one**, by their names. Those that the profile does not name stay as they are.
- **Every other key replaces the whole value**, also in a stream. With `uplink: {size: 1kB}`, nothing is left of the
  `uplink` of the preset.
- **`none` takes something out**, such as `traffic: none`, `open_session_after: none` or `traffic: {app: none}`.
- **What the preset leaves out** has the default of [every group](scenarios.md#groups): the subscription, the slices and the
  server.
- A profile builds on one preset, and not on another profile.

## Versions

The version is part of the name, and you have to write it. **The values of a version never change** once a release has it,
also a release candidate. Better values get a new version, and the old one stays, so an old scenario still means the
same. `validate` gives a hint if there is a newer version, but never takes it by itself.

The hash of a scenario and its recording have the values and not only the name:

- A preset and the same values written by hand give the same [hash](scenarios.md#hash).
- A recording of a scenario with presets has the file [`scenario-full.yaml`](datasets.md#repeat-a-run), in which all of their
  values are written out.

## Where the values come from

Every value has a source. The ones below are **our own assumptions, not measurements**: round numbers for trying things
out. For a study of real traffic, write your own numbers. Realistic presets come with
[#722](https://github.com/aruizrab/rusty-core/issues/722).

## To add or improve one

Each version has a file in `crates/portable/scenario/presets/`, with what it is, its values, and for each value where it comes
from:

| `kind` of a source | The value |
|---|---|
| `assumption` | is our own |
| `measured` | was measured by others. `from` says by whom and where to read it |
| `specification` | is from a specification that `from` names |
| `maker` | is from the maker of such devices. `from` says where to read it |

Write out every key that has a default, because defaults can change, and tests refuse a preset without them. Then add
the file to the table in `presets.rs`, its line to `checksums.txt`, which a test prints, and run `scripts/document-presets.sh`.
`scripts/check-presets.sh` compares the checksums with those of all releases. A source can be corrected without a new
version.

## The presets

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
