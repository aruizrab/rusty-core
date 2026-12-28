# Independent review

AI agents write most of the code here, so no pull request merges on its
author's word. Each one is reviewed by an agent that did not do the work and has not
seen how it was done.

## Rules

1. **Every pull request is reviewed**, once its checks pass, it was
   [tried](trying.md) if it has to be, and it is out of draft. The [release pull request](releasing.md#official-release) is the exception: a
   script writes it, a check compares it with what the script makes, and only the
   maintainer merges it.
2. **The reviewer starts fresh.** It is a new agent that has not seen the
   author's conversation. It may inherit general project background from the tool
   that starts it, such as project notes and this repository's agent
   instructions. It does not rely on that, and reports what it was given.
   Neither the author, a copy of the author's session, nor an agent coordinating
   the project can be the reviewer.
3. **The reviewer runs on Claude Opus 5.6**, also when that model wrote the change.
   If it is not available, use Claude Fable 5.2. The maintainer chose this order on
   2026-12-27, because they judge Opus 5.6 to be the most capable and it uses less of the
   limit. What it costs is [below](#what-this-does-not-give).
4. **The reviewer gets a pull request number and nothing else.** Its
   instructions are [reviewer-prompt.md](reviewer-prompt.md) as it stands on
   `main`. The author must not add context, hints or a summary. Context a
   reviewer needs belongs in the issue, the pull request or the code.
5. **The reviewer posts its own review** on the pull request, unedited by the
   author.

Whoever falls back to Fable 5.2 says why on the pull request. If neither model is
available, the review waits. A review names the model it ran on
and that of the author, so everybody can see when they are the same.

## Before you ask for one

Each round costs a reviewer and another wait, and many rounds find what the author could have seen. So first:

- **Wait for green checks.** A review of a red commit has to be repeated.
- **Take out each new check, limit or special case, one at a time**, and see a test fail. If none does, one is missing.
- **Search the documentation for what is no longer true**: the user guides, the threat model, the changelog and the
  description of the pull request.
- **After a second blocking finding of the same kind, stop fixing one case at a time.** Write down every case, such as
  each message that can arrive in each state, and check them all before the next review.

## Starting a reviewer

Start a new general-purpose agent, not a fork of your session, set its model
explicitly, and send it exactly this:

> Review pull request #N of aruizrab/rusty-core. First run
> `gh api "repos/aruizrab/rusty-core/contents/docs/reviewer-prompt.md?ref=main" -H "Accept: application/vnd.github.raw"`
> and follow what it prints.

With Claude Code this is the Agent tool with `subagent_type: general-purpose`
and `model` set. This file is the instruction to use it. Start it from a
checkout of `main` or from outside the repository, because the tool may load
`AGENTS.md` from the current directory, and the pull request must not supply it.

## The record

The review is a GitHub pull request review with inline comments. Its text starts
with these lines:

```text
Independent review: PASS | CHANGES NEEDED
Commit: <full SHA that was reviewed>
Reviewer model: <model>
Author model: <from the commit trailers, or "human">
```

It is posted as a comment, not as a GitHub approval: agents share the
maintainer's account, and GitHub does not let an account approve its own pull
request.

## After the review

- **Fix or answer every finding** on its thread. The author may close a
  non-blocking finding with a reason. Only a reviewer or the maintainer can
  withdraw a blocking one.
- **`CHANGES NEEDED` needs another review** after the fixes, by another fresh
  reviewer.
- **`PASS` covers the commit it names.** Any later commit needs a new review,
  except a merge from `main` that is clean or [had a conflict only in the
  changelog](#a-conflict-in-the-changelog). Whoever merges the pull request confirms
  that the merge commit adds nothing of its own. Its parents must be the
  reviewed commit and a commit on `main`, and the last two commands must print
  the same tree:

  ```sh
  git fetch origin
  git rev-parse "MERGE_SHA^1" "MERGE_SHA^2" # REVIEWED_SHA, then MAIN_PARENT_SHA
  git merge-base --is-ancestor MAIN_PARENT_SHA origin/main && echo "on main"
  git merge-tree --write-tree REVIEWED_SHA MAIN_PARENT_SHA
  git rev-parse "MERGE_SHA^{tree}"
  ```

  After several merges from `main`, check each one in order, with the merge
  before it in place of the reviewed commit.
- **Repeat until a review passes.** There is no limit on the number of reviews.
  An author who disagrees with a blocking finding explains why on its thread, and
  the next reviewer confirms or withdraws it. The maintainer is not asked to
  settle disagreements over findings.

### A conflict in the changelog

A `PASS` stays valid if `CHANGELOG.md` was the only file with a conflict when `main` was
merged in. The maintainer decided this on 2026-12-28. A wrong line there could slip through, but a new review
for each such conflict cost 30 to 45 minutes. The checks still have to pass on the new commit, and a
conflict in any other file still needs a new review.

The last two commands above then print different trees. Use these instead:

```sh
git merge-tree --write-tree --name-only --no-messages REVIEWED_SHA MAIN_PARENT_SHA # A tree, then the files with conflicts
git diff --name-only TREE MERGE_SHA
git diff MAIN_PARENT_SHA MERGE_SHA -- CHANGELOG.md
```

The first must name only `CHANGELOG.md` below the tree, and the second must print only that file. The third
must show only what the reviewed commit adds or changes in the changelog. Every other line of `main` is still
there, and no mark of the conflict is left.

## What this does not give

**A reviewer on the author's model may share its blind spots**: what the author did not
see, the reviewer may miss for the same reason. That is the usual case for the core,
security and design, which matter most. A fresh start removes what the author believed,
but not what the model tends to overlook, and another model of the same vendor would help only in part. The [tester](trying.md), who
uses the program without reading the code, and the checks in CI are there for that too.

All agents use one GitHub account, so the record rests on agents following these rules;
GitHub cannot verify it. It does not count as the human review that OSPS Baseline level 3
asks for. Tests against the 3GPP specifications and against other implementations remain
the main evidence that the code works.
