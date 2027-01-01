# Goals

What the maintainer wants Rusty Core to be, close to their own words of 2026-12-23 and what they added since. This file exists so that
nothing in them is lost or drifts. "Achieved when", the requirements and notes on what comes in which milestone were
worked out from those words.

**Only the maintainer changes a goal.** Narrowing, postponing, rewording or dropping one waits for them, and so
does adding to the [deviations](#where-the-plan-deviates) below. Anyone can propose it in an issue. Only an
outdated fact [needs no question](../GOVERNANCE.md#merging).

- **[Milestones](#milestones)** are the goals that we reach. Each is also a
  [milestone on GitHub](https://github.com/aruizrab/rusty-core/milestones), which shows how far it is. Its description
  there is a copy of the text here, made by [a script](../scripts/sync-milestones.sh), so change it only here.
- **[Standing rules](#standing-rules)** are never finished. Every change keeps to them, and an issue that serves one
  belongs to the milestone that needs it.

Each requirement names the issues that cover it, and is met once it holds on `main`, not when an issue closes. Adding an issue to a requirement is
routine. Changing a requirement is not.

## The whole

The core network functions of a 5G system run alongside a simulated RAN: AMF, SMF, UPF, AUSF, UDM/UDR, NRF, PCF and NSSF, with an NWDAF subset once those are there.
It is for telecom R&D, for machine learning and data work, for LLM agents, and for interoperability testing.
One codebase runs in three modes:

- `sim`: all functions and the RAN in one process on virtual time, faster than real time, bit for bit reproducible, with many isolated scenarios per process.
- `run`: real time, all in one, on the wall clock with real N2 (SCTP 38412) and N3 (GTP-U UDP 2152).
- `distributed`: one container per function, SBI over HTTP/2 with 3GPP OpenAPI JSON, NRF discovery, PFCP over UDP 8805.

UE means a phone or other device, RAN the radio network, and NF or function one part of the core.

## Milestones

They are in the order in which we prefer to work, but [not a queue](../ROADMAP.md#milestones).

### One phone registers, and every run repeats exactly

**Achieved when:** One command runs a YAML scenario in which a simulated phone registers. Wireshark decodes the capture, and running it again, natively or as wasm, gives the same bytes.

`sim` runs all functions and the RAN in one process on virtual time, faster than real time and bit for bit reproducible. This is the minimum core that runs, and everything after it is a feature added to a core that already works.

- A simulated gNB and phone that register: [#43](https://github.com/aruizrab/rusty-core/issues/43), [#78](https://github.com/aruizrab/rusty-core/issues/78)
- AMF: phones register: [#14](https://github.com/aruizrab/rusty-core/issues/14), [#20](https://github.com/aruizrab/rusty-core/issues/20)
- AUSF and UDM/UDR, with 5G-AKA: [#18](https://github.com/aruizrab/rusty-core/issues/18), [#19](https://github.com/aruizrab/rusty-core/issues/19)
- `sim` on virtual time, and the same bytes every time: [#79](https://github.com/aruizrab/rusty-core/issues/79), [#45](https://github.com/aruizrab/rusty-core/issues/45)
- A schema-validated scenario file with topology, timeline, capture, stop condition and seed: [#22](https://github.com/aruizrab/rusty-core/issues/22), [#100](https://github.com/aruizrab/rusty-core/issues/100)
- An event bus with causal links, for messages, timers and what nodes report: [#23](https://github.com/aruizrab/rusty-core/issues/23)
- Capture of N2, and a manifest with scenario hash, seed and checksums: [#44](https://github.com/aruizrab/rusty-core/issues/44)
- The commands `sim` and `validate`: [#79](https://github.com/aruizrab/rusty-core/issues/79), [#22](https://github.com/aruizrab/rusty-core/issues/22)

### Every run is a complete dataset

**Achieved when:** A population of phones opens data sessions while faults are injected, and the run produces events, KPIs, ground-truth labels and a manifest.

Every run gives a pcapng per interface that Wireshark decodes, event tables in Parquet, JSONL or both as the scenario chooses, by default Parquet ([as decided on 2026-12-27](https://github.com/aruizrab/rusty-core/issues/453#issuecomment-8116224977)), KPIs named after TS 28.552, Prometheus metrics, ground-truth label tables for faults and misbehaving UEs, and a manifest with scenario hash, seed, commit and checksums. The same scenario, seed and version give the same bytes, every time. One event bus per scenario carries every message on N1, N2, N3, N4 and SBI, every state transition, timer, KPI tick, fault and agent action as a typed event with causal links, to the dataset and to whoever is watching. Hooks can observe, mutate, delay or drop.

A schema-validated YAML document describes topology, UE populations, a timeline of events, faults and config changes, capture settings, a stop condition and the seed. Scenario plus seed plus version is the whole experiment.

Some of this comes with later milestones: changes of the configuration with "A scenario describes whatever happens in a network" and "AI agents operate the core", agent actions with the latter, and the capture of calls between functions, and hooks on them, with "The core runs on a Kubernetes cluster".

- SMF and UPF, with data sessions that open, carry traffic and end: [#27](https://github.com/aruizrab/rusty-core/issues/27), [#28](https://github.com/aruizrab/rusty-core/issues/28), [#30](https://github.com/aruizrab/rusty-core/issues/30), [#31](https://github.com/aruizrab/rusty-core/issues/31), [#136](https://github.com/aruizrab/rusty-core/issues/136), [#32](https://github.com/aruizrab/rusty-core/issues/32), [#130](https://github.com/aruizrab/rusty-core/issues/130), [#131](https://github.com/aruizrab/rusty-core/issues/131)
- AMF: phones come back, may stay silent and leave, and lost or broken connections are cleaned up: [#112](https://github.com/aruizrab/rusty-core/issues/112), [#80](https://github.com/aruizrab/rusty-core/issues/80), [#21](https://github.com/aruizrab/rusty-core/issues/21), [#81](https://github.com/aruizrab/rusty-core/issues/81), [#109](https://github.com/aruizrab/rusty-core/issues/109)
- UE profiles: device class, slice, traffic, and real GTP-U for a sampled subset of phones: [#46](https://github.com/aruizrab/rusty-core/issues/46)
- UE profiles: misbehaviour: [#47](https://github.com/aruizrab/rusty-core/issues/47), [#271](https://github.com/aruizrab/rusty-core/issues/271)
- Faults in the timeline, hooks that mutate, delay and drop, malformed input, and ground-truth labels: [#47](https://github.com/aruizrab/rusty-core/issues/47)
- State transitions, KPI ticks and faults as events, in Parquet, JSONL or both: [#48](https://github.com/aruizrab/rusty-core/issues/48), [#49](https://github.com/aruizrab/rusty-core/issues/49), [#47](https://github.com/aruizrab/rusty-core/issues/47), [#453](https://github.com/aruizrab/rusty-core/issues/453)
- KPIs named after TS 28.552, and Prometheus metrics: [#49](https://github.com/aruizrab/rusty-core/issues/49)
- Capture of N1, N3 and N4: [#180](https://github.com/aruizrab/rusty-core/issues/180), [#131](https://github.com/aruizrab/rusty-core/issues/131)
- A decrypted copy of the messages of phones, next to the real capture: [#290](https://github.com/aruizrab/rusty-core/issues/290)
- The commit in the manifest: [#126](https://github.com/aruizrab/rusty-core/issues/126)
- All of it together in one run: [#25](https://github.com/aruizrab/rusty-core/issues/25), [#319](https://github.com/aruizrab/rusty-core/issues/319)
- The speed and memory budget is measured early, and the scale targets hold with everything recorded and the default settings: [#34](https://github.com/aruizrab/rusty-core/issues/34), [#294](https://github.com/aruizrab/rusty-core/issues/294)

### Outside simulators connect to the core

**Achieved when:** UERANSIM and PacketRusher register and pass traffic against an unprivileged container that needs no kernel module.

A real-time mode with real N2 and N3 lets UERANSIM, PacketRusher and srsRAN attach. One day, real radio hardware and phones do too.

Real radio hardware and phones have an open issue ([#289](https://github.com/aruizrab/rusty-core/issues/289)), but the milestone does not wait for it.

`run` is real time, all in one, on the wall clock with real N2 (SCTP 38412) and N3 (GTP-U UDP 2152).

- `run`, with real N2 and N3: [#191](https://github.com/aruizrab/rusty-core/issues/191), [#85](https://github.com/aruizrab/rusty-core/issues/85), [#86](https://github.com/aruizrab/rusty-core/issues/86)
- UERANSIM: [#24](https://github.com/aruizrab/rusty-core/issues/24), [#33](https://github.com/aruizrab/rusty-core/issues/33), [#544](https://github.com/aruizrab/rusty-core/issues/544), [#545](https://github.com/aruizrab/rusty-core/issues/545)
- PacketRusher: [#33](https://github.com/aruizrab/rusty-core/issues/33), [#544](https://github.com/aruizrab/rusty-core/issues/544), [#545](https://github.com/aruizrab/rusty-core/issues/545)
- srsRAN, through its successor OCUDU: [#192](https://github.com/aruizrab/rusty-core/issues/192)
- Phones reach real networks without privileges: [#29](https://github.com/aruizrab/rusty-core/issues/29)
- Distroless image of at most 60 MB, and Compose profiles: [#181](https://github.com/aruizrab/rusty-core/issues/181), [#460](https://github.com/aruizrab/rusty-core/issues/460)
- Prometheus can ask a live core: [#310](https://github.com/aruizrab/rusty-core/issues/310)
- AUSF and UDM/UDR, with EAP-AKA': [#236](https://github.com/aruizrab/rusty-core/issues/236)
- Strangers cannot harm it: own keys, a decision about who may attach, limits, and no real identities in recordings: [#295](https://github.com/aruizrab/rusty-core/issues/295), [#296](https://github.com/aruizrab/rusty-core/issues/296), [#297](https://github.com/aruizrab/rusty-core/issues/297), [#298](https://github.com/aruizrab/rusty-core/issues/298)

### A saved run opens in the browser

**Achieved when:** The web console opens a recorded run and shows its messages, down to their bytes.

A usable and aesthetic web console monitors runs, interacts with a live core and visualizes it. It works the same with a core on a user's machine, in the browser as in the demo, or on a deployed cluster.

This milestone is the first part: monitoring and visualizing runs that are finished.

- Open, read and visualize a saved run, also one from a stranger: [#57](https://github.com/aruizrab/rusty-core/issues/57), [#58](https://github.com/aruizrab/rusty-core/issues/58), [#59](https://github.com/aruizrab/rusty-core/issues/59), [#60](https://github.com/aruizrab/rusty-core/issues/60), [#572](https://github.com/aruizrab/rusty-core/issues/572), [#299](https://github.com/aruizrab/rusty-core/issues/299)
- Play a saved run on a canvas of its network, with the traffic of each interface and the signal of each gNB: [#552](https://github.com/aruizrab/rusty-core/issues/552), [#553](https://github.com/aruizrab/rusty-core/issues/553), [#554](https://github.com/aruizrab/rusty-core/issues/554)

### A live core runs in the browser

**Achieved when:** The landing page runs a real scenario in the visitor's browser, which can be paused, stepped and forked from the web console.

The core runs in a browser through WebAssembly. A landing page with high aesthetics, hosted on GitHub Pages, introduces the project and lets visitors run a live core.

Procedures, mobility and faults are exercised on a core you can pause, step, snapshot and fork. Our own phones and gNBs can also play in real time, as in Cisco Packet Tracer: watch everything run, then pause and step message by message.

The web console interacts with a live core, on the user's machine or in the browser as in the demo. A person can also build a network there from nothing: place gNBs and phones on the drawing, connect them, set them up with the mouse and press play. The result is a normal scenario file.

A run can also start with an empty network and no fixed end, recorded or not, and people or agents make things happen from the console or with commands. While it plays, somebody can pause the view, go back and step through what happened, and return to now. The network goes on meanwhile.

- The core packaged for a browser. CI already runs it as wasm: [#50](https://github.com/aruizrab/rusty-core/issues/50)
- Landing page with a live core: [#53](https://github.com/aruizrab/rusty-core/issues/53)
- Pause, step, snapshot, fork and restore. A saved run continues with the same bytes: [#51](https://github.com/aruizrab/rusty-core/issues/51), [#464](https://github.com/aruizrab/rusty-core/issues/464)
- Play our own phones and gNBs in real time, then pause and step message by message: [#51](https://github.com/aruizrab/rusty-core/issues/51), [#64](https://github.com/aruizrab/rusty-core/issues/64), [#558](https://github.com/aruizrab/rusty-core/issues/558)
- Pause the view, go back and step while the network goes on, and return to now: [#64](https://github.com/aruizrab/rusty-core/issues/64)
- Start with an empty network and without a fixed end: [#857](https://github.com/aruizrab/rusty-core/issues/857)
- Record a live run or not, from the start or from any moment: [#858](https://github.com/aruizrab/rusty-core/issues/858)
- Compare a fork with its parent: [#66](https://github.com/aruizrab/rusty-core/issues/66)
- gRPC and REST, and reading state: [#52](https://github.com/aruizrab/rusty-core/issues/52)
- Scenario actions: inject fault, spawn UEs: [#182](https://github.com/aruizrab/rusty-core/issues/182)
- Follow and act on a live core in the console, and see its network map: [#64](https://github.com/aruizrab/rusty-core/issues/64), [#65](https://github.com/aruizrab/rusty-core/issues/65), [#66](https://github.com/aruizrab/rusty-core/issues/66), [#67](https://github.com/aruizrab/rusty-core/issues/67), [#556](https://github.com/aruizrab/rusty-core/issues/556), [#557](https://github.com/aruizrab/rusty-core/issues/557)
- Build a network by hand in the console, without YAML, and save it as a scenario: [#555](https://github.com/aruizrab/rusty-core/issues/555)
- A live session exports as a scenario: [#65](https://github.com/aruizrab/rusty-core/issues/65)
- A core on the user's machine, with the command `serve`: [#61](https://github.com/aruizrab/rusty-core/issues/61)
- A core in the browser: [#63](https://github.com/aruizrab/rusty-core/issues/63)

### People and agents control a core with outside radios

**Achieved when:** Phones of UERANSIM use data on a core that is recorded. Somebody pauses the view in the console, goes back, steps through what happened and returns to now, and the phones notice nothing. A fault injected from the console and one injected with a command are in the recording, with who asked for them.

The console, the command line and agents control the command `run` with the same actions as a simulated network. Its phones and gNBs belong to other programs, or are real. So the core can send a phone away, fail or change its policy, but nobody can add a phone or move it from here.

The network itself cannot be paused, saved or forked, because what is outside goes on. But the view can pause, go back and step message by message, as far back as the recording started. Without a recording, it reaches back only a little.

- The control API for a core in `run`: [#559](https://github.com/aruizrab/rusty-core/issues/559)
- Act on it, with the same actions: [#860](https://github.com/aruizrab/rusty-core/issues/860), [#633](https://github.com/aruizrab/rusty-core/issues/633)
- Look back for as long as it was recorded, also in a simulation: [#859](https://github.com/aruizrab/rusty-core/issues/859)
- Tried with UERANSIM: [#861](https://github.com/aruizrab/rusty-core/issues/861)

### Phones move between cells

**Achieved when:** Groups of phones move under a radio model, and are handed over over Xn and N2 without losing their sessions.

Lightweight gNB and UE state machines with UE profiles (device class, slice, mobility, traffic, misbehaviour), a TR 38.901-style radio model (path loss, RSRP/SINR, A3 events) driving Xn and N2 handover, and real GTP-U for a sampled subset of UEs.

- UE profiles: mobility: [#202](https://github.com/aruizrab/rusty-core/issues/202)
- Radio model in the style of TR 38.901: [#201](https://github.com/aruizrab/rusty-core/issues/201)
- Handover over Xn and N2, with its keys: [#203](https://github.com/aruizrab/rusty-core/issues/203), [#84](https://github.com/aruizrab/rusty-core/issues/84)
- AMF: phones sleep and wake: [#157](https://github.com/aruizrab/rusty-core/issues/157), [#200](https://github.com/aruizrab/rusty-core/issues/200)
- The UPF buffers packets for sleeping phones: [#161](https://github.com/aruizrab/rusty-core/issues/161)

### Slices and policies change during a run

**Achieved when:** An NSSF chooses slices and a PCF decides policy, and a change of policy reaches open sessions.

- PCF: [#204](https://github.com/aruizrab/rusty-core/issues/204)
- NSSF: [#205](https://github.com/aruizrab/rusty-core/issues/205)
- Phones learn which slices were refused: [#121](https://github.com/aruizrab/rusty-core/issues/121)
- Flows with a guaranteed rate: [#143](https://github.com/aruizrab/rusty-core/issues/143)

### A scenario describes whatever happens in a network

**Achieved when:** One run mixes phones and gNBs that come and go by an average with a concert from the timeline: a crowd arrives, uses the network in different ways, streams at the same moment and trickles out, while a group of gNBs fails and comes back. The dataset says that it is valid.

Phones and gNBs, single or in groups, follow an average or a timeline of steps, and both can be mixed in one run. An average can change during the run, for example from 30% of the phones online at night to 85% from 8:00. The timeline says when, at a fixed time or a random one in a window, and the new average is a fixed number or a random one within a range.

There is one timeline for everything: phones, gNBs, core functions, links and settings all get steps there. Faults are ordinary steps, and the dataset still labels them as faults. A step starts at a set time, at a random time in a window, or when something happens, such as a crash of the AMF during the first handover. If that never happens, the results say so. A step also says who does it, which is a whole group, a share of it or the phones at one gNB, and how it spreads: all at once, over some time, in stages, or repeated.

A scenario can say what must be true, for example that a phone is still registered at the end. Every dataset carries a report that says whether it is valid, and why not: whether it is complete, whether each step ran and each fault struck something, and whether the scenario's own conditions held. Invalid datasets are kept. Checks that depend on a study, such as enough handovers, are up to those who use the dataset.

- One timeline for phones, gNBs, core functions, links and settings, with faults as steps that are labelled: [#664](https://github.com/aruizrab/rusty-core/issues/664), [#672](https://github.com/aruizrab/rusty-core/issues/672)
- Steps that start at a set time, at a random time in a window, or when something happens: [#664](https://github.com/aruizrab/rusty-core/issues/664), [#681](https://github.com/aruizrab/rusty-core/issues/681)
- Steps for a whole group, a share of it or the phones at one gNB, all at once, over some time, in stages, or repeated: [#664](https://github.com/aruizrab/rusty-core/issues/664), [#683](https://github.com/aruizrab/rusty-core/issues/683)
- Phones, single or in groups, arrive, change their traffic, move, and leave or vanish: [#665](https://github.com/aruizrab/rusty-core/issues/665), [#666](https://github.com/aruizrab/rusty-core/issues/666), [#667](https://github.com/aruizrab/rusty-core/issues/667), [#404](https://github.com/aruizrab/rusty-core/issues/404)
- Phones that left or vanished join again, also while the network still counts them as registered: [#682](https://github.com/aruizrab/rusty-core/issues/682), [#404](https://github.com/aruizrab/rusty-core/issues/404)
- gNBs, single or in groups, switch off and on, fail and restart, lose range and recover, or lose their link to the core: [#669](https://github.com/aruizrab/rusty-core/issues/669), [#670](https://github.com/aruizrab/rusty-core/issues/670), [#671](https://github.com/aruizrab/rusty-core/issues/671)
- Phones and gNBs that come and go by an average, which can change during the run: [#668](https://github.com/aruizrab/rusty-core/issues/668), [#669](https://github.com/aruizrab/rusty-core/issues/669)
- Conditions in a scenario that must be true: [#694](https://github.com/aruizrab/rusty-core/issues/694)
- A validation report in every dataset, also after a run with faults: [#695](https://github.com/aruizrab/rusty-core/issues/695), [#1092](https://github.com/aruizrab/rusty-core/issues/1092)

### One file makes many varied datasets

**Achieved when:** One file with ranges gives a thousand different runs that cover the ranges evenly. The runs are made in parts, once on one machine and once as an ordinary Kubernetes job, and both give the same datasets. A part that is stopped midway and repeated gives the same ones again. Where the results are thin, more runs are added.

Instead of fixed values, a file can have ranges, such as 100 to 5,000 phones, 1 to 5 gNBs and 0 to 5% lost packets. Rusty Core makes as many different runs from it as asked for, spread evenly over all the ranges. Each run is a normal scenario file that can be read and repeated alone.

A batch can be split over machines: each one is told which part it does, such as part 3 of 50, and works out its runs from the same file. So no queue or central service is needed, and if a machine dies, only its part is repeated. It runs on any server, or as ordinary Kubernetes jobs with the container image, and needs nothing special from the host.

After each dataset a program of the user can be called, for example to compress it and send it away, and the local copy can be deleted afterwards. A short trial tells how much time, memory and disk the whole batch needs. Storage, passwords and scheduling stay with the user.

Even ranges do not give even results. So after a batch, the results show what really happened, and Rusty Core can add runs where there is too little of something, until there is enough or a limit that the user sets is reached.

A workspace is an optional folder that `rusty-core init` makes, with a place for scenarios, batches and datasets. It decides only where a dataset goes when nobody says so: there, simulations are recorded by themselves, named and numbered, and nothing is overwritten. The same scenario gives the same result anywhere, so CI and clusters need no workspace. Through the control API, the console and agents can use it only if whoever starts the server allows it.

- One file with ranges for whatever a scenario can say: [#698](https://github.com/aruizrab/rusty-core/issues/698)
- Runs spread evenly over the ranges, each a normal scenario: [#701](https://github.com/aruizrab/rusty-core/issues/701)
- More runs where the results are thin: [#704](https://github.com/aruizrab/rusty-core/issues/704)
- Parts of a batch on several machines, without a central service: [#699](https://github.com/aruizrab/rusty-core/issues/699), [#701](https://github.com/aruizrab/rusty-core/issues/701)
- A program of the user after each dataset: [#700](https://github.com/aruizrab/rusty-core/issues/700)
- A forecast of time, memory and disk: [#702](https://github.com/aruizrab/rusty-core/issues/702)
- A guide for servers and Kubernetes jobs, which CI tries: [#703](https://github.com/aruizrab/rusty-core/issues/703)
- An optional workspace, and a list of the runs: [#873](https://github.com/aruizrab/rusty-core/issues/873), [#874](https://github.com/aruizrab/rusty-core/issues/874)
- The console and agents can use the workspace, if the server offers it: [#875](https://github.com/aruizrab/rusty-core/issues/875)

### Phones behave like real devices

**Achieved when:** One group mixes everyday phones, traffic cameras and smart meters in exactly the shares that the scenario says. Each phone follows its own habits, until a step of the timeline makes them all stream. Then their server stops answering, and patient, stubborn and broken devices react differently. The dataset says which profile each phone has and what it was doing at any time, and labels only the broken devices as a fault.

A profile says what a phone is: its type, slice, traffic, movement, misbehavior, and how it reacts when something fails. The timeline says what happens to it. A step wins over the habits while it lasts, and then the phone goes back to them.

Rusty Core comes with presets, such as a traffic camera or a streaming phone. A scenario names one and changes only the values that it wants. Each preset has a fixed version, so old scenarios stay the same. The documentation says for each value whether it was measured, comes from a specification, or is our own choice. A preset is a typical device, never a certain product.

A phone can have several habits, such as mostly idle, some browsing and a little streaming. It switches between them by itself, at random or by the time of day.

- The form of profiles, presets and habits: [#715](https://github.com/aruizrab/rusty-core/issues/715)
- Mixed groups, and the profile of each phone in the dataset: [#716](https://github.com/aruizrab/rusty-core/issues/716)
- Presets with versions: [#717](https://github.com/aruizrab/rusty-core/issues/717)
- Traffic that varies like that of real apps: [#718](https://github.com/aruizrab/rusty-core/issues/718), [#416](https://github.com/aruizrab/rusty-core/issues/416)
- Habits: [#719](https://github.com/aruizrab/rusty-core/issues/719)
- Reactions to failures: [#720](https://github.com/aruizrab/rusty-core/issues/720), [#376](https://github.com/aruizrab/rusty-core/issues/376), [#1071](https://github.com/aruizrab/rusty-core/issues/1071), [#1091](https://github.com/aruizrab/rusty-core/issues/1091)
- The first ten presets: [#722](https://github.com/aruizrab/rusty-core/issues/722)
- Sleep modes: [#721](https://github.com/aruizrab/rusty-core/issues/721)
- Simple 5G devices: [#723](https://github.com/aruizrab/rusty-core/issues/723)
- Priority users: [#724](https://github.com/aruizrab/rusty-core/issues/724)
- Several data networks: [#725](https://github.com/aruizrab/rusty-core/issues/725)
- Rules that say which app uses which data session: [#765](https://github.com/aruizrab/rusty-core/issues/765)
- Data sessions with IPv6: [#764](https://github.com/aruizrab/rusty-core/issues/764)
- Phones that rest while the core sees them as connected: [#763](https://github.com/aruizrab/rusty-core/issues/763)
- Devices that are not allowed, such as stolen ones: [#766](https://github.com/aruizrab/rusty-core/issues/766)

Antennas and frequency bands are not part of a profile, because they would change nothing in this simulation.

### Networks get congested

**Achieved when:** The concert runs twice, without limits and with the ready-made limits of a crowded place. Without them, everything works as before. With them, cells fill up, packets wait and get lost, and some phones are refused and come back later. The dataset says where it was full, from when to when, and which limit caused each delay, loss and refusal.

Cells, links and core functions can get a limit. When too much arrives, it waits, is slowed down, dropped or refused, as the scenario says. Without limits, nothing changes: a scenario that does not ask for congestion has none, and its dataset stays the same.

Messages can also need time on their way through a network that is not full: always the same, or a time that varies, as in a real network, in a range or usually short and sometimes much longer. That can be set for cells and each kind of link, also between core functions, and for single gNBs and UPFs. Messages stay in order where the real link keeps them in order, and the same seed gives the same times. Delays that stay far below the timers of the network do not switch off the check of how a run ends.

Ready-made settings mimic real life, such as a normal day, a crowded place and a core that is too small. Each names the measurements that it comes from. Every number in them can be changed. They are a model, not a measurement of a certain network.

Phones and their apps react: they send less, try again, or give up. The core defends itself as 3GPP describes: it tells gNBs and phones to stay away for a while.

- Where limits are and what happens at them: [#726](https://github.com/aruizrab/rusty-core/issues/726)
- Cells: [#727](https://github.com/aruizrab/rusty-core/issues/727), [#850](https://github.com/aruizrab/rusty-core/issues/850)
- Set in a scenario: [#849](https://github.com/aruizrab/rusty-core/issues/849)
- Links: [#728](https://github.com/aruizrab/rusty-core/issues/728)
- Delays that vary: [#1093](https://github.com/aruizrab/rusty-core/issues/1093)
- Core functions: [#729](https://github.com/aruizrab/rusty-core/issues/729)
- The core defends itself: [#730](https://github.com/aruizrab/rusty-core/issues/730)
- Phones and apps react: [#731](https://github.com/aruizrab/rusty-core/issues/731)
- The dataset shows it: [#732](https://github.com/aruizrab/rusty-core/issues/732)
- Ready-made settings with sources: [#733](https://github.com/aruizrab/rusty-core/issues/733)

### Contracts decide speed, priority and cost

**Achieved when:** Three phones watch the same video in one group, each with a contract that includes 1 GB. When it is used up, the first goes on slowly and with lower priority, the second pays for each further megabyte, and the third is stopped until it buys more. The dataset shows each change, and for each phone what it really used, what the core counted, and what it cost.

A contract says how fast a phone may be, how important its traffic is, how much data it includes, and what happens after that: slower, lower priority, paying, or stopped. It belongs to a phone, a group or a profile, and it can say where the phone may not be served. Rates count for the whole phone, for each data session and for single flows, such as a video call, and they are enforced: what is too much is dropped.

All of it can change during a data session: by a step of the timeline, because an allowance is used up, because a new period begins, or because somebody buys more. The phone, the gNB and the UPF learn it with real messages.

A charging function (CHF) grants data in portions, knows prices and balances, and writes charging records. It can fail or answer late like any other function, and the scenario says whether phones then go on or are stopped. Prices are plain numbers. Invoices, taxes and links to billing systems are not part of Rusty Core.

- Contracts of phones, groups and profiles: [#768](https://github.com/aruizrab/rusty-core/issues/768)
- Rates that are enforced, for phones, sessions and flows: [#769](https://github.com/aruizrab/rusty-core/issues/769), [#168](https://github.com/aruizrab/rusty-core/issues/168)
- Flows with their own priority and rate: [#770](https://github.com/aruizrab/rusty-core/issues/770), [#600](https://github.com/aruizrab/rusty-core/issues/600)
- The UPF counts what was used: [#771](https://github.com/aruizrab/rusty-core/issues/771)
- An allowance that is used up, starts again, or is topped up: [#772](https://github.com/aruizrab/rusty-core/issues/772)
- A charging function with quotas, prices and records: [#773](https://github.com/aruizrab/rusty-core/issues/773)
- Charging fails: [#774](https://github.com/aruizrab/rusty-core/issues/774)
- Limits of a slice: [#775](https://github.com/aruizrab/rusty-core/issues/775)
- Areas where a phone may not be served: [#776](https://github.com/aruizrab/rusty-core/issues/776)
- The dataset shows it: [#777](https://github.com/aruizrab/rusty-core/issues/777)

### Phones use two gNBs at once

**Achieved when:** A phone with a data session adds a second gNB, and its traffic moves there or is split between both. Then it loses the second gNB in the middle of the traffic, and the session goes on through the first. The dataset shows each step, and labels a loss that the scenario asked for.

A phone uses two 5G gNBs at the same time (NR-NR dual connectivity). The first one adds, changes, swaps and releases the second over Xn, with real messages. The core sends the traffic of a session to either gNB, or some of its flows to one and the rest to the other.

A scenario says which share of a group can do it. The radio model decides when a second gNB is worth it and when it is lost, or a step of the timeline forces it. Adding the second gNB can fail, or it can be lost during traffic.

- A second gNB over Xn, added, changed, swapped and released: [#740](https://github.com/aruizrab/rusty-core/issues/740)
- The phone with two gNBs, with keys for the second: [#741](https://github.com/aruizrab/rusty-core/issues/741)
- Traffic through either gNB, or split by flow: [#742](https://github.com/aruizrab/rusty-core/issues/742), [#1053](https://github.com/aruizrab/rusty-core/issues/1053)
- A share of a group, and the radio model or a step decides: [#743](https://github.com/aruizrab/rusty-core/issues/743)
- Handovers of a phone that uses two gNBs: [#744](https://github.com/aruizrab/rusty-core/issues/744)
- Failures, with labels: [#745](https://github.com/aruizrab/rusty-core/issues/745)
- The dataset shows it: [#746](https://github.com/aruizrab/rusty-core/issues/746)

4G together with 5G (EN-DC) comes after "Phones move between 5G and 4G".

### Traffic takes paths through several UPFs

**Achieved when:** A phone moves away from its first UPF and keeps its data session, because a second UPF joins the way. One session sends its traffic to a nearby server through a short way and the rest to a central UPF, and the phone does not notice. Then one UPF fails, and the sessions on the others go on.

A scenario can have as many UPFs as it wants, and says which gNBs and data networks each one reaches. The SMF chooses one for each data session, by the place of the phone, the slice or a rule of the scenario. UPFs can be chained: they pass packets to each other over N9, with a capture of its own.

With an uplink classifier (ULCL), a UPF splits the traffic of one session by where it goes, and joins what comes back. The core adds and removes it during the session: when a step says so, or when the phone gets to a place or leaves it. The dataset shows the way of every packet.

- UPFs, and what they reach, in a scenario: [#734](https://github.com/aruizrab/rusty-core/issues/734)
- The SMF chooses a UPF for each session: [#735](https://github.com/aruizrab/rusty-core/issues/735)
- UPFs pass packets on over N9, with a capture: [#736](https://github.com/aruizrab/rusty-core/issues/736)
- A session keeps its anchor when the phone moves away: [#737](https://github.com/aruizrab/rusty-core/issues/737)
- ULCL, added and removed during a session: [#738](https://github.com/aruizrab/rusty-core/issues/738)
- One UPF fails, and the others go on: [#739](https://github.com/aruizrab/rusty-core/issues/739)
- A session gets a new address on a nearer UPF: [#767](https://github.com/aruizrab/rusty-core/issues/767)

### Phones and gNBs talk in real bytes

**Achieved when:** In one run, phones register, use data, are handed over, rest, are called, and use two gNBs. Wireshark decodes every signaling message between phones and gNBs, and none is malformed. Without real messages on the radio, the same scenario ends the same way for every phone and session.

A scenario can choose that phones and gNBs send each other the signaling of the radio as 3GPP encodes it, and read it from there. Those are the messages of RRC (TS 38.331), with the messages for the core inside. Except for the first ones of a connection, calls and broadcasts, they travel in packets of PDCP (TS 38.323), which number them and, once the phone has its keys, encrypt and protect them. The dataset has them as they were sent and, if the scenario asks for it, in a readable copy. It also has what each cell broadcasts about itself, once and whenever that changes.

It is a choice, and off by default, because it makes runs slower and recordings larger. The core for browsers offers it if it fits within its limit of size, and otherwise says that it can't.

It stops there. RLC and MAC, which cut messages into pieces and repeat lost ones, need a schedule for every moment of every cell, which the simulated radio does not have. User packets stay IP packets, without the headers and the encryption of the radio. The radio waves themselves are not part of it either.

- How real messages get into a run, and what stays without one: [#1224](https://github.com/aruizrab/rusty-core/issues/1224)
- RRC messages and PDCP packets, checked by independent programs: [#1225](https://github.com/aruizrab/rusty-core/issues/1225)
- Connecting, security, data sessions and leaving, with a capture and a readable copy: [#1226](https://github.com/aruizrab/rusty-core/issues/1226)
- Measurements, handovers and a second gNB: [#1227](https://github.com/aruizrab/rusty-core/issues/1227)
- Calls, resting phones, and what cells broadcast: [#1228](https://github.com/aruizrab/rusty-core/issues/1228)
- What it costs, faults, browsers and the console: [#1229](https://github.com/aruizrab/rusty-core/issues/1229)

### Any agent can use Rusty Core through a skill

**Achieved when:** An agent in at least two different programs, which knows nothing but the skill, installs Rusty Core, writes a scenario, runs it and answers a question about the dataset, without MCP.

A skill in the open Agent Skills format teaches an agent of the user's choice, such as Claude Code, Codex, Gemini CLI or Kiro, what Rusty Core is and how to use it from the command line. It also helps where MCP isn't available or allowed.

The skill holds the whole documentation for users and for the command line, so that an agent can search it without a network. It is in the repository. People copy it into the folder for skills of their program, or install it with a command.

- The skill, with the documentation inside: [#797](https://github.com/aruizrab/rusty-core/issues/797)
- Every command explains itself with `--help`: [#798](https://github.com/aruizrab/rusty-core/issues/798)
- It grows with the commands for a live core: [#786](https://github.com/aruizrab/rusty-core/issues/786)

### AI agents operate the core

**Achieved when:** An LLM agent finds and repairs an injected fault over MCP, and the dataset shows every action that it took.

There are three ways to a live core, with one API below: the console for people, the command line for scripts and automation, and MCP for agents. The API reads the state, operates the core (config, policy, handover, scale or restart) and changes the experiment (inject fault, spawn UEs, pause, step, snapshot, fork). MCP offers all of that as tools, and nothing more.

What an agent may do, what it sees and how good it is, is up to whoever runs it. A program that runs an agent can block tools. So injected faults and their labels are read with a tool of their own, which can be blocked to keep the truth from an agent.

- MCP server with every action as a tool: [#194](https://github.com/aruizrab/rusty-core/issues/194)
- Operator actions: config, policy, handover, scale, restart, also in the timeline of a scenario: [#184](https://github.com/aruizrab/rusty-core/issues/184)
- Every action is an event that names who asked for it: [#182](https://github.com/aruizrab/rusty-core/issues/182), [#184](https://github.com/aruizrab/rusty-core/issues/184)
- Injected faults and labels are read with a tool of their own: [#790](https://github.com/aruizrab/rusty-core/issues/790)
- Tried: an agent finds and repairs a fault: [#199](https://github.com/aruizrab/rusty-core/issues/199)
- `sim` runs many isolated scenarios per process: [#183](https://github.com/aruizrab/rusty-core/issues/183)

### An agent helps in the console

**Achieved when:** Somebody without any other program opens the console, gives a key for a language model, and asks why phones have no service. The agent finds and repairs the injected fault, and the user sees each action as it happens.

The console has a chat with an agent. The user brings a key of their own for a provider of language models, and the agent gets the same tools as over MCP. It answers while it writes, shows what it does to the core, and can be stopped at any time. A long conversation and a run with many events stay within what the model can read.

The key goes only to the provider that the user chose. Rusty Core itself contains no AI model.

- How the console talks to language models: [#791](https://github.com/aruizrab/rusty-core/issues/791)
- A connection with the user's own key: [#792](https://github.com/aruizrab/rusty-core/issues/792)
- The chat, with each action shown: [#793](https://github.com/aruizrab/rusty-core/issues/793)
- Long conversations and large runs: [#794](https://github.com/aruizrab/rusty-core/issues/794)
- Tried: the agent finds and repairs a fault: [#795](https://github.com/aruizrab/rusty-core/issues/795)

### Datasets come on request, with a description

**Achieved when:** Somebody asks an agent for a stadium concert with a gNB failure. The agent shows a plan, and after a yes, Rusty Core makes the group of datasets. Each one keeps the request, its scenario, and a text that says under which conditions it ran and what happened. Every sentence of that text agrees with the recording.

Every dataset has a description in plain English. Rusty Core writes it by rules from the scenario and the recorded truth, never with an AI model, so it repeats exactly and says nothing that did not happen. It tells apart what was asked for and what really happened.

An agent, in the console or in a program of the user's choice, turns a wish into a scenario with ranges. It uses tools that explain the format, check the file and forecast the cost. The plan and the start are separate tools, so the user can see the plan and agree before anything runs. Limits on runs, time and disk hold whatever the agent does. Rusty Core contains no AI model itself.

Request, scenario and description belong together in each dataset, so others can pair a description with a behavior, in either direction. Training models on them is not part of Rusty Core.

- What a description says, and how: [#747](https://github.com/aruizrab/rusty-core/issues/747)
- A description in every dataset: [#748](https://github.com/aruizrab/rusty-core/issues/748)
- A description of a group of datasets: [#749](https://github.com/aruizrab/rusty-core/issues/749)
- Tools with which an agent plans datasets: [#750](https://github.com/aruizrab/rusty-core/issues/750)
- The request stays with its datasets: [#751](https://github.com/aruizrab/rusty-core/issues/751)
- A tried example, from the wish to the datasets: [#752](https://github.com/aruizrab/rusty-core/issues/752)

### One scenario mixes 3GPP releases

**Achieved when:** Nodes of Release 17, 18 and 19 run in one scenario, and none sends anything that its release does not have.

Release 17 is the baseline. Release 18 and Release 19 are profiles in the same codebase, set per network function, gNB and UE, so one scenario can mix releases. Encoders never emit IEs outside the configured release, and the run manifest records each one.

- Profiles per node, enforced when encoding, and recorded: [#206](https://github.com/aruizrab/rusty-core/issues/206)
- Release 19 checked independently: [#92](https://github.com/aruizrab/rusty-core/issues/92)

### The core runs on a Kubernetes cluster

**Achieved when:** One container per function, using the standard HTTP/2 interfaces, passes the same scenarios, installed by a Helm chart and by an operator.

`distributed` runs one container per function, with SBI over HTTP/2 with 3GPP OpenAPI JSON, NRF discovery and PFCP over UDP 8805.

A single binary (`sim`, `run`, `nf`, `serve`, `validate`), a multi-stage distroless Docker image of at most 60 MB, Compose profiles and a Helm chart, and a Kubernetes operator after them.

- A process per function with the command `nf`, SBI and PFCP: [#207](https://github.com/aruizrab/rusty-core/issues/207)
- NRF, and discovery through it: [#208](https://github.com/aruizrab/rusty-core/issues/208)
- SBI: real HTTP/2, also as a choice in `sim` and `run`, and its capture: [#1223](https://github.com/aruizrab/rusty-core/issues/1223), [#185](https://github.com/aruizrab/rusty-core/issues/185), [#285](https://github.com/aruizrab/rusty-core/issues/285)
- The modes agree: [#211](https://github.com/aruizrab/rusty-core/issues/211)
- Another open source core can replace a function: [#212](https://github.com/aruizrab/rusty-core/issues/212)
- Calls between functions are protected and can be changed as a fault: [#209](https://github.com/aruizrab/rusty-core/issues/209), [#114](https://github.com/aruizrab/rusty-core/issues/114), [#301](https://github.com/aruizrab/rusty-core/issues/301), [#311](https://github.com/aruizrab/rusty-core/issues/311), [#304](https://github.com/aruizrab/rusty-core/issues/304)
- Clusters without SCTP or raw sockets: [#189](https://github.com/aruizrab/rusty-core/issues/189)
- Helm chart: [#210](https://github.com/aruizrab/rusty-core/issues/210)
- Kubernetes operator: [#188](https://github.com/aruizrab/rusty-core/issues/188)
- The web console with a core on a cluster: [#72](https://github.com/aruizrab/rusty-core/issues/72)

### The core analyses its own data

**Achieved when:** The core offers a subset of the NWDAF, and its results are compared with the ground truth.

- NWDAF subset: [#187](https://github.com/aruizrab/rusty-core/issues/187)

### Labs can rely on speed and formats

**Achieved when:** Scale results are published, and the scenario, dataset and API formats have compatibility guarantees.

Design targets, not yet measured: 100k UEs and 50 gNBs register and set up a PDU session in at most 60 s on one core, with at most 1 GiB of resident memory, at least 50k messages per second per core and at least 2M scheduler events per second.

- Publish the results against each target: [#213](https://github.com/aruizrab/rusty-core/issues/213)
- Every target is met. A miss stays open here until the maintainer accepts it: [#213](https://github.com/aruizrab/rusty-core/issues/213)
- The formats have room for what comes after 1.0, such as several of each function, roaming, 4G and text messages, checked on paper: [#760](https://github.com/aruizrab/rusty-core/issues/760)
- The formats have a compatibility promise, and 1.x gets fixes while 2.0 is built: [#214](https://github.com/aruizrab/rusty-core/issues/214), [#282](https://github.com/aruizrab/rusty-core/issues/282)
- Reference datasets for others: [#216](https://github.com/aruizrab/rusty-core/issues/216)
- The public 3GPP security tests run: [#215](https://github.com/aruizrab/rusty-core/issues/215)

### Core functions take over for each other

**Achieved when:** Phones are spread over two AMFs. One fails, its phones go on with the other, and the dataset shows who had to register again and who noticed nothing. A phone moves to an area of the other AMF and keeps its data session.

A scenario can have several AMFs and SMFs, as real cores do. gNBs spread phones over the AMFs by weight, and the AMF chooses an SMF for each data session. Phones can move from one AMF to another: when they register, in a handover, or because an AMF is taken out of service on purpose.

When a function fails, another one takes over, as far as 3GPP allows and the scenario has set it up. So a dataset shows how a failure spreads, or doesn't.

- Several AMFs in a scenario, and gNBs that choose one: [#779](https://github.com/aruizrab/rusty-core/issues/779)
- Phones move to another AMF: [#780](https://github.com/aruizrab/rusty-core/issues/780), [#487](https://github.com/aruizrab/rusty-core/issues/487)
- An AMF fails or is taken out of service, and others take over: [#781](https://github.com/aruizrab/rusty-core/issues/781)
- Several SMFs, which take over for each other: [#782](https://github.com/aruizrab/rusty-core/issues/782)
- The dataset shows it: [#783](https://github.com/aruizrab/rusty-core/issues/783)

### Recordings are checked against the 3GPP rules

**Achieved when:** Rusty Core reads a recording made by another core and an outside phone simulator, and says for each phone whether its signaling follows the rules. In a recording with a mistake put in on purpose, it names the first wrong message and the clause that it breaks. In recordings without mistakes, it finds none.

The checker takes a recording of 5G signaling from anywhere: Rusty Core, another core, a real phone, or a file that some program wrote. It needs no running network. For each message it asks whether it can be read, whether it is allowed at that point, and whether it fits the messages before it.

It tells apart what is wrong, what is allowed but unusual, and what it can't judge. It never calls something wrong because it doesn't know it.

It has limits: messages must be readable, so not encrypted, and it knows only the procedures that Rusty Core has. It says for each recording what it did not check.

- How rules are written and what a verdict is: [#753](https://github.com/aruizrab/rusty-core/issues/753)
- Recordings from anywhere: [#754](https://github.com/aruizrab/rusty-core/issues/754)
- Single messages: [#755](https://github.com/aruizrab/rusty-core/issues/755)
- Registration and connections: [#756](https://github.com/aruizrab/rusty-core/issues/756)
- Data sessions: [#757](https://github.com/aruizrab/rusty-core/issues/757)
- Handovers: [#758](https://github.com/aruizrab/rusty-core/issues/758)
- Tried on other cores, and on itself: [#759](https://github.com/aruizrab/rusty-core/issues/759), [#1097](https://github.com/aruizrab/rusty-core/issues/1097)

### Phones roam into other networks

**Achieved when:** A phone of one simulated network registers and uses data in another.

- Roaming: [#286](https://github.com/aruizrab/rusty-core/issues/286)

### Phones move between 5G and 4G

**Achieved when:** A phone moves between 5G and 4G and keeps its session.

- Working with 4G: [#288](https://github.com/aruizrab/rusty-core/issues/288)

### Phones call and text each other

**Achieved when:** Two simulated phones call each other through the core and send each other text messages, and a phone without a valid subscription makes an emergency call.

- Voice calls: [#287](https://github.com/aruizrab/rusty-core/issues/287)
- Text messages: [#784](https://github.com/aruizrab/rusty-core/issues/784)
- Emergency calls: [#785](https://github.com/aruizrab/rusty-core/issues/785)

## Standing rules

### Keep every function a pure, deterministic state machine

Every network function and simulated node is a pure, deterministic state machine: `handle(input, &mut Ctx)`. Clock, timers, randomness, outbound messages and events come through `Ctx`. There is no I/O, async runtime, wall clock or global state inside their crates. All state is serializable for snapshot, fork and restore.

- One interface, with everything through `Ctx`: [#11](https://github.com/aruizrab/rusty-core/issues/11), [#12](https://github.com/aruizrab/rusty-core/issues/12)
- Machine checks keep I/O, async, clocks and global state out: [#10](https://github.com/aruizrab/rusty-core/issues/10), [#87](https://github.com/aruizrab/rusty-core/issues/87)
- State that cannot be serialized does not compile: [#12](https://github.com/aruizrab/rusty-core/issues/12)
- A saved run continues with the same bytes: [#51](https://github.com/aruizrab/rusty-core/issues/51)

### Define every action once

What acts on a live core is separate from what triggers it. Every action is defined once, in the control API, and answered in one place. The console, the command line, REST, gRPC and MCP only pass it on. So whatever can be done with a live core can be done by a person in the console, by a command, and by an agent.

- One definition, answered without a network: [#52](https://github.com/aruizrab/rusty-core/issues/52)
- The console and MCP use it: [#64](https://github.com/aruizrab/rusty-core/issues/64), [#194](https://github.com/aruizrab/rusty-core/issues/194)
- The command line can do everything too, on any live core: [#786](https://github.com/aruizrab/rusty-core/issues/786)
- A core in `run` offers the same calls, except those that it cannot do, such as pause: [#559](https://github.com/aruizrab/rusty-core/issues/559)
- Operator actions have one implementation, also for the timeline: [#184](https://github.com/aruizrab/rusty-core/issues/184)
- CI finds an action that only one of the ways has: [#787](https://github.com/aruizrab/rusty-core/issues/787)

### Put real bytes on every interface

Genuine NAS (TS 24.501), NGAP with ASN.1 APER (TS 38.413), PFCP (TS 29.244), GTP-U (TS 29.281) and 5G security (TS 33.501, TS 35.206), checked by independent oracles: `tshark` decodes with no malformed packets, re-encoding gives equal bytes, and a differential codec agrees.

- NAS and NGAP, for every procedure we have: [#8](https://github.com/aruizrab/rusty-core/issues/8), [#13](https://github.com/aruizrab/rusty-core/issues/13), [#129](https://github.com/aruizrab/rusty-core/issues/129)
- PFCP and GTP-U: [#26](https://github.com/aruizrab/rusty-core/issues/26), [#89](https://github.com/aruizrab/rusty-core/issues/89)
- 5G security: Milenage, keys down to the one of the gNB, AES algorithms for NAS: [#15](https://github.com/aruizrab/rusty-core/issues/15), [#17](https://github.com/aruizrab/rusty-core/issues/17)
- 5G security: keys for handover and the radio: [#84](https://github.com/aruizrab/rusty-core/issues/84)
- 5G security: concealed subscriber identities: [#16](https://github.com/aruizrab/rusty-core/issues/16)
- 5G security: calls between functions: [#209](https://github.com/aruizrab/rusty-core/issues/209)
- RRC and PDCP for the signaling of the radio, as a choice: [#1225](https://github.com/aruizrab/rusty-core/issues/1225), [#1226](https://github.com/aruizrab/rusty-core/issues/1226)
- SBI: real HTTP/2 in `distributed`, and as a choice in `sim` and `run`: [#1223](https://github.com/aruizrab/rusty-core/issues/1223), [#185](https://github.com/aruizrab/rusty-core/issues/185), [#285](https://github.com/aruizrab/rusty-core/issues/285)
- `tshark` finds no malformed packets on any interface: [#44](https://github.com/aruizrab/rusty-core/issues/44), [#131](https://github.com/aruizrab/rusty-core/issues/131), [#185](https://github.com/aruizrab/rusty-core/issues/185)
- Re-encoding gives equal bytes: [#13](https://github.com/aruizrab/rusty-core/issues/13), [#89](https://github.com/aruizrab/rusty-core/issues/89)
- A differential codec for NAS, NGAP, PFCP and GTP-U: [#13](https://github.com/aruizrab/rusty-core/issues/13), [#89](https://github.com/aruizrab/rusty-core/issues/89), [#186](https://github.com/aruizrab/rusty-core/issues/186), [#92](https://github.com/aruizrab/rusty-core/issues/92)

### Harden it by default

No unsafe, every parser fuzzed, dependency and advisory checks, constant-time MAC and RES compares, zeroized keys, and secrets redacted from datasets and logs. Malformed input is a dataset feature, never a crash.

- No unsafe, and dependency and advisory checks: [#1](https://github.com/aruizrab/rusty-core/issues/1), [#10](https://github.com/aruizrab/rusty-core/issues/10)
- Every parser fuzzed: NAS, NGAP, PFCP, GTP-U and SCTP are, scenarios are not yet. Longer fuzzing, and of the functions too: [#565](https://github.com/aruizrab/rusty-core/issues/565), [#13](https://github.com/aruizrab/rusty-core/issues/13), [#89](https://github.com/aruizrab/rusty-core/issues/89), [#85](https://github.com/aruizrab/rusty-core/issues/85), [#83](https://github.com/aruizrab/rusty-core/issues/83), [#302](https://github.com/aruizrab/rusty-core/issues/302)
- Constant-time compares and zeroized keys: [#15](https://github.com/aruizrab/rusty-core/issues/15), [#93](https://github.com/aruizrab/rusty-core/issues/93)
- Secrets redacted from events and the N2 capture: [#95](https://github.com/aruizrab/rusty-core/issues/95), [#117](https://github.com/aruizrab/rusty-core/issues/117), [#44](https://github.com/aruizrab/rusty-core/issues/44)
- Secrets redacted from every other output: tables, captures, API responses, logs: [#48](https://github.com/aruizrab/rusty-core/issues/48), [#180](https://github.com/aruizrab/rusty-core/issues/180), [#185](https://github.com/aruizrab/rusty-core/issues/185), [#52](https://github.com/aruizrab/rusty-core/issues/52), [#191](https://github.com/aruizrab/rusty-core/issues/191), [#295](https://github.com/aruizrab/rusty-core/issues/295), [#298](https://github.com/aruizrab/rusty-core/issues/298)
- Malformed input can be injected and labelled: [#47](https://github.com/aruizrab/rusty-core/issues/47)
- Threats assessed, what the assessment found is fixed, and the public 3GPP security tests run: [#3](https://github.com/aruizrab/rusty-core/issues/3), [#215](https://github.com/aruizrab/rusty-core/issues/215), [#296](https://github.com/aruizrab/rusty-core/issues/296), [#297](https://github.com/aruizrab/rusty-core/issues/297), [#300](https://github.com/aruizrab/rusty-core/issues/300), [#301](https://github.com/aruizrab/rusty-core/issues/301), [#311](https://github.com/aruizrab/rusty-core/issues/311), [#314](https://github.com/aruizrab/rusty-core/issues/314)

### Never depend on the kernel of the host

In a container, the core is independent of the kernel that runs it. It never needs a custom kernel module on the machine, even if that machine is a Kubernetes node, as free5GC does. Avoid that at all costs.

- N2 without a required module: [#9](https://github.com/aruizrab/rusty-core/issues/9), [#85](https://github.com/aruizrab/rusty-core/issues/85), [#86](https://github.com/aruizrab/rusty-core/issues/86)
- N3, N4 and N6 without a module, TUN device or eBPF: [#191](https://github.com/aruizrab/rusty-core/issues/191), [#29](https://github.com/aruizrab/rusty-core/issues/29)
- N2 where a cluster has no SCTP and forbids raw sockets: [#189](https://github.com/aruizrab/rusty-core/issues/189), [#190](https://github.com/aruizrab/rusty-core/issues/190)

## Where the plan deviates

The plan does not deliver every goal as written. These are all the differences known today. The maintainer went
through them one by one and accepted them on 2026-12-25, and on 2026-12-28 those on roles, the Gym-style wrapper, the
exporter of training text and gaps that no goal needs, on 2026-12-30 the one on DTLS, and on 2027-01-01 the one on
the signaling of the radio. A new one is only a proposal until the maintainer accepts it.

### Narrower than the goal

| About | Difference | Reason |
|---|---|---|
| Datasets, Modes | The same bytes every time only in `sim` | Outside programs and networks decide the timing in the other modes |
| Datasets | A run that a person or agent steers repeats only by replaying the recorded actions | People and language models do not repeat themselves |
| Pause and fork, Control API, Console | Pause, step, snapshot and fork only in `sim`, for now. `sim` can also play in real time ([#51](https://github.com/aruizrab/rusty-core/issues/51), [#64](https://github.com/aruizrab/rusty-core/issues/64)). With a core in `run`, only the view can pause, go back and step ([#859](https://github.com/aruizrab/rusty-core/issues/859)) | A peer outside the process keeps its own state, which cannot be saved or rewound |
| Kernel independence | No module of ours is ever needed. But where a node's kernel has no SCTP **and** the cluster forbids `NET_RAW`, outside radios cannot attach ([ADR 7](adr/0007-sctp-backends.md)) | SCTP needs the kernel or a raw socket. A relay is planned in [#189](https://github.com/aruizrab/rusty-core/issues/189) |
| Kernel independence | On nodes where the kernel's own SCTP module is loaded, that module has to be used | It aborts every association that is not its own |
| Real bytes, Datasets | By default, calls between functions (SBI) are real bytes only in `distributed`. In `sim` and `run`, functions pass each other typed messages, and the capture renders them as HTTP/2. A setting chooses real HTTP/2 there too ([#285](https://github.com/aruizrab/rusty-core/issues/285)), but the TCP and TLS connection exists only in `distributed` | Writing and parsing them inside one process costs time in every run. A test compares the rendering with what `distributed` sends ([#185](https://github.com/aruizrab/rusty-core/issues/185)) |
| Real bytes, Datasets | By default, phones and gNBs pass each other typed messages for the signaling of the radio, and only the messages for the core and user packets in them are real bytes. A setting chooses real RRC and PDCP ([#1226](https://github.com/aruizrab/rusty-core/issues/1226)). RLC, MAC, and the radio's headers and encryption of user packets are never there | Writing and reading them costs time in every run. RLC and MAC need a schedule that the simulated radio does not have |
| Browser | One thread, `sim` only, small scenarios | GitHub Pages cannot enable threads, browsers have no raw sockets, and memory is limited ([ADR 5](adr/0005-browser-build.md)) |
| Datasets | `host.json`, with the time and machine of a run, is not part of the same bytes | It is there to differ. The manifest leaves it out |
| Datasets | A new version can change the bytes, so the promise is per version | The goal says "same scenario, seed and version" |
| Hardening | A scenario can export keys into the dataset, but only keys that the simulation generated itself, never configured ones | Encrypted signaling cannot be read without them. [#290](https://github.com/aruizrab/rusty-core/issues/290) adds a decrypted copy that needs no keys |
| Core functions | Not every procedure and option of the 3GPP specifications will be there. Every gap gets an issue when it is found, and one that no goal needs [stays outside the milestones](tracking.md#what-belongs-to-a-goal) | The specifications are too large for this project |
| Hardening, Real bytes | Security algorithms based on SNOW 3G and ZUC are missing, and the documentation says so | Both need a signed undertaking and a fee, and ZUC a patent license too. [#41](https://github.com/aruizrab/rusty-core/issues/41) stays open for when that changes |
| Hardening, Outside simulators | DTLS on N2 is missing, which TS 33.501 §9.2 wants in addition to IPsec. [IPsec](run.md#links-to-other-machines) outside of the program protects N2 and N3 ([ADR 25](adr/0025-protected-links.md)) | The DTLS that 3GPP names today limits the size of messages, its successor is still a draft at the IETF, and none of the outside radios that we plan for has it on N2 (OCUDU has it on other links). [#1034](https://github.com/aruizrab/rusty-core/issues/1034) stays open for when the successor is final, or somebody's radio needs DTLS |
| Scale | With everything recorded and `profile_b` concealment, which is not the default, a run misses the target for time | It takes about twice as long as a recorded run with the default. The target stays, and [#313](https://github.com/aruizrab/rusty-core/issues/313) plans it. [performance.md](performance.md) has the numbers for the other cases |

`unsafe` is not a deviation: it is forbidden in every crate, and only the maintainer can grant an exception.

### Changed

| About | Difference | Reason |
|---|---|---|
| Outside simulators | OCUDU instead of srsRAN | It is the successor of srsRAN. [#192](https://github.com/aruizrab/rusty-core/issues/192) also writes down whether srsRAN works |
| Control API | The MCP server comes with the milestone "AI agents operate the core", not with M3 as the maintainer's original text planned | An agent first needs a live core that it can pause and change |
| Control API, AI agents | No roles, no policy that checks actions, and no hash-chained audit log, which the maintainer's original text planned | One key opens the whole API. Every action is an event in the dataset. Limiting an agent is up to the program that runs it |
| AI agents | No Gym-style wrapper with reset and step, which the maintainer's original text planned | Whoever trains or compares agents can build it on the API |
| AI agents | No exporter of training text for language models (next message, masked IE, cause prediction, RCA Q&A), which the maintainer's original text planned | How signaling becomes training text depends on the model. Datasets have the messages, tables, true causes and descriptions to build it from ([#198](https://github.com/aruizrab/rusty-core/issues/198)) |
| Real bytes | Independent oracles are weaker for NAS and PFCP today: captured messages and vectors, no second encoder | None was at hand. [#186](https://github.com/aruizrab/rusty-core/issues/186) adds one |

### Later than the rest

| About | Difference |
|---|---|
| Core functions | PCF and NSSF come with the milestone "Slices and policies change during a run". Until then policy and slices come from the scenario. The NRF comes with "The core runs on a Kubernetes cluster", when functions first have to find each other |
| Core functions, Packaging | The NWDAF subset ([#187](https://github.com/aruizrab/rusty-core/issues/187)) and the Kubernetes operator ([#188](https://github.com/aruizrab/rusty-core/issues/188)) come after all other functions. The operator is the last part of the milestone "The core runs on a Kubernetes cluster", and the NWDAF subset has a milestone of its own |
| Core functions | Roaming ([#286](https://github.com/aruizrab/rusty-core/issues/286)), 4G ([#288](https://github.com/aruizrab/rusty-core/issues/288)) and voice ([#287](https://github.com/aruizrab/rusty-core/issues/287)) come after 1.0, each as a milestone of its own |
| Outside simulators | Real radio hardware ([#289](https://github.com/aruizrab/rusty-core/issues/289)) has an open issue but no milestone, because it needs equipment and perhaps a license to transmit |
| Real bytes, Datasets | The capture of calls between functions comes with the milestone "The core runs on a Kubernetes cluster" ([#185](https://github.com/aruizrab/rusty-core/issues/185)). Before that they are typed messages, recorded as events |
| 3GPP releases | Everything follows Release 17 until the milestone "One scenario mixes 3GPP releases" |
