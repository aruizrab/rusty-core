# How work is tracked

The repository shows the real state of development. If something is not in an
issue, it is not planned. If an issue's status is wrong, that is a bug in the
process: fix it on the spot.

## Issues

Every change starts from an issue, except Dependabot updates. Search for an
existing one first. An issue has:

| | Labels | Rule |
|---|---|---|
| Type | `type:epic` `type:feature` `type:bug` `type:spike` `type:design` `type:test` `type:docs` `type:chore` | exactly one |
| Status | `status:triage` `status:ready` `status:in-progress` `status:blocked` `status:in-review` | exactly one while open, none when closed |
| Priority | `priority:critical` `priority:high` `priority:medium` `priority:low` | exactly one after triage |
| Area | `area:*` | one or more after triage |
| Milestone | | set once the work is committed to |

An epic groups its work as GitHub sub-issues. Dependencies between issues use
GitHub's "blocked by" relation. Labels are defined in
[`.github/labels.json`](../.github/labels.json); change them there.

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

A milestone is a version that does something demonstrable, and its description
says what. It closes when all its issues are closed. Move unfinished issues out
explicitly, with a comment, rather than letting a milestone linger.

There is no project board. It would be a second copy of the status that can
drift from the labels. Filter issues by label or milestone instead.
