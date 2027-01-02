# Quick start

This records a small 5G network, opens what its nodes said to each other in Wireshark, and
queries everything that happened as a table. You need no knowledge of the 3GPP
specifications.

**Rusty Core is not a production core.** It simulates a network, with simulated phones and test
keys, for research and tests. It is pre-alpha: do not connect it to a real network or give it real
subscribers.

## 1. Install the tools

| Tool | For |
|---|---|
| [Wireshark](https://www.wireshark.org/download.html) 4.2 or later, with its command `tshark` | Opening captures |
| The [command line client of DuckDB](https://duckdb.org/docs/2.0/installation?environment=cli) | Querying tables |

You also need Linux on x86-64 or ARM64. We check this guide on Ubuntu 24.04. Install Rusty Core in your home directory,
which needs no root:

```sh
tag=v0.10.0-rc.1
curl -fsSL https://raw.githubusercontent.com/aruizrab/rusty-core/main/install.sh | sh -s -- --version $tag
export PATH="$PATH:$HOME/.local/bin"
```

If you did that already, as the readme says, go on with the next step. [Installing](install.md) says what the script changes and
checks, how to remove it, and what works on other systems.

Everything below happens in a new directory, with a copy of the example scenarios:

```sh
mkdir rusty-core-quick-start
cd rusty-core-quick-start
cp -r ~/.local/share/rusty-core/current/scenarios .
```

If you read this on the branch `main`, it can be ahead of that release. Then use
[the guide of the release](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/quick-start.md) instead.

## 2. Record a run

[`one-ping.yaml`](../scenarios/one-ping.yaml) is a scenario: a file that describes an
experiment. A phone registers through a base station (gNB), opens a data session and pings a host
twice.

```sh
rusty-core sim scenarios/one-ping.yaml runs/first
```

The run takes less than a second, because its time is virtual. It prints one line for each thing
that happens, and ends like this:

```text
...
4.000000000  phone-1   got the answer of 198.51.100.1 to a ping in data session 1 after 0ns
5.000000000  end: 1 of 1 gNBs connected, 1 of 1 phones registered, 1 data sessions open, 2 pings answered
recorded in runs/first, sha256:...
```

The ping takes no time because nothing in this network is slow, until you
[change that](#5-make-something-go-wrong).

`runs/first` is now a dataset that stands on its own:

| File | Holds |
|---|---|
| `n1.pcapng`, `n2.pcapng`, `n3.pcapng`, `n4.pcapng` | Captures: the signaling between phone and core (N1), and between gNB and core (N2), the packets of phones (N3), and how the core controls its packet gateway, the UPF (N4) |
| `n1-decrypted.pcapng` | A copy of N1 without encryption, because this scenario asks for it |
| `events.parquet` | Everything that happened, as a table. A scenario can [ask for JSONL](datasets.md#events) too, or instead |
| `metrics.txt` | What was measured every second, for Prometheus |
| `validation.json` | Whether the dataset is [valid](datasets.md#is-the-dataset-valid), and why not |
| `scenario.yaml`, `manifest.json` | What ran, and a checksum of each file |
| `keys.json` | The test keys of the phone, because this scenario exports them |
| `host.json` | When and on what kind of machine it ran |

[Datasets](datasets.md) describes the whole layout and every column.

## 3. Open a capture

Open `runs/first/n2.pcapng` in Wireshark to see the phone register: Registration
request, Authentication request and so on. After that, most messages of the phone are encrypted, as
in a real network. Open `n1-decrypted.pcapng` to
read them. [Datasets](datasets.md#encrypted-messages) says how it differs from what was sent.

`n3.pcapng` has the two pings on their way between the gNB and the UPF. You can also list
them in the terminal:

```sh
tshark -r runs/first/n3.pcapng
```

```text
    1 0.000000000     10.0.0.1 → 198.51.100.1 GTP <ICMP> 128 Echo (ping) request  id=0x0001, seq=1/256, ttl=64
    2 0.000000000 198.51.100.1 → 10.0.0.1     GTP <ICMP> 128 Echo (ping) reply    id=0x0001, seq=1/256, ttl=64 (request in 1)
    3 1.000000000     10.0.0.1 → 198.51.100.1 GTP <ICMP> 128 Echo (ping) request  id=0x0001, seq=2/512, ttl=64
    4 1.000000000 198.51.100.1 → 10.0.0.1     GTP <ICMP> 128 Echo (ping) reply    id=0x0001, seq=2/512, ttl=64 (request in 3)
```

`tshark` counts the time from the first packet of the file.

## 4. Query the table

A capture shows one place in the network. The table has all of them. This follows the first ping,
which the phone sends 3 seconds after the start:

```sh
duckdb -box -c "
  SELECT node, peer, interface, octet_length(octets) AS octets
  FROM 'runs/first/events.parquet'
  WHERE kind = 'sent' AND time_ns = 3_000_000_000
  ORDER BY id"
```

```text
┌──────────┬──────────┬───────────┬────────┐
│   node   │   peer   │ interface │ octets │
├──────────┼──────────┼───────────┼────────┤
│ timeline │ phone-1  │ command   │ NULL   │
│ phone-1  │ gnb-1    │ radio     │ 84     │
│ gnb-1    │ upf      │ n3        │ 100    │
│ upf      │ internet │ n6        │ 84     │
│ internet │ upf      │ n6        │ 84     │
│ upf      │ gnb-1    │ n3        │ 100    │
│ gnb-1    │ phone-1  │ radio     │ 84     │
└──────────┴──────────┴───────────┴────────┘
```

The timeline of the scenario tells the phone to ping. The packet then goes to the gNB, through a
tunnel to the UPF, which makes it longer, and to a host in the data network `internet`. The
answer comes back the same way.

The table also has measurements for every second, with the names that 3GPP gives them for real
networks. This shows the registered phones, the open data sessions and the octets that the UPF gets
from the gNB:

```sh
duckdb -box -c "
  PIVOT (
    SELECT time_ns / 1e9 AS seconds, name, (data->>'value')::BIGINT AS value
    FROM 'runs/first/events.parquet'
    WHERE kind = 'measured'
  )
  ON name IN ('RM.RegisteredSubNbrMax', 'SM.SessionNbrMax', 'GTP.InDataOctN3UPF')
  USING sum(value)
  ORDER BY seconds"
```

```text
┌─────────┬────────────────────────┬──────────────────┬────────────────────┐
│ seconds │ RM.RegisteredSubNbrMax │ SM.SessionNbrMax │ GTP.InDataOctN3UPF │
├─────────┼────────────────────────┼──────────────────┼────────────────────┤
│ 1.0     │ 1                      │ 0                │ 0                  │
│ 2.0     │ 1                      │ 1                │ 0                  │
│ 3.0     │ 1                      │ 1                │ 100                │
│ 4.0     │ 1                      │ 1                │ 100                │
│ 5.0     │ 1                      │ 1                │ 0                  │
└─────────┴────────────────────────┴──────────────────┴────────────────────┘
```

The phone registers after 1 second, opens its session after 2, and pings after 3 and 4. What happens
at the end of a second still belongs to it.
[Datasets](datasets.md#measurements) lists all measurements.

## 5. Make something go wrong

A step of the timeline can also break something. Copy the file, and add a step to its end that delays the
first packet from the gNB to the UPF by 20 milliseconds:

```sh
cp scenarios/one-ping.yaml runs/late.yaml
cat >>runs/late.yaml <<'END'
  slow-tunnel: {at: 3s, who: {interface: n3, to: upf}, do: delay, by: 20ms, count: 1}
END
rusty-core sim runs/late.yaml runs/late
```

In the table of this run, each event that follows from the fault has a `label`, which is the
`id` of the row of the fault. That can help to train or judge a program that looks for faults. A
label [misses some effects](datasets.md#labels), such as an answer that never comes because a
message was dropped. This lists what the nodes reported, with the fault behind it:

```sh
duckdb -box -c "
  SELECT event.time_ns / 1e9 AS seconds, event.node, event.kind, event.name,
    fault.data->>'fault' AS because_of
  FROM 'runs/late/events.parquet' AS event
  LEFT JOIN 'runs/late/events.parquet' AS fault ON event.label = fault.id
  WHERE event.kind IN ('fault', 'reported') AND event.time_ns >= 3_000_000_000
  ORDER BY event.id"
```

```text
┌─────────┬──────────┬──────────┬──────────────┬─────────────┐
│ seconds │   node   │   kind   │     name     │ because_of  │
├─────────┼──────────┼──────────┼──────────────┼─────────────┤
│ 3.0     │ gnb-1    │ fault    │ Delayed      │ NULL        │
│ 3.02    │ internet │ reported │ PingAnswered │ slow-tunnel │
│ 3.02    │ phone-1  │ reported │ PingAnswered │ slow-tunnel │
│ 4.0     │ internet │ reported │ PingAnswered │ NULL        │
│ 4.0     │ phone-1  │ reported │ PingAnswered │ NULL        │
└─────────┴──────────┴──────────┴──────────────┴─────────────┘
```

The first row is the fault itself. Only the first ping is late because of it. The second one, a
second later, has no label.

## 6. Repeat it

The same scenario and version of Rusty Core give the same bytes. The manifest has the
checksums of all other files except `host.json`, so it is enough to compare that:

```sh
rusty-core sim scenarios/one-ping.yaml runs/again
cmp runs/first/manifest.json runs/again/manifest.json && echo "the same"
```

```text
...
the same
```

A run never overwrites another. To use a name again, delete its directory first.

## Where to go next

- [Scenarios](scenarios.md) describes the file format: many phones, traffic, faults and phones that
  misbehave. [`faults.yaml`](../scenarios/faults.yaml) and
  [`traffic.yaml`](../scenarios/traffic.yaml) are larger examples, and
  [`first-dataset.yaml`](../scenarios/first-dataset.yaml) has all of it with 1,000 phones.
- [Datasets](datasets.md) describes the files and what each label means and misses.
- [Speed and memory](performance.md) says how large a run can be.
- Something does not work, or this guide is unclear?
  [Open an issue](https://github.com/aruizrab/rusty-core/issues/new/choose).
