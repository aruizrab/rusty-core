# How work is tracked

The repository shows the real state of development. If something is not in an
issue, it is not planned. If an issue's status is wrong, that is a bug in the
process: fix it on the spot.

## Issues

Every change starts from an issue, except Dependabot updates. Search for an
existing one first. Report a security problem [privately](../SECURITY.md), never in an issue.

An issue says what the fields of the matching [form](../.github/ISSUE_TEMPLATE) ask for, with acceptance criteria
that somebody can check without having seen your conversation, and the clause of the specification where it follows
one. It also has:

| | Labels | Rule |
|---|---|---|
| Type | `type:feature` `type:bug` `type:spike` `type:design` `type:test` `type:docs` `type:chore` | exactly one |
| Status | `status:triage` `status:ready` `status:in-progress` `status:blocked` `status:in-review` | exactly one while open, none when closed |
| Priority | `priority:critical` `priority:high` `priority:medium` `priority:low` | exactly one after triage |
| Area | `area:*` | one or more after triage |
| Milestone | | only when [the goal needs the issue](#what-belongs-to-a-goal). An issue without one can be taken at any time |

Dependencies between issues use GitHub's "blocked by" relation. Labels are defined in
[`.github/labels.json`](../.github/labels.json); change them there.

## Priority

A priority says how soon an issue should be done, whether or not it has a milestone.

| Priority | Means |
|---|---|
| `critical` | Drop other work |
| `high` | It hurts users or blocks other work. Done soon, also without a goal |
| `medium` | Worth doing when there is room |
| `low` | Can wait, such as a small bug, a chore or a rare 3GPP feature |

At the same priority, bugs come before missing features, and missing features before chores. Within step 3 below, the
order of the goals counts first, then the priority. A priority can change, for example when a `low` issue starts to
block something.

`high` without a goal stays rare, and such an issue says whom it hurts or what it blocks.

When there is a choice, work goes in this order:

1. `critical`, with or without a goal
2. `high`, with or without a goal
3. the rest of the work for goals, in [the order of goals.md](goals.md#milestones)
4. `medium` and `low` without a goal, when there is room

An issue that blocks another one comes before it, whatever their places in this list. Several can be worked on at once,
[if they do not change the same code](working.md#before-you-start-a-feature).

## Goals

[goals.md](goals.md) holds what the maintainer wants. A goal that we can reach is a
[milestone](#milestones), and the others are standing rules that apply to every
change. Goals have no issues of their own.

- When an issue covers a requirement that no listed issue covers, name it there in
  `goals.md`, in the same or an earlier pull request.
- The wording and the requirements belong to the maintainer. Adding an issue to a
  requirement is routine. Changing a requirement is not.

## What belongs to a goal

A milestone holds only the issues that its goal needs to be reached: `goals.md` names them as requirements, or
"Achieved when" would not honestly hold without them. A related topic is not enough.

- Give a feature, bug or test its milestone when the goal needs it. When in doubt, it does.
- A gap found on the way that no goal needs, such as missing 3GPP behavior, stays open without a milestone. Anyone
  can take it one day, and a search for [open issues without a milestone](https://github.com/aruizrab/rusty-core/issues?q=is%3Aissue+is%3Aopen+no%3Amilestone)
  shows them.
- Moving a requirement out of its goal needs the maintainer's yes. Never move an issue so that a goal can close.

## Status

| Status | Means | Moves on when |
|---|---|---|
| `triage` | Not assessed | It has acceptance criteria, a type, a priority and an area |
| `ready` | Can be started | Someone starts it |
| `in-progress` | Being worked on | Its pull request is ready for review |
| `blocked` | Cannot move | The blocker is gone |
| `in-review` | Pull request ready for review | Merged, or sent back |

Closed as completed means merged with its acceptance criteria met. Work that
will not happen is closed as "not planned" or "duplicate", with a reason.

The [tracking workflow](../.github/workflows/tracking.yml) handles the
mechanical parts:

- a new issue without a status gets `status:triage`;
- adding a status removes the previous one, and closing removes it;
- a draft pull request sets its issue to `in-progress`, and a ready one to
  `in-review`;
- a pull request copies the type, area, priority and milestone of its issue.

It cannot do this for pull requests from forks, so a maintainer does.

When an issue past triage lacks a type, a priority or an area, has two types or priorities, or has a label that
`labels.json` lacks, a comment there says so, and goes away once that is put right. The tracking workflow and
[the label workflow](../.github/workflows/issue-labels.yml) keep it.

## Nothing only elsewhere

Whoever has only this repository must be able to take up the work. So nothing that this needs may stay in a session, on a
machine, or in the notes or files of an agent, except [what must not be public](#what-must-not-be-public):

- **Code:** push it before you stop, also unfinished. If your pull request is on the branch, or the work waits for
  another one, use a branch of its own without a pull request, which starts no checks. A comment on the issue names the
  branch, what it stands on, which commits belong to the issue, and what is missing.
- **Order:** when several pull requests are ready, [#938](https://github.com/aruizrab/rusty-core/issues/938) says which
  one lands next. Once yours has a passed review and green checks, and merges and compiles with everything above it, add
  it at the end of the ready ones there. If the first is not ready when its turn comes, the next ready one goes. Ask
  whoever coordinates only when two do not fit together, or when something should overtake others. After yours has
  landed, take its line out there and move the next one up, in the same step as telling the next one. During the
  [trial](../GOVERNANCE.md#trial-landing-without-being-up-to-date), only pull requests that conflict or come close to the same
  limit have an order. The others land once they are ready.
- **Decisions of the maintainer** that were made elsewhere: write on the issue what was decided and when. Where
  [GOVERNANCE.md](../GOVERNANCE.md#merging) wants their own comment, ask for it.
- **What you learned:** put it where the next one will look. That is the document about the topic, a comment in the code, or
  [Working on the core](working.md) for traps. Measurements and sources for open work go on its issue.

### What must not be public

This repository is public. These never go here, neither in code nor in an issue:

- **A vulnerability before its advisory is published**, and its fix. That is one that somebody
  [reported privately](../SECURITY.md), or one that you found and that is [a vulnerability by this test](breaking.md). Push no
  branch for it and do not mention it on an issue or in a pull request. This comes before all of the above. Other bugs go
  on issues as always. [SECURITY.md](../SECURITY.md#how-a-fix-gets-out) says where the fix is made and how it gets out.
- **Secrets and data of real subscribers.**
- **Personal things about the maintainer**, such as whom they work with or why they need something, and quotes from
  private chats. Write down what was decided, not the conversation. Do not link to private chats or files either. Only the
  links that a tool adds to commits and descriptions may stay.

If you are not sure, leave it out and ask the maintainer.

## Comments

Labels say what the state is; comments say why. Comment on the issue when you:

- **start:** the approach, in a sentence or two;
- **change course:** what you learned and what changes, including scope;
- **block:** what is in the way and who or what can clear it;
- **stop before finishing:** what is done, what is left and where the branch is;
- **finish:** anything the pull request does not say, such as follow-up issues.

Review discussion belongs on the pull request. Do not post comments that only
repeat a label change or say that work continues.

## Milestones

A milestone is a set of issues that together achieve something you can see. Its
name says what, and its description says when it is achieved. It is not a
version and is never named after one: a release contains whatever is on `main`
by then, often parts of several milestones. The text comes from `goals.md`, and
the tracking workflow copies it to GitHub, so never edit a milestone there. The
one exception is a new name: change the title on GitHub right before the merge,
because the workflow finds milestones by their title. In documents, name a
planned feature's milestone, not a version.

It closes when all its requirements are met, no open issue is left in it and the maintainer agrees. A closed goal
means "it does what we promised", not "nothing is missing": the closing comment names the known gaps, with their
issues. Move an issue out explicitly, with a comment that says why.

Milestones are not a queue. Work on several can go on at once, and a milestone
never holds an issue back. An open issue in its "blocked by" list does, and so does
[other work on the same code](working.md#before-you-start-a-feature), which needs no link. Add a link only if the work
really cannot start without the other.
[goals.md](goals.md#milestones) lists them in the order that we prefer, for when
there is a choice. [Priority](#priority) says which urgent work comes before that order.

There is no project board. It would be a second copy of the status that can
drift from the labels. Filter issues by label or milestone instead.
