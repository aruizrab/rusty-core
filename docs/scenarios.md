# Scenarios

A scenario is one YAML file that describes a whole experiment. The same
scenario, seed and version of Rusty Core give the same bytes in simulation.

**Nothing runs scenarios yet.** For now you can only check them:

```sh
cargo run -- validate scenarios/one-phone.yaml
```

This prints the hash of the scenario, or each problem with its line and column.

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

## Hash

The hash identifies what a scenario means. It stays the same when you change:

- formatting, comments or the order of keys, names, slices and interfaces;
- how a time is written, such as `1s` or `1000ms`;
- whether a default is spelled out.

It also leaves out the seed, so runs of one scenario with several seeds share a
hash. Record both. A new version of Rusty Core may change the hash of a file
until version 1.0.
