# Datasets

`sim` records a run in a directory that stands on its own:

```sh
cargo run -- sim scenarios/one-ping.yaml runs/first
```

The directory must not exist yet, so a run never overwrites another.

| File | Holds | Written |
|---|---|---|
| `scenario.yaml` | A copy of the scenario file | Always |
| `n2.pcapng` | The messages between gNBs and the AMF, with those of phones inside | If `interfaces` in `capture` has `n2` |
| `n3.pcapng` | The packets of phones in tunnels (GTP-U) between gNBs and the UPF | If `interfaces` has `n3` |
| `n4.pcapng` | The messages between SMF and UPF (PFCP) | If `interfaces` has `n4` |
| `keys.json` | The test keys of the phones | If `export_keys` in `capture` is `true` |
| `manifest.json` | What ran, and a checksum of each file above | Always, last |
| `host.json` | When the run started, how long it took and on what kind of machine | Always |

If `manifest.json` is missing, empty or not valid JSON, the recording was cut short,
for example by a full disk.

## Repeat a run

Run `scenario.yaml` with the version of Rusty Core that the manifest names. The
command prints the checksum of the manifest at the end. If it is the same as
before, so is every file but `host.json`, which the manifest leaves out for this
reason. Until the first release every build has the version 0.0.0, so also note the
commit that you used.

CI runs a ping through the core twice as a native program and once as wasm, as a browser would,
and compares every event and every file but `host.json`. If this check fails, it
prints the first event that differs, or the first file if all events are the same. It
also names each file that differs from what `sim` records. Run it with `scripts/check-repeatable.sh`.

| Key in `manifest.json` | Says |
|---|---|
| `format` | Version of the layout of the directory and its JSON files, always 1 for now |
| `version` | Version of Rusty Core |
| `scenario` | [Hash of the scenario](scenarios.md#hash), which a comment does not change |
| `seed` | Start of all random streams |
| `files` | Length in octets and SHA-256 of each file |

## Capture

Open a `.pcapng` file with Wireshark. We check it with version 4.2. A simulation has no network,
so some of what it shows is made up:

- **Time** is virtual and starts at 0, which Wireshark shows as 1 January 1970.
- **Packets** have correct checksums, and there is one for each message. On N2 they are
  SCTP over IPv6, without a handshake or acknowledgements, as if the capture began
  later. On N3 and N4 they are UDP over IPv4.
- **Addresses** on N2 come from the range for documentation. On N3 and N4 they are
  [those that the nodes use](scenarios.md#run). The file has the name of each.
- **A comment** such as "stands for 100 packets with 135800 octets" marks a packet on N3 that is
  sent in place of others, see [`real_packets`](scenarios.md#traffic).
- **The packet identifier** is the number of the event in which the message was sent.

Every message is recorded once, when it is sent, even if nobody gets it. So
[faults](scenarios.md#faults) do not show in a capture: a changed message is there as it was
before, and a copy is missing.

K_gNB, the key that the AMF gives a gNB, is always replaced by zeros. If a message
cannot be decoded, nobody can say where it holds a key, so all of it is zeros. N3 and N4
carry no keys.

## Encrypted messages

With `ciphering: nea2`, the default, most messages of a phone are encrypted, and
Wireshark cannot decrypt them, not even with keys. There are two ways to read them:

- Run the scenario with `ciphering: nea0`, and turn on "Try to detect and decode
  5G-EA0 ciphered messages" in Wireshark.
- Set `export_keys: true`, and decrypt them in a program of your own with `keys.json`.

`keys.json` has K and OPc of each phone, and one entry in `authentications` for each
challenge. Its `rand` is the RAND of an Authentication Request in the capture. After
that request, `k_nas_enc` decrypts the messages of the phone with 128-NEA2 and
`k_nas_int` checks them with 128-NIA2 (TS 33.501 Annex D). Values are hexadecimal.

If the phones conceal their permanent identity, `home_network_key` has the private key that
reveals it, and the `profile` of TS 33.501 §C.3.4 that it is for.

These are test keys from the seed of the scenario. Who has `scenario.yaml` can
compute them, with or without `keys.json`.
