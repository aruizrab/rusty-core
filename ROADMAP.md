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

A milestone is a set of issues that together achieve something you can see. It is not a version: a release contains
whatever is on `main` by then, which can be parts of several milestones. The [changelog](CHANGELOG.md) says which version
brought what. There are no dates, because there is no track record yet to base them on.

[goals.md](docs/goals.md#milestones) lists them, with what each one achieves, when it is achieved and the issues behind
it. The [milestones on GitHub](https://github.com/aruizrab/rusty-core/milestones) show how far each one is.

**They are not a queue.** The list is in the order in which we prefer to work, so when two issues are equally ready,
take the one of the earlier milestone, after [urgent work](docs/tracking.md#priority). But several can be worked on at once, and an issue never waits for a milestone.
It waits for the issues that it names as blocking, and for [its turn](docs/working.md#before-you-start-a-feature): work on the
same code goes one after another, and only a few features are built at once.

Every requirement of a milestone has at least one issue. Those of later milestones are outlines, which are refined or
split when somebody starts them, because a detailed plan made now would be a guess.

**Why outside simulators come before the browser.** Our phones, radios and core share one codebase, so
they can all misread the specification in the same way and still agree with each other. Wireshark checks
that messages are well formed, not that the behavior is right. Datasets from a core that has never
talked to anyone else would be hard to trust.

**Without a milestone:** issues that no milestone needs and that anyone can take at any time, such as
[real radio hardware and phones](https://github.com/aruizrab/rusty-core/issues/289), which needs equipment and perhaps a
license to transmit. [Gaps that no milestone needs](docs/tracking.md#what-belongs-to-a-goal) are there too.

## When 1.0 comes

Versions follow [Semantic Versioning](https://semver.org/). Before 1.0 anything may change. From 1.0 on, a change
that breaks the scenario, dataset or API formats needs a new major version, and a feature that breaks nothing is a
minor one.

So 1.0 is a promise about the formats, not the end of the list of features. It comes when the formats have settled and
labs start to rely on them, and the maintainer decides when that is. It does not come before all milestones up to
"Labs can rely on speed and formats" in the [list](docs/goals.md#milestones) are achieved. Those before it still change
the formats, and that one makes the promise.

The milestones after it mostly add things: core functions that take over for each other, a checker for recordings, roaming,
4G, calls and text messages. They come in 1.x releases, unless one breaks a format. Some bring new kinds of networks and
functions into a scenario, so before 1.0 we [check on paper](https://github.com/aruizrab/rusty-core/issues/760) that the
formats have room for them. If that turns out wrong, they need a 2.0.

There is no rush to 1.0, and work goes on until everything in the [goals](docs/goals.md) is there.

## What is hard

- **"Same bytes" has limits.** It can hold in simulation. It cannot hold in real time or distributed
  mode, where outside programs and networks decide the timing. A session steered by a person or an agent
  is reproducible only by replaying its recorded actions, since an LLM does not repeat itself.
- **The scale target leaves very little room.** 100,000 phones registering and opening a session within
  60 seconds on one CPU core is 600 microseconds per phone, for the phone, the radio and the core
  together. One GiB of memory is about 10 KB per phone. Both hold today with the default settings, also
  with everything recorded, but a slow or busy machine can still miss the time, and little of the memory
  is left. With everything recorded and `profile_b` concealment, the time is missed.
  [performance.md](docs/performance.md) has the numbers. Every new feature uses more of both, so CI measures them.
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
