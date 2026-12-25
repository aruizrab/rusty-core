# Changelog

Notable changes to this project, in the format of
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). Entries that fix a
vulnerability name its CVE or advisory. [Releasing](docs/releasing.md#version-and-changelog)
says how a new section is made.

## [Unreleased]

## [0.2.0-rc.2] - 2026-12-25

### Added

- A [quick start](docs/quick-start.md) from the source code to a recorded run, open in Wireshark
  and DuckDB. CI runs its commands.
- Releases with static binaries for Linux on x86-64 and ARM64, and
  [a way to check](README.md#download-and-verify) that they were built from this repository.
- `rusty-core sim`, which runs a scenario in which simulated gNBs connect to the
  core and simulated phones register, open data sessions and send pings, and prints what
  happens.
- `rusty-core sim <file> <directory>`, which also [records the run](docs/datasets.md):
  the messages on N1, N2, N3 and N4 for Wireshark, a manifest with checksums, and the test
  keys if the scenario asks for them.
- Every recorded run has all its events as a table, in JSONL and Parquet: each message,
  timer and report of a node, with the event that caused it and without keys.
  [Speed and memory](docs/performance.md) says what that costs.
- Measurements in every recorded run, named after TS 28.552: registered phones, registrations, data
  sessions and user traffic for each [interval](docs/datasets.md#measurements), as rows of the event
  tables and as a file for Prometheus.
- The step `ping`: a phone sends a packet through the gNB and the UPF to a simulated data
  network, which answers. Every scenario now has an SMF, a UPF and the data network
  `internet`.
- Groups of phones in a scenario, by number, gNBs, slice, subscription and arrival pattern,
  without listing each phone.
- Traffic of these phones: bursts of packets to the data network and back, by kind of device
  or in detail. A scenario can have only a share of the phones send every packet. For the
  others, one message stands for many packets, and the UPF counts them all the same.
- Faults in a scenario: messages that are lost, late, changed or doubled on any interface, and
  functions, gNBs and N2 associations that fail. Each one has a name, which the output shows with
  what it did.
- Phones that misbehave, with the steps `replay`, `flood`, `malformed` and `wrong_keys` of a
  scenario, while a run still checks that all honest phones are served.
- Labels in the event tables: each event that follows from a fault or from a phone that misbehaves
  names it.
- `rusty-core --version` and the manifest of a run name the commit that was built, and say if its source
  was changed.
- A check that a ping through the core gives the same bytes in every native run and on wasm.
- The scenario [`first-dataset.yaml`](scenarios/first-dataset.yaml): 1,000 phones with data
  sessions, traffic, faults and phones that misbehave. CI records it and checks the dataset
  with Wireshark, DuckDB and Prometheus.
- Milenage and the 5G-AKA key hierarchy down to the NAS and gNB keys.
- Encryption and integrity of NAS signaling with AES (128-NEA2 and 128-NIA2).
- The NGAP and NAS messages of a registration, decoded and encoded through types
  of our own.
- The messages that open and close a data session: between phone, gNB and core in
  NGAP and NAS, and between the AMF, the SMF and the UDM.
- The AMF passes on what an SMF has for a registered phone and its gNB, and the UDM
  remembers which SMF serves a data session.
- Data sessions of simulated phones, with the steps `open_session` and `close_session`
  of a scenario. A phone uses the address that it gets, and reports why the network
  refused.
- Phones that leave the network, with the steps `deregister`, `switch_off` and
  `network_deregister` of a scenario. The core ends their data sessions, tells the gNB to
  let them go, and tells the UDM that the AMF does not serve them any more. The UDM also
  learns that when a phone is rejected or cannot come back.
- The network can release a data session, with the step `network_close_session` of a scenario
  or the command `ReleaseSession` of the SMF, also while the session is still being set up.
- NG Reset and Error Indication between a gNB and the AMF: both end the connections that
  the other side does not know any more, and answer messages that make no sense in their
  state. If their association is lost, the AMF forgets the phones of that gNB, and the gNB
  lets them go and sets up again. Registered phones can come back.
- A gNB asks the AMF again to accept it if the AMF neither accepts nor refuses it within five
  seconds.
- The messages that control and carry user traffic (PFCP and GTP-U), decoded and encoded
  through types of our own.
- An SMF and a UPF that control the user plane over PFCP: association, heartbeats, and
  sessions with their rules, also when messages get lost or one of the two restarts.
- The SMF opens and closes IPv4 data sessions: it checks what a phone asks for against its
  subscription and the configuration, gives it an address of a pool, sets up the UPF, and
  gives everything back if a step fails. It does not start if phones in one data network
  could get the same address.
- The AMF passes the messages about data sessions between phones, gNBs and SMFs. It picks
  the SMF by slice, returns to the phone what no SMF can get, and ends the sessions of a
  phone that registers from the start. While a phone changes its keys, up to 32 of these
  messages wait for it. The AMF drops those beyond that, and those for the phone itself if it
  gets no new keys and the old ones are nearly used up. It answers with an error if an SMF asked for
  the delivery.
- Simulated gNBs set up and release data sessions: they keep the tunnel to the UPF and the
  flows, give each session a tunnel of its own, and name the sessions of a phone whose
  connection is lost. They carry the packets of phones in tunnels to the UPF, and tell it
  about tunnels that they do not know.
- The UPF forwards the IPv4 packets of phones by the rules of the SMF, between the tunnels
  of the gNBs (GTP-U) and data networks. It answers echo requests and reports unknown
  tunnels. One message can stand for many packets, so that big runs do not need to send
  them all. Bit rates are not limited yet.
- Phones encrypt their permanent identity with ECIES profile A or B, and the UDM decrypts it.
  `concealment` in a scenario chooses the profile or turns it off. All example scenarios with
  phones use it now, so their runs differ from before.
- Protection of NAS messages against changes, replay and reading. A scenario
  can turn the encryption off.
- The interface of state machines and a deterministic scheduler on virtual time,
  whose whole state can be saved and copied.
- The gNB and the AMF repeat the messages that end a connection if there is no answer, and
  stop after five tries. A phone that is switched off drops its connection after five seconds.
  So neither side keeps a phone that is gone when a few messages are lost.
- One stream of everything that happens in a run, in which each event has a
  number and names its cause. Messages in it come without their keys, unless a
  reader asks for them.
- A simulated gNB, which introduces itself to an AMF and carries NAS messages
  between it and phones.
- A simulated phone, which checks that the network is genuine before it answers a
  challenge, and registers with protected NAS messages.
- [Scenario files](docs/scenarios.md) that describe an experiment, and
  `rusty-core validate` to check them.
- An AUSF and a UDM that authenticate phones with 5G-AKA. A phone must send its
  identity without protection.
- Registration of phones in the core: authentication, protection of signaling, the
  slices that a phone may use and a temporary identity.
- A phone that comes back with its temporary identity and its keys is registered
  without a new authentication. Only its first message can be read on the way, and
  without the slices that it asks for.
- Recovery from lost messages, silence and collisions during a registration. The AMF
  repeats what a phone does not answer and then gives up, the UDM corrects its
  sequence number if the SIM is ahead of it, and phones get new keys before their
  message counters run out.
- A simulated phone tries again by itself after a failed registration, and a scenario
  can make it `register` several times.
- [Measurements](docs/performance.md) of time and memory with 100,000 phones, which CI
  repeats.
- Subscribers with test keys that come from the seed of the scenario.
- An AMF that accepts a gNB with NG Setup, or refuses it if they serve no common
  network.

### Changed

- A simulated phone that is refused in a message without protection tries again after 30 to 60
  minutes, because anyone could have sent it. It stops for good after about ten such refusals
  that are about its SIM or its use of 5G. That includes phones with a wrong key, so longer runs
  with them differ from before.
- A phone that is told to open a data session while it is still registering, or before it tries
  again, opens it once it is registered. Before, it never did. Without faults, this only changes
  runs in which a phone has to `register` and `open_session` at the same moment, or in which the
  network refuses or removes a phone that is told to open a session.
- A run needs about half as much memory: 1 GiB is now enough for 100,000 phones with a data
  session each, if nothing is recorded.
- `rusty-core` without arguments prints its usage. `rusty-core --version` prints
  the version.

[Unreleased]: https://github.com/aruizrab/rusty-core/commits/main
