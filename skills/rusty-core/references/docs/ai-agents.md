# The skill for AI agents

A skill teaches an AI agent how to use Rusty Core from the [command line](command-line.md): to install it, write a scenario, run
it, control a [live core](control-api.md) while it runs, and answer questions about the recording. It works in every agent that knows the open
[Agent Skills](https://agentskills.io/specification) format, and needs no server, also where MCP isn't available or allowed.

It is a folder of text files: a short `SKILL.md`, which the agent reads first, and all of this documentation with the
example scenarios, which it searches without a network. Nothing in the folder runs by itself.

Each release since v0.4.0 has it.

## Get the folder

Each way, you get the folder `skills/rusty-core`:

- **With the [install script](install.md):** it is in `~/.local/share/rusty-core/current/skills/rusty-core`, and fits the program next to it.
- **From the archive of a release:** it is next to the program that it describes. [Check the archive](../README.md#download-and-verify)
  first. The archives are for Linux, but the skill in them is the same for every system.
- **From the repository:** `skills/rusty-core` on `main` is that of the newest official release. A tag such as `v0.4.0` has that of
  its own version.

## Install it

Copy the folder, so that `SKILL.md` ends up in `rusty-core` in one of these directories:

| Agent | In one project | For all your projects |
|---|---|---|
| [Claude Code](https://code.claude.com/docs/en/skills) | `.claude/skills/` | `~/.claude/skills/` |
| [Codex](https://learn.chatgpt.com/docs/build-skills) | `.agents/skills/` | `~/.agents/skills/` |
| [Gemini CLI](https://geminicli.com/docs/cli/using-agent-skills/) | `.agents/skills/` or `.gemini/skills/` | `~/.agents/skills/` or `~/.gemini/skills/` |
| [Kiro](https://kiro.dev/docs/skills/) | `.kiro/skills/` | `~/.kiro/skills/` |

For example, for Codex and Gemini CLI, after the install script:

```sh
mkdir -p ~/.agents/skills
cp -R ~/.local/share/rusty-core/current/skills/rusty-core ~/.agents/skills/
```

Then ask your agent something like "simulate 100 phones with Rusty Core and tell me how many registered". It should say that it uses the
skill `rusty-core`. If it does not find it:

- Start the agent again.
- Gemini CLI reads the skills of a project only if you trust its directory. `gemini skills list` shows what it found.
- Custom agents of Kiro load a skill only if their `resources` name it, as `skill://.kiro/skills/*/SKILL.md`.

### With a command

[`skills`](https://github.com/vercel-labs/skills), a program by Vercel, copies the folder into the right place for many agents. It needs
Node.js:

```sh
DISABLE_TELEMETRY=1 npx skills add aruizrab/rusty-core --skill rusty-core
```

`aruizrab/rusty-core@v0.4.0` takes that version instead of the newest. Keep the option `--skill`, because the repository also has skills
for those who work on Rusty Core. This downloads and runs a program that is not ours, with your rights, so copy the folder if you do not want that.

### What we tried

| | Agent finds the skill | Agent works with it |
|---|---|---|
| Claude Code 2.1.358 | Tried | Tried with Claude models, as [below](#does-it-help) |
| Codex 0.180.0 | Tried | One whole task, at the fourth start, with gpt-oss 20B, a free model on the same computer |
| Gemini CLI 0.74.1 | Tried | Not tried |
| Kiro | Only read in its documentation | Not tried |
| `skills` 1.12.2 | Tried from a local folder, for all four. Not with a download from GitHub | |

This was on 28 December 2026. Codex had no network and was told to use the skill, and where the clone is. It built Rusty Core, wrote a
scenario for 50 phones, ran it, and answered from the recording how many registered and when the last one did. Both answers were
right. It needed several attempts for the scenario and the query, and half an hour, most of it because the model ran without a graphics card. At the
first start, it read the clone instead of the skill, so we stopped it and said that the clone is only for building. Two more ran out of memory.

## Versions

A skill describes one version of Rusty Core, which its `SKILL.md` names. The agent compares it with `rusty-core --version`. If they
differ, it tells you, and relies on what the program itself says: its help, its schema and the errors of `validate`. When you
update the program, replace the folder too.

## Does it help?

It saves time and tokens, above all for smaller models and where Rusty Core cannot do what is asked. Our checks found no difference in how good
the answers were.

On 28 December 2026, we gave fresh agents the tasks in [`skills/evals`](https://github.com/aruizrab/rusty-core/tree/v0.11.0-rc.1/skills/evals), which were four then, each once with the skill and once without. Scenarios
had format 1 then, so one of the tasks now has another recording:

| Model | Tasks | Checks passed, with and without | Time | Tokens |
|---|---|---|---|---|
| Claude Sonnet 5.6 | All four | 16 and 16 of 17 | 6 instead of 13 minutes | 334,000 instead of 373,000 |
| Claude Haiku 5.5, after improving the skill | Three, without the installation | 12 and 12 of 13 | 6 instead of 22 minutes | 276,000 instead of 432,000 |

- **Most of the time was saved in one task, which asks for something that Rusty Core cannot do.** With the skill, an agent read that nobody
  enforced rates in that version. Without it, both models built and ran experiments to find out. In the other tasks, Sonnet was as fast without the skill, and
  Haiku took 4 minutes with it instead of 6.
- **Without the skill, the smaller model also said two wrong things** that no check looks for: that phones with a late data session had lost it, and
  that phones which had nothing to send may be stuck because of a bug.
- **What this does not show:** each task ran only once in each way, the skill's author wrote the tasks and the checks and graded the answers, and only Claude
  models took part. Agents without the skill could read the schema and the help of the program.

## Is it safe?

An agent does what a skill says, with the rights that you gave the agent. So take it only from this repository or a verified archive, and
read `SKILL.md` first, which is short. It tells the agent

- to verify a download before it runs it, and to ask you if it cannot;
- never to use root;
- not to delete recordings, let other machines reach a port, or connect to real networks unless you ask for it. To control a
  live core, it does start `serve`, which only this machine can reach, and only with a token.

These are requests to a language model, and nothing enforces them. What your agent may run is decided in its settings.

## Build it from a clone

Only those who work on Rusty Core need this. It makes the skill for exactly the source that you have, also between releases. It needs Linux, or Bash 4 and the GNU tools:

```sh
scripts/build-skill.sh ~/.agents/skills/rusty-core
```

It fits only a program built from the same commit, and says so to the agent.

To change the skill, edit `skills/rusty-core.md`, which becomes `SKILL.md`, or the documentation. Never edit
`skills/rusty-core`: [a release](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/releasing.md) makes it. `scripts/check-skill.sh` checks both, and so does CI.
