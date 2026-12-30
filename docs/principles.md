# Principles

How we decide when the [goals](goals.md) leave a choice open. The goals say what gets built, and their
[standing rules](goals.md#standing-rules) come before anything here. Only the maintainer changes this page. If a
principle leads to a bad result, say so in an issue instead of working around it.

When two good things compete, this order decides:

1. **Standards and security.** The core does what the 3GPP specifications say. A running core is safe for the machine
   and the network that it runs in, and nobody gets secrets or bad code into or out of the repository. The project works
   by open source standards and conventional workflows, and respects licenses and copyright.
2. **Efficiency.** The core needs as little memory, processor time and space as it can.

Where 3GPP leaves a choice, the secure option is the default. A weaker one is there only for tests, and only if they ask
for it.

## Product

Rusty Core makes simulations and datasets, and lets outside simulators connect. Training models is one use of the
datasets, not something that it does.

1. **A run must be right before it is fast.** A wrong run is worth nothing, and so is a simulation that does not
   repeat. What the core cannot do, it refuses and says so. It never pretends.
2. **The user decides what happens in a run.** Topology, phones, timing and faults come from the scenario. What the
   core chooses by itself shows in the recording.
3. **A feature is finished when it is in the data.** A scenario can use it, and the recording shows it, with labels
   for faults.
4. **Many large runs fit on ordinary machines.** Memory and time per phone matter in every change, and no run
   disturbs another.
5. **Code is readable first.** It gets harder to read for speed only where a measurement shows that it pays.
6. **Before 1.0, better beats compatible.** Formats may change when that improves them. The changelog says how to
   adapt.

## Design

For the console, the landing page and the command line. [Style](style/README.md) has the look.

1. **Good to look at and good to use.** If the two conflict, use wins.
2. **Show why, not only what.** From anything that went wrong, the user gets to the message, timer or fault that
   caused it.
3. **Let people touch the network.** They move, play, pause and step the thing itself, not a form about it.
4. **One language everywhere.** Scenario, command line, API and console use the same names. What someone does by hand
   in a simulation can be saved as a scenario.
5. **Errors help.** They say what is wrong, where, and what to do about it.

## Security

Rusty Core is a tool for labs, not a production network. The [threat model](threat-model.md) has the details.

**We always protect**

- the user's computer and network, from everyone whom the threat model does not trust;
- the keys and identities of real people;
- the source and the releases.

**We spend no effort on**

- keeping the keys of simulated phones secret, beyond leaving them out of the output by default: anyone with the
  scenario can compute them;
- stopping users from breaking their own experiment: attacks, damaged messages and weak settings are features when a
  scenario asks for them;
- anyone who already controls the user's computer;
- staying available under attack like an operator's network: it is enough that the machine and the data stay safe;
- walls between functions that run in one process.

**When in doubt**

1. **Closed by default, open by choice.** Where a port opens or real data can appear, the safe setting is the default.
   The user can open it with a clear setting, and gets a warning. One thing has no such setting: configured keys never
   leave the core.
2. **Every protection names its threat.** If it costs users a step or a feature, it says which threat in the threat
   model it stops. If there is none, leave it out.
