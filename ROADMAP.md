# Roadmap

This file explains where Rusty Core is going and why. It does not track progress: the
[milestones](https://github.com/aruizrab/rusty-core/milestones) and
[issues](https://github.com/aruizrab/rusty-core/issues) do, and they win if they disagree with this file.
What the project must become is in the [goals](docs/goals.md).

## What it is

Rusty Core is a 5G core you can experiment on. It runs the core network functions together with a
simulated radio network, and every run is a dataset: the same scenario, seed and version give the same
bytes. You can pause it, step it, copy it, break it on purpose, and let a program or an LLM agent
operate it.

It is for:

- **telecom R&D**, to exercise procedures, mobility and faults on a core that can be stopped and inspected;
- **machine learning and data work**, for labelled, reproducible traces and KPI time series;
- **LLM agents**, as an environment with tools, observations and ground truth;
- **interoperability testing**, against other people's radio and phone simulators.

It is not a production core. Running a real network needs hardening, redundancy and operations work
that would compete with everything above. If you need one, use
[Open5GS](https://github.com/open5gs/open5gs) or [free5GC](https://github.com/free5gc/free5gc).

## Milestones

Each milestone is a collection of issues that together can be demonstrated. There are no dates, because there is no
track record yet to base them on.

**They are not a queue.** Several can be worked on at once. An issue waits only for the issues that it names as
blocking, never for an earlier milestone. Releases come out in the order of their versions, so a later milestone that
is finished early waits for its release, not for its work.

| Milestone | Done when |
|---|---|
| **v0.1.0: One phone registers, reproducibly** | One command runs a YAML scenario in which a simulated phone registers; Wireshark decodes the capture, and running it again, natively or as wasm, gives the same bytes |
| **v0.2.0: Sessions, faults and datasets** | A population of phones opens data sessions while faults are injected, and the run produces events, KPIs, ground-truth labels and a manifest |
| **v0.3.0: External simulators attach** | UERANSIM and PacketRusher register and pass traffic against an unprivileged container that needs no kernel module; a first web viewer opens a saved run |
| **v0.4.0: A live core in the browser** | The landing page runs a real scenario in the visitor's browser, which can be paused, stepped and forked from the web console |
| **v0.5.0: Agents operate the core** | An LLM agent diagnoses and repairs an injected fault through MCP, and every action it took is in the audit log |
| **v0.6.0: Mobility, radio and 3GPP releases** | Phones move between cells under a radio model, slices and policy are dynamic, and one scenario mixes releases |
| **v0.7.0: Distributed on Kubernetes** | One container per function, using the standard HTTP/2 interfaces, passes the same scenarios |
| **v1.0.0: Measured scale and stable formats** | Scale results are published, and the scenario, dataset and API formats have compatibility guarantees |

**v0.1.0 is the minimum core that runs**, and nothing more: one gNB, one phone, one successful
registration, and proof that it repeats. It is built and on `main`.
Everything after it is a feature added to a core that already works. The first published release is v0.2.0.

Every requirement of a goal has at least one issue. Those of later milestones are outlines, which are refined or
split when somebody starts them, because a detailed plan made now would be a guess.

**Why outside simulators are released before the browser.** Our phones, radios and core share one codebase, so
they can all misread the specification in the same way and still agree with each other. Wireshark checks
that messages are well formed, not that the behavior is right. Datasets from a core that has never
talked to anyone else would be hard to trust.

**Later than 1.0:** the NWDAF subset, a Kubernetes operator, 4G, roaming, voice and real radio hardware.

## What is hard

- **"Same bytes" has limits.** It can hold in simulation. It cannot hold in real time or distributed
  mode, where outside programs and networks decide the timing. A session steered by a person or an agent
  is reproducible only by replaying its recorded actions, since an LLM does not repeat itself.
- **The scale target leaves very little room.** 100,000 phones registering and opening a session within
  60 seconds on one CPU core is 600 microseconds per phone, for the phone, the radio and the core
  together. Concealing and revealing identities alone takes about three elliptic curve operations per
  phone, or roughly 150 microseconds at the 19,773 per second that OpenSSL reached on one 2.1 GHz test
  machine. One GiB of memory is about 10 KB per phone. This might be possible with capture turned off.
  With every message captured, it probably is not. Both cases will be measured and published.
- **The message rate and the registration target may disagree.** 50,000 messages per second gives 30
  messages per phone in 60 seconds. If calls between core functions count, one phone probably needs more
  than that. The budget is settled by measuring in v0.2.0.
- **Breadth.** The specifications are huge, and this plan adds a simulator, a data pipeline, an agent
  interface and a web console to a core. For a small project this is the largest risk. Every milestone
  has to be useful if the next one never comes.
- **Novelty is narrower than it looks.** [Another Rust core](https://github.com/NextgCoreLab/nextgcore)
  exists, [another core has an MCP server](https://github.com/francurieses/claudia-5gc), and
  [labelled 5G datasets](https://github.com/DLTeamTUC/5GDatasets) are published. What we did not find is
  one that can be reproduced exactly, forked in the middle, and run in a browser. That is the part to
  protect when something has to be cut.
- **Some security algorithms have a price.** 128-NEA1 and 128-NIA1 build on SNOW 3G, whose
  [published terms](https://www.gsma.com/solutions-and-impact/technologies/security/security-algorithms/)
  include a signed undertaking and a EUR 4,000 fee for non-members of the GSMA. Until that is resolved
  only the AES algorithms are implemented, and the project must not claim full compliance with TS 33.501.
