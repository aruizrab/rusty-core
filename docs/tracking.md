# How work is tracked

The repository shows the real state of development. If something is not in an
issue, it is not planned. If an issue's status is wrong, that is a bug in the
process: fix it on the spot.

## Issues

Every change starts from an issue, except Dependabot updates. Search for an
existing one first. An issue has:

| | Labels | Rule |
|---|---|---|
| Type | `type:feature` `type:bug` `type:spike` `type:design` `type:test` `type:docs` `type:chore` | exactly one |
| Status | `status:triage` `status:ready` `status:in-progress` `status:blocked` `status:in-review` | exactly one while open, none when closed |
| Priority | `priority:critical` `priority:high` `priority:medium` `priority:low` | exactly one after triage |
| Area | `area:*` | one or more after triage |
| Milestone | | only when [the goal needs the issue](#what-belongs-to-a-goal). An issue without one can be taken at any time |
| `later` | `later` | a gap found on the way that no goal needs, such as missing 3GPP behavior. Never together with a milestone |

Dependencies between issues use GitHub's "blocked by" relation. Labels are defined in
[`.github/labels.json`](../.github/labels.json); change them there.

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
- A gap found on the way that no goal needs gets the label `later` and no milestone. It stays open. The
  [later list](https://github.com/aruizrab/rusty-core/issues?q=is%3Aissue+is%3Aopen+label%3Alater) shows them all.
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
never holds an issue back. Only an open issue in its "blocked by" list
does. Add such a link only if the work really cannot start without the other.
[goals.md](goals.md#milestones) lists them in the order that we prefer, for when
there is a choice.

There is no project board. It would be a second copy of the status that can
drift from the labels. Filter issues by label or milestone instead.
