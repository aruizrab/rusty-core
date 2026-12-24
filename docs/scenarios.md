# Scenarios

A scenario is one YAML file that describes a whole experiment. The same
scenario, seed and version of Rusty Core give the same bytes in simulation.

## Run

```sh
cargo run -- sim scenarios/one-registration.yaml [directory]
```

This prints the hash of the scenario, its seed, and one line for each thing that
happens: virtual time in seconds, the node, and what it did. Of a message it
shows only the name and length, because some messages carry keys. The exit code
is 0 if the run did what it should, 2 if the command is wrong, and 1 otherwise.
A run fails if, at the end:

- a gNB is not connected to the core;
- a phone is not registered, although the timeline makes it register and its
  `subscription` is `valid`;
- a phone is registered, although the core should not know it or has a wrong key.

**Not everything can be simulated so far.** `sim` refuses the following, rather
than leave it out:

- phones, unless `concealment` in `network.security` is `none`;
- steps other than `register`;
- capturing `n1` by itself. Its messages are inside those of `n2`;
- a gNB or phone named `amf`, `ausf`, `udm` or `timeline`, or a gNB and a phone with
  the same name. The output could not tell them apart.

A phone can `register` several times. It then drops its connection, whatever it is
doing, and starts again with the temporary identity and the keys that it has. If a
registration fails, the phone tries again by itself like a real one, for example ten
seconds after the core did not answer. For that, `stop` has to leave enough time.

With a directory, the run is also [recorded](datasets.md) there.

You can check any scenario without running it:

```sh
cargo run -- validate scenarios/one-phone.yaml
```

This prints the hash, or each problem with its line and column.

## Format

Start from [`one-phone.yaml`](../scenarios/one-phone.yaml).
[`scenario.schema.json`](scenario.schema.json) describes every key. Editors
that support JSON Schema use it for completion when the file starts with:

```yaml
# yaml-language-server: $schema=../docs/scenario.schema.json
```

| Section | Says |
|---|---|
| `format` | Version of the file format, always 1 for now |
| `seed` | Start of all random streams |
| `network` | Identity of the network, its slices and how it protects signaling |
| `gnbs` | Simulated base stations, by name |
| `phones` | Simulated phones, by name, and whether the core knows them |
| `timeline` | What each phone does and when |
| `capture` | Interfaces to record, and whether to export the test keys |
| `stop` | When the run ends |

Quote identifiers that consist only of digits, such as `"1"` or `"000001"`.
`validate` also reads them without quotes, but an editor takes them for numbers
and marks them as wrong.

Every section is required, and unknown keys are errors, so a file never relies
on something that this version ignores.

Subscriber keys are not in the file. They are generated from the seed. Every
phone may use all slices of the network, at most 16. The lowest one is its
default, which it gets when it does not ask for a slice.

A scenario must also make sense as a whole. For example, a phone must connect to
a gNB that exists, and no step may come after the end of the run. After each
`register`, the phone can leave once and the network can remove it once. Both may
happen, so that they can collide. The schema cannot express these rules, so use
`validate` to be sure.

## Protection of signaling

Once a phone is authenticated, NAS signaling is always protected against changes
and replay with 128-NIA2. `ciphering` in `network.security` decides whether it is
also encrypted:

| Value | Algorithm | A capture is readable |
|---|---|---|
| `nea2`, the default | 128-NEA2 | with the keys, see `export_keys` |
| `nea0` | None | without keys |

To read `nea0` messages, Wireshark needs the option "Try to detect and decode
5G-EA0 ciphered messages" of its NAS-5GS protocol.

NEA1, NIA1, NEA3 and NIA3 are not implemented. They use SNOW 3G and ZUC. NIA0,
which would leave signaling open to changes, cannot be chosen.

## Hash

The hash identifies what a scenario means. It stays the same when you change:

- formatting, comments or the order of keys, names, slices and interfaces;
- how a time is written, such as `1s` or `1000ms`;
- whether a default is spelled out.

It also leaves out the seed, so runs of one scenario with several seeds share a
hash. Record both. A new version of Rusty Core may change the hash of a file
until version 1.0.
