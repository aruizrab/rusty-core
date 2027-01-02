# Governance

Rusty Core has one maintainer, who has the final say on everything and has
delegated routine merges to AI agents.

Decisions that are costly to reverse are discussed in an issue and recorded in
[`docs/adr`](docs/adr).

| Role | Who | Responsibilities | Access |
|---|---|---|---|
| Maintainer | [@aruizrab](https://github.com/aruizrab) | Direction, decisions listed under [Merging](#merging), releases, vulnerability response, conduct | Repository admin |
| Contributor | Anyone | Issues, pull requests, review comments | None needed |

## AI agents

Much of this project is written by AI agents that the maintainer directs. They
work through the maintainer's GitHub access and follow the same rules as anyone
else. The maintainer is accountable for what is merged.

## Merging

An agent may merge a pull request, its own included, when all of this is true:

- the `ci` and `pr-policy` checks passed on its latest commit, the latest run of
  every other check there passed or was skipped, and the branch is up to date
  with `main`, except [during the trial](#trial-landing-without-being-up-to-date);
- once the repository is public, every CodeQL job ran on that commit and the
  pull request adds no code scanning alert that `main` does not have;
- the latest [independent review](docs/review.md) is a `PASS` that covers that
  commit, as is the other one if [two reviewed it](docs/review.md#two-reviewers-for-a-large-change) at the same time, and was
  posted by the maintainer's account, which agents use. Anyone can
  post a review on a public repository, so one from another account never counts;
- every review comment is resolved.

The agent that merges checks each point on GitHub first and squash-merges with
the head commit pinned, so nothing slips in after the review. It waits while a release is
[brought back to `main`](docs/releasing.md#5-bring-it-back-to-main), or made [on `main`](docs/releasing.md#a-release-on-main).
[Issue #938](https://github.com/aruizrab/rusty-core/issues/938) says when an agent makes one.

These wait for the maintainer, who decides on the issue or pull request, except for what the
standing permissions below allow:

- version 1.0 and every official release after it;
- the scope of the project, which includes every change to the
  [goals](docs/goals.md) and to where the plan deviates from them;
- the [principles](docs/principles.md);
- the roadmap;
- the license;
- an exception to the ban on `unsafe` code;
- promises made in the maintainer's name, such as response times and support
  periods.

The maintainer gave agents three standing permissions on 2026-12-27, which need no
question each time. They can be taken back at any time.

- **Facts:** correct an outdated fact in the roadmap or the goals, such as "planned" for
  something that is done. What a goal asks for, its scope, the order and promises are not facts.
- **Licenses of dependencies:** use a library under 0BSD, MIT-0 or CC0-1.0. CC0-1.0 covers no
  patents ([ADR 13](docs/adr/0013-event-tables.md#the-license-of-tiny-keccak)), so prefer another
  library that is as good. Any license that [`deny.toml`](deny.toml) does not list still waits.
- **Details of the web console:** decide small questions of its design, and show the
  maintainer a short video of each visible step. Its direction still waits.

On 2026-12-30 the maintainer also let agents publish official releases of `0.x`, because small and frequent ones bring
new things to users sooner. It can be taken back at any time too. An agent may approve the workflow runs of the release
pull request from the branch `automation/release` when all of this is true:

- the version begins with `0.`;
- a [release candidate](docs/releasing.md#release-candidate) of the same program has passed all jobs of its release,
  which use it on new machines with x86-64 and ARM64, and what the agent that releases tried itself. "The same" means
  that nothing has landed since that changes what the release contains, except documentation;
- the pull request is what the scripts of the newest `main` make, which the agent
  [checks itself](docs/releasing.md#a-release-on-main).

It may merge the pull request once all its checks have passed and `main` is still the same. The agent then
tells the maintainer in a few lines what is new. No agent pushes to `automation/release` or pushes a version tag.

On 2027-01-01 the maintainer allowed the same **for one release of `0.x`** on
[a branch of its own](docs/releasing.md#a-release-on-a-branch-of-its-own), to see how it goes
([#1255](https://github.com/aruizrab/rusty-core/issues/1255)). Under the same conditions, where the release branch takes the
place of `main`, an agent may approve the runs of these two pull requests of our workflows and merge them:

- `automation/release-<version>` into `release/<version>`, which publishes the release;
- `automation/back-<version>` into `main`, after it is published. It needs no review, because a script makes it and a check
  makes it again.

Afterwards the agent tells the maintainer how it went, and asks whether this holds from then on. Until the answer, no agent
publishes a second one this way. What is picked into a release branch gets a review and all checks, as on `main`. No agent
pushes to a release branch, or to the branches of these pull requests, except to delete those of a release that is
[given up](docs/releasing.md#give-a-branch-up), or to create a release branch again at the tag of its release.

Two more decisions wait, which follows from delegating at all. Agents cannot extend their own
authority, so a change that removes or weakens this section, the review rules or
a required check waits for the maintainer; one that tightens them does not. And
a pull request from a fork waits too, because its checks run the workflow files
it brings with it.

Ask for such a decision once and completely: say what a yes changes, and link to the
issue or pull request where the maintainer writes it, because that is where it counts.

Agents may start a [release candidate](docs/releasing.md#release-candidate) when something
is worth testing. The maintainer allowed this on 2026-12-25.

If it is unclear whether a change is one of these, treat it as one. The
maintainer delegated merging on 2026-12-23.

## Trial: landing without being up to date

The maintainer decided on 2026-12-30 to try this until the end of 2027-01-06
([#1025](https://github.com/aruizrab/rusty-core/issues/1025)). A branch need not be up to date with `main`, so finished
work lands right after its review. Everything else above stays. In return, `main` can break when two changes do not fit
together, and these rules hold:

- **Before a merge**, `scripts/main-state.sh` says that `main` passes. If it is broken, only what repairs it lands. It also
  shows a stop from the top of [#938](https://github.com/aruizrab/rusty-core/issues/938), which holds for what it names.
- **If `main` changed since the checks ran**, merge it on your own machine without pushing. A conflict needs a push and
  [another review](docs/review.md#after-the-review), as always. If either side changed code, compile the result with its
  tests: `cargo check --workspace --all-targets --all-features --locked`, and `npm run check` in `console/` for its code.
- **What comes close to a limit** counts what others landed since its checks: two changes that fit alone may not fit
  together. These are the size of the [core for browsers](crates/portable/browser/tests/limits.json) and the instructions
  for each phone in [`measure-scale.sh`](scripts/measure-scale.sh).
- **After a merge**, whoever merged watches the checks of that commit on `main`. If one fails, they write it at the top of
  [#938](https://github.com/aruizrab/rusty-core/issues/938) and repair it. If a fix is not in review within an hour, they
  take the change back with a pull request that reverts it. A check that failed by chance runs again, and gets an issue.
  The workflow Cluster runs only when some files change, so start it on `main` by hand if a repair did not.
- **A release or a candidate** is made only while `main` passes. The scripts also refuse a commit whose CI did not.

To end it, turn on **Require branches to be up to date before merging** in the
[rules of `main`](https://github.com/aruizrab/rusty-core/settings/rules), set `strict_required_status_checks_policy` in
[`ruleset-main.json`](.github/ruleset-main.json) to `true`, and take out this section and the links to it. After the last
day the condition holds again, also if nobody has done that yet.

## What a single maintainer means

No second person approves changes. An agent with no part in the work
[reviews each one](docs/review.md) instead, which is weaker than a review by
another experienced person. Agents act only through the maintainer's access, so
if the maintainer becomes unavailable, nobody can take over this repository; the
license allows anyone to continue in a fork.

## Becoming a maintainer

A contributor with a record of sound changes and reviews can be invited. The
maintainer reviews that record first, grants the least access the role needs,
requires two-factor authentication, and adds the person to the table above.
