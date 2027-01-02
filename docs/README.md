# Documentation

If you installed a release, read [its own documentation](https://github.com/aruizrab/rusty-core/blob/v0.11.0/docs/README.md).
On the branch `main`, these pages describe what comes next, and that can differ. Scenario files are one example.
What they describe and your release lacks comes with the next one. Only to use it before that, [build it from source](../CONTRIBUTING.md#build-and-run).

## Use it

- [Installing](install.md): the install script, what it changes and checks, and other systems.
- [Quick start](quick-start.md): record a run, open it in Wireshark, query it as a table, add a fault.
- [Command line](command-line.md): every command, and what they have in common.
- [Scenarios](scenarios.md): the file that describes an experiment, and its [JSON Schema](scenario.schema.json).
- [Presets](presets.md): typical phones and ready-made limits that a scenario can name.
- [Playing](playing.md): pause, step, save and fork a run, or watch it in real time.
- [Datasets](datasets.md): the files of a recorded run, every column and measurement, and what labels miss.
- [Control API](control-api.md): create, play and watch runs from other programs, over gRPC or REST.
- [Radios outside](run.md): the core in real time, for simulators such as UERANSIM and real networks.
- [Skill for AI agents](ai-agents.md): let Claude Code, Codex, Gemini CLI, Kiro and others use Rusty Core for you.
- [Web console](console.md): run a network in a browser or open a recorded run, and see what happened to a phone and why.
- [Browser](browser.md): the core in a page, without a server, and how large its runs can be.
- [Speed and memory](performance.md): how large a run can be, as measured.
- [On servers and clusters](clusters.md): a batch as a service or a Kubernetes job, and programs of yours that start many runs.
- [In a container](container.md): the image of each release, also with UERANSIM or PacketRusher next to it.
- [SCTP](sctp.md): the transport between gNBs and the core, for connections to the outside.

## Understand it

- [Architecture](architecture.md): the parts, the modes and the rules between them.
- [Decisions](adr): why it is built this way, one file for each decision.
- [Threat model](threat-model.md): what could go wrong with its security, and what is done about it.
- [Specifications](specs): which version of each 3GPP document the code follows.

## Follow and change it

- [Goals](goals.md) and [roadmap](../ROADMAP.md): what it is meant to become.
- [Principles](principles.md): how we decide when the goals leave a choice open.
- [Contributing](../CONTRIBUTING.md), [how work is tracked](tracking.md), [how it is tried](trying.md)
  and [how it is reviewed](review.md).
- [Working on the core](working.md): what to think of when you add something, where the bugs were, and other traps.
- [Work on the web console](../console/README.md): how to build it and work on it.
- [Running the code of dependencies](dependencies.md): what it can reach, and where a new version runs first.
- [Fuzzing](fuzzing.md): how made-up input looks for crashes, and what to do with a finding.
- [Trying to break the core](breaking.md): how an agent looks for wrong behavior every night.
- [Releasing](releasing.md): how versions and downloads are made.
- [Landing page](landing-page.md): how the page is built, tested and published.
- [Style](style/README.md): colors, type, fonts and the banner.
