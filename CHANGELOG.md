# Changelog

Notable changes to this project, in the format of
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). Entries that fix a
vulnerability name its CVE or advisory. [Releasing](docs/releasing.md#version-and-changelog)
says how a new section is made.

## [Unreleased]

## [0.3.0] - 2026-12-26

- Phones that lost their connection ask the network for it when they have something to send. In the
  events of a run, the reason `NotConnected` of `PingNotSent` and `BurstNotSent` is now
  `NotRegistered`.
- Phones with traffic therefore notice that the AMF restarted, and register again. A scenario with
  lost connections or restarts gives another run than with version 0.2.0.

### Features

- **ue:** send pings and traffic after a phone lost its connection ([#395](https://github.com/aruizrab/rusty-core/pull/395))
- **run:** let phones reach real networks with pings and UDP ([#391](https://github.com/aruizrab/rusty-core/pull/391))
- **core:** bring the user plane back when a phone asks for it ([#392](https://github.com/aruizrab/rusty-core/pull/392))
- **run:** leave identities and user packets out of recordings ([#386](https://github.com/aruizrab/rusty-core/pull/386))
- **core:** take the user plane down when a connection ends ([#380](https://github.com/aruizrab/rusty-core/pull/380))
- **run:** limit what strangers can make the AMF remember ([#383](https://github.com/aruizrab/rusty-core/pull/383))
- **run:** decide which gNBs may attach ([#378](https://github.com/aruizrab/rusty-core/pull/378))
- **core:** let idle phones ask for service ([#375](https://github.com/aruizrab/rusty-core/pull/375))
- run the core in real time for outside radios, not in released programs yet ([#371](https://github.com/aruizrab/rusty-core/pull/371))
- **radio:** model how well phones hear each gNB ([#367](https://github.com/aruizrab/rusty-core/pull/367))
- **crypto:** derive the keys for handovers ([#358](https://github.com/aruizrab/rusty-core/pull/358))

### Fixes

- **run:** keep phones away from the gNBs and their tunnels ([#399](https://github.com/aruizrab/rusty-core/pull/399))
- **transport:** start again while the kernel closes old associations ([#357](https://github.com/aruizrab/rusty-core/pull/357))

### Performance

- **setup:** need a twelfth less memory for each phone ([#388](https://github.com/aruizrab/rusty-core/pull/388))
- **dataset:** record a run in less time ([#385](https://github.com/aruizrab/rusty-core/pull/385))

## [0.2.0] - 2026-12-26

The first release: a 5G core and its simulated phones and radios in one program, for Linux.
The same scenario and seed give the same run in the same version, byte for byte.

- Phones register with 5G-AKA, encrypted identities and protected signaling, open IPv4 data
  sessions, send traffic and leave again. AMF, SMF, UPF, AUSF and UDM serve them.
- A [scenario file](docs/scenarios.md) describes an experiment: groups of phones and their traffic,
  steps of single phones, faults, and phones that misbehave.
- `rusty-core sim` runs it, and can [record the run](docs/datasets.md): captures for Wireshark, every
  event as a table in JSONL and Parquet with labels for faults, and measurements after TS 28.552.
- 100,000 phones run and are recorded within our [targets for time and memory](docs/performance.md).
- Everything is simulated in one process. The core opens no sockets yet, so outside phones and
  radios cannot connect.

The [quick start](docs/quick-start.md) goes from here to a recorded run, and
[Download and verify](README.md#download-and-verify) shows how to check a file.

### Features

- **sctp:** choose user space or kernel SCTP at startup ([#344](https://github.com/aruizrab/rusty-core/pull/344))
- **dataset:** add a decrypted copy of the messages of phones to a run ([#337](https://github.com/aruizrab/rusty-core/pull/337))
- **sctp:** implement SCTP in user space, not used for N2 yet ([#338](https://github.com/aruizrab/rusty-core/pull/338))
- **dataset:** name the commit in the manifest and the version ([#321](https://github.com/aruizrab/rusty-core/pull/321))
- **dataset:** capture N1 by itself ([#315](https://github.com/aruizrab/rusty-core/pull/315))
- **dataset:** measure every run after TS 28.552 ([#309](https://github.com/aruizrab/rusty-core/pull/309))
- **dataset:** label what follows from a fault ([#292](https://github.com/aruizrab/rusty-core/pull/292))
- **ue:** simulate phones that misbehave ([#277](https://github.com/aruizrab/rusty-core/pull/277))
- **dataset:** write every event as JSONL and Parquet ([#245](https://github.com/aruizrab/rusty-core/pull/245))
- **amf:** limit what waits for a phone that changes its keys ([#274](https://github.com/aruizrab/rusty-core/pull/274))
- **sim:** inject faults into a run ([#272](https://github.com/aruizrab/rusty-core/pull/272))
- handle resets, errors and a lost association on N2 ([#264](https://github.com/aruizrab/rusty-core/pull/264))
- **gnb:** forget lost phones when N2 loses messages ([#261](https://github.com/aruizrab/rusty-core/pull/261))
- let the network release a data session ([#254](https://github.com/aruizrab/rusty-core/pull/254))
- **scenario:** give groups of phones their traffic ([#256](https://github.com/aruizrab/rusty-core/pull/256))
- **ue:** conceal the permanent identity ([#255](https://github.com/aruizrab/rusty-core/pull/255))
- **amf:** let phones leave the network ([#247](https://github.com/aruizrab/rusty-core/pull/247))
- **smf:** keep phone addresses apart and get them back ([#251](https://github.com/aruizrab/rusty-core/pull/251))
- **scenario:** describe groups of phones ([#244](https://github.com/aruizrab/rusty-core/pull/244))
- send a ping from a phone through the core ([#177](https://github.com/aruizrab/rusty-core/pull/177))
- **amf:** connect data sessions between phones, gNBs and SMFs ([#174](https://github.com/aruizrab/rusty-core/pull/174))
- **smf:** accept data sessions ([#165](https://github.com/aruizrab/rusty-core/pull/165))
- forward user packets in the UPF ([#171](https://github.com/aruizrab/rusty-core/pull/171))
- control the user plane with PFCP ([#162](https://github.com/aruizrab/rusty-core/pull/162))
- **ue:** open and close data sessions ([#159](https://github.com/aruizrab/rusty-core/pull/159))
- **amf:** let an SMF reach a phone and its gNB ([#156](https://github.com/aruizrab/rusty-core/pull/156))
- **codec:** read and write PFCP and GTP-U messages ([#139](https://github.com/aruizrab/rusty-core/pull/139))
- **codec:** read and write the messages of a data session ([#137](https://github.com/aruizrab/rusty-core/pull/137))
- recover from silence, collisions and lost messages in a registration ([#142](https://github.com/aruizrab/rusty-core/pull/142))
- run a simulated core in which a phone registers ([#149](https://github.com/aruizrab/rusty-core/pull/149))

### Fixes

- **dataset:** notice a new commit in repositories with reftable ([#347](https://github.com/aruizrab/rusty-core/pull/347))
- **dataset:** say exactly what differs in the decrypted copy of N1 ([#345](https://github.com/aruizrab/rusty-core/pull/345))
- **release:** give the SBOM a serial number so that it can be signed ([#332](https://github.com/aruizrab/rusty-core/pull/332))
- **ue:** open data sessions after a late registration ([#320](https://github.com/aruizrab/rusty-core/pull/320))
- **sim:** expect only answers and notices that can arrive ([#305](https://github.com/aruizrab/rusty-core/pull/305))
- **amf:** tell the SMF when a message for a phone could not be sent ([#279](https://github.com/aruizrab/rusty-core/pull/279))
- **ue:** doubt a refusal that has no protection ([#284](https://github.com/aruizrab/rusty-core/pull/284))
- **nas:** check the header of a session message before its content ([#278](https://github.com/aruizrab/rusty-core/pull/278))
- **sim:** expect no session of a phone that only starts to register ([#275](https://github.com/aruizrab/rusty-core/pull/275))
- **gnb:** release both phones when the AMF reuses a number ([#273](https://github.com/aruizrab/rusty-core/pull/273))
- **gnb:** repeat the setup until the AMF accepts or refuses ([#266](https://github.com/aruizrab/rusty-core/pull/266))
- **codec:** refuse PFCP elements that need a flag and have none ([#249](https://github.com/aruizrab/rusty-core/pull/249))

### Performance

- **dataset:** record 100,000 phones within the scale targets ([#293](https://github.com/aruizrab/rusty-core/pull/293))
- halve the memory of a run with many phones ([#268](https://github.com/aruizrab/rusty-core/pull/268))

[Unreleased]: https://github.com/aruizrab/rusty-core/commits/main
[0.3.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.3.0
[0.2.0]: https://github.com/aruizrab/rusty-core/releases/tag/v0.2.0
