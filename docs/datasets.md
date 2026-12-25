# Datasets

`sim` records a run in a directory that stands on its own:

```sh
cargo run -- sim scenarios/one-ping.yaml runs/first
```

The directory must not exist yet, so a run never overwrites another.

| File | Holds | Written |
|---|---|---|
| `scenario.yaml` | A copy of the scenario file | Always |
| `events.jsonl`, `events.parquet` | [Everything that happened](#events), as a table in two formats | Always |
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
Parquet files also depend on the program that writes them, so its version is fixed.

| Key in `manifest.json` | Says |
|---|---|
| `format` | Version of the layout of the directory and its JSON files, always 1 for now. New files and new keys can come without a new version, so skip those you do not know |
| `version` | Version of Rusty Core |
| `scenario` | [Hash of the scenario](scenarios.md#hash), which a comment does not change |
| `seed` | Start of all random streams |
| `tables` | Version of the columns of the [event tables](#events) (`schema`), and what wrote the Parquet file (`parquet_writer`) |
| `files` | Length in octets and SHA-256 of each file |

## Events

`events.jsonl` and `events.parquet` have the same rows, one for each event, in the order
in which things happened. Any tool for tables reads them. With
[DuckDB](https://duckdb.org), this shows what the nodes reported:

```sql
SELECT time_ns / 1e9 AS seconds, node, name, data
FROM 'runs/first/events.parquet' WHERE kind = 'reported' ORDER BY id;
```

| Column | Type | Holds |
|---|---|---|
| `id` | 64-bit number | The number of the event. It rises, and some numbers are missing |
| `cause` | 64-bit number | The `id` of the event that led to this one |
| `label` | 64-bit number | The `id` of the fault or misbehavior behind this event, see [Labels](#labels) |
| `time_ns` | 64-bit number | Virtual time in nanoseconds since the start |
| `node` | Text | The node that did it, or that it happened to |
| `kind` | Text | What happened, see below |
| `peer` | Text | The other node of a message |
| `timer` | 64-bit number | For a timer, the `id` of the event that set it |
| `expires_ns` | 64-bit number | When a timer that is set will expire, as `time_ns` |
| `interface` | Text | Where a message was sent, see below |
| `name` | Text | The name of the message, timer or report |
| `octets` | Octets, in JSONL as hexadecimal text | The message as it was sent |
| `data` | JSON | What there is to know apart from `octets` |

A value that does not apply is null in Parquet and absent in JSONL. Numbers have no
sign and can need all 64 bits, also in `data`, so do not read them as floating point.

| `kind` | Means | `cause` |
|---|---|---|
| `started` | The node started. `number` in `data` is what `data` in other rows calls it, except that the AMF has numbers of its own for phones | None, or the `fault` that made it start again |
| `sent` | It sent a message | What the node was handling |
| `received` | A message arrived | Its `sent` row, or the last `fault` that struck it |
| `lost` | A message or timer was for a node that does not exist | As if it had arrived |
| `timer_set`, `timer_cancelled` | It set or cancelled a timer | What the node was handling |
| `timer_expired` | A timer expired | Its `timer_set` row |
| `reported` | The node says that its state changed, or that something went wrong | What the node was handling |
| `fault` | A [fault](scenarios.md#faults) of the scenario struck a message of the node, or the node itself | The `sent` row of the message, or the `fault` that struck it before. None if it struck a node |

Apart from the number of a node that starts, `octets` and `data` are only where a message is
sent or changed, a timer is set, a node reports or a fault strikes. Follow `cause` or `timer` to
get them for the other rows.

`data` of a fault has its name in the scenario as `fault`. `name` is what it did:

| `name` | Means |
|---|---|
| `Dropped` | The message never arrives |
| `Delayed` | It arrives later, by `by_ns` in `data` |
| `Changed` | It arrives as in `octets` of this row |
| `Duplicated` | A copy arrives too, `after_ns` later. This row is the cause of the copy only |
| `Restarted` | The node lost its state and starts again |
| `Disconnected` | The node and `peer` lost their association. Both get an `N2Lost`, which is no real message, except an AMF that restarts at that moment |
| `LostUnderWay` | A message to `peer` was lost with the association. `request` in `data` is the row that would have caused its arrival, and `cause` is the `Disconnected` row |

| `interface` | Between | Content |
|---|---|---|
| `n1` | Phone and gNB, for the AMF | The NAS message in `octets`. One that its header calls encrypted has no `name`, also with `nea0` |
| `radio` | Phone and gNB | Everything else on the radio, which is not encoded. User packets are in `octets` |
| `n2`, `n3`, `n4` | As in the [captures](#capture) | The NGAP, GTP-U or PFCP message in `octets`. It has no `name` if it cannot be read |
| `n6` | UPF and data network | The IP packet in `octets` |
| `namf`, `nausf`, `nsmf`, `nudm` | Core functions, by the service that they use | The request or response in `data`, because it is not encoded. Octets in it are lists of numbers |
| `command` | The timeline and a phone, the AMF or an SMF | What the [step](scenarios.md#steps) makes it do |

A packet with `stands_for` in `data` is an example for that many packets.

The tables hold no keys: they are zeros, as in the captures. They do hold the permanent
identities (SUPI) of the simulated phones in the clear.

`schema` in the manifest, and `rusty_core.schema` in the metadata of the Parquet file,
change when a column does, or what it means. The values of `name` and the fields in `data`
follow the program and can change with every version until 1.0. There are no
measurements yet, so they have no rows.

### Labels

If a scenario has [faults](scenarios.md#faults) or
[phones that misbehave](scenarios.md#misbehaving-phones), `label` says which events come from
them. It leads to a row of one of two kinds:

- a `fault` row, with the name of the fault in `data`
- the row in which a phone reports that it `Misbehaves`, with how it does in `data`

Labels come from causes alone. The label of a row is, in this order:

1. its `cause`, if that is a `fault` row
2. a `Misbehaves` row before it with the same `cause`, because a phone reports this first and then
   does it, all while it handles one input
3. the label of its `cause`

So everything that follows from a fault or a misbehavior has its label, until another one comes
in between. The row that a label leads to can have a label too, for example if a fault delays a
message of a phone that misbehaves. Follow it to find all of them.

A label also marks what would have followed without it, such as
the answer to a message that was only late. It misses what has no such trail:

- **What did not happen.** If a message is dropped, its receiver does nothing. The sender may try
  again when a timer expires, but it was the sending that set this timer, and not the fault.
- **What a node remembers.** After a restart, an AMF does not know a phone that sends it a
  message. It refuses the phone because of that message.

To find these too, compare with a run of the same scenario and seed without the fault.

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
before, and a copy is missing. The [event tables](#events) have both.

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
