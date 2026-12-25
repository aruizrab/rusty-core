# How work is tracked

The repository shows the real state of development. If something is not in an
issue, it is not planned. If an issue's status is wrong, that is a bug in the
process: fix it on the spot.

## Issues

Every change starts from an issue, except Dependabot updates. Search for an
existing one first. An issue has:

| | Labels | Rule |
|---|---|---|
| Type | `type:goal` `type:feature` `type:bug` `type:spike` `type:design` `type:test` `type:docs` `type:chore` | exactly one |
| Status | `status:triage` `status:ready` `status:in-progress` `status:blocked` `status:in-review` | exactly one while open, none when closed |
| Priority | `priority:critical` `priority:high` `priority:medium` `priority:low` | exactly one after triage |
| Area | `area:*` | one or more after triage |
| Milestone | | set once the work is committed to, and always for missing 3GPP behavior; never on a goal. An issue without one can be taken at any time |

Dependencies between issues use GitHub's "blocked by" relation. Labels are defined in
[`.github/labels.json`](../.github/labels.json); change them there.

## Goals

GitHub has no goals of its own, so each goal in [goals.md](goals.md) is an issue
with the label `type:goal`. Its body lists the requirements, each with the issues
that implement it. Those issues are its sub-issues, so GitHub shows how many are
closed.

- An issue has one parent at most. If it serves several goals, the others name it
  in their requirements.
- Give every new feature, and every bug or test that serves a goal, the goal as its
  parent. Upkeep of the repository needs none.
- Tick a requirement when it is met on `main`, not when its issue closes.
- The wording in `goals.md` belongs to the maintainer, and the issue only repeats
  it. Adding issues to a requirement is routine. Changing a requirement is not.
- A goal is `in-progress` once work on any of its issues has started, and `ready`
  before that. It is never `blocked`. Its priority says how much it matters
  compared with other goals.
- A goal closes when all its requirements are met and the maintainer agrees.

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
name says what, and its description says when it is achieved. It is not a version
and is never named after one: a release contains whatever is on `main` by then,
often parts of several milestones. In documents, name a planned feature's
milestone, not a version.

It closes when all its issues are closed. Move unfinished issues out
explicitly, with a comment, rather than letting a milestone linger.

Milestones are not a queue. Work on several can go on at once, and a milestone
never holds an issue back. Only an open issue in its "blocked by" list
does. Add such a link only if the work really cannot start without the other.
[ROADMAP.md](../ROADMAP.md#milestones) lists them in the order that we prefer, for
when there is a choice.

There is no project board. It would be a second copy of the status that can
drift from the labels. Filter issues by label or milestone instead.
