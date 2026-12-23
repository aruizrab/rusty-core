# Governance

Rusty Core has one maintainer, who makes the final decision on every change.
Decisions that are costly to reverse are discussed in an issue and recorded in
[`docs/adr`](docs/adr).

| Role | Who | Responsibilities | Access |
|---|---|---|---|
| Maintainer | [@aruizrab](https://github.com/aruizrab) | Direction, review, merging, releases, vulnerability response, conduct | Repository admin |
| Contributor | Anyone | Issues, pull requests, review comments | None needed |

## AI agents

Much of this project is written by AI agents that the maintainer directs. They
work through the maintainer's GitHub access and follow the same rules as anyone
else. The maintainer is accountable for what is merged.

## What a single maintainer means

No second person approves changes. An agent with no part in the work
[reviews each one](docs/review.md) instead, which is weaker than a review by
another experienced person. If the maintainer becomes unavailable, nobody else
can merge or release; the license allows anyone to continue in a fork.

## Becoming a maintainer

A contributor with a record of sound changes and reviews can be invited. The
maintainer reviews that record first, grants the least access the role needs,
requires two-factor authentication, and adds the person to the table above.
