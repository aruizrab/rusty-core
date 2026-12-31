# Running the code of dependencies

Build scripts and macros of our dependencies run during `cargo build`, and their other code runs in our tests and
programs, all with the rights of whoever starts it. For an AI agent, that includes the maintainer's access to GitHub.

## The rule

**A new or updated dependency runs first where it cannot use that access.** This holds for each change of a version in
`Cargo.lock`, `fuzz/Cargo.lock` or `console/package-lock.json`, and there are two ways:

- **In CI:** push the branch, mark the pull request as ready for review, and wait until all checks pass, among them `ci`,
  before you build it yourself. The checks of a draft are not enough, because they do not build every dependency, such as
  those for fuzzing or wasm. Jobs that build a pull request get no secrets, and a token that can at most read, or write
  the findings of code scanning.
- **On your computer**, with [`scripts/isolated.sh`](../scripts/isolated.sh) in front of the command:

  ```sh
  cargo add some-crate       # Changes Cargo.toml and Cargo.lock, and runs nothing of it.
  scripts/isolated.sh cargo test --workspace --all-features --locked
  ```

  If a build works only without the script, find out what it wanted to reach before you run it.

An editor counts too: rust-analyzer runs build scripts and macros as soon as it sees them.

For pull requests from forks and from Dependabot, the stricter rule in [Trying a change](trying.md#what-has-to-be-tried)
applies: agents do not run them at all.

## Updates from Dependabot

[Dependabot](../.github/dependabot.yml) opens a pull request each week for what is outdated. It needs no issue, but
the same checks and [review](review.md) as any other, and whoever finds one that waits takes it to its end:

- **Its checks passed:** get the review and merge it. Do not build or run it yourself.
- **A check failed, or it changes only a part of what belongs together:** do not push to its branch. Make the update in a
  pull request of your own, with an issue, and say in it that it replaces the one of Dependabot. Close that one with a link.
- **We cannot or do not want to take it:** add it to `ignore` in the settings of Dependabot, with the reason and what
  would change that. To leave out one version of a crate and still get later ones, add `versions: ["= 1.2.3"]`. Without
  the `=`, all that Cargo takes for compatible are left out too. Then close the pull request. Closing alone is not
  enough: if it belongs to a group, as nearly all do, the same version comes back.

Look at why we pin a version before you raise the pin. The comment next to it in `Cargo.toml` says so.

## What the code can reach

On a cloud machine of Claude Code, where most agents work, code that runs without the script has the rights of the
agent, who is root there.

| It can | What limits that |
|---|---|
| Use GitHub as the maintainer: push to branches, change issues, comment, merge | The token itself stays [outside the machine](https://code.claude.com/docs/en/cloud-environments#github-proxy). A proxy adds it to requests, only for the repositories of the session, and refuses to delete branches or push tags. `main` takes only pull requests with passing checks, but the code could open one and merge it |
| Read the environment of the agent, and use its other connections | Nothing here |
| Send what it finds to other computers | The network settings of the environment allow only some hosts, but GitHub is one of them |
| Change the source, the settings of Git and the installed programs, and so what happens later | The machine is thrown away after the session. What was pushed stays, but is reviewed |

The first row follows from the documentation of Claude Code and the settings of this repository. We did not try it with
an attack. On a computer of your own, the code can use whatever you are signed in to, and nothing is thrown away.

## What the script does

It uses [bubblewrap](https://github.com/containers/bubblewrap), which works only on Linux. On Ubuntu, install the package
`bubblewrap`. First it downloads the dependencies, which runs none of their code. Then the command runs

- without network, except to itself;
- with an environment of its own, so without access tokens, without input or what you type, and without files that
  the caller has open;
- without seeing other processes, their sockets, or files in your home directory other than the Rust tools, the downloaded
  dependencies and the repository;
- without the special rights of root, also when root starts the script;
- unable to write anywhere but in a temporary directory and `target`, which is `target/isolated` outside.

[`scripts/isolated-tests.sh`](../scripts/isolated-tests.sh) checks this in CI.

- **Never run or open anything from `target/isolated` without the script**, because the code decided what is in there.
- It does not work for scripts that need the network, Docker or files outside `target`. Leave those to CI,
  and the console too, because it writes to `console`. `npm ci` alone [runs no code of
  packages](../console/README.md#packages).
- The code can still read the repository with its Git directory, `/usr`, `/opt` and `/etc`. If root starts the script, that
  includes files there that only root may read. It cannot send them away, but it can print them.
- In a terminal its output goes through a pipe, so most programs print no colors.
- It shares the kernel, so a hole there could let the code out. On a virtual machine, it does not block the sockets that
  lead to the host (`AF_VSOCK`).

## What remains

A first run shows only what the code does then. Hostile code can wait, or notice where it is, and do harm in a later
build without the script. Against that help the script itself, which you can use for every build, and the
[seven days](../.github/dependabot.yml) that routine updates wait, in which others may find it.
