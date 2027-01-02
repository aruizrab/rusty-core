# Independent review

AI agents write most of the code here, so no pull request merges on its
author's word. Each one is reviewed by an agent that did not do the work and has not
seen how it was done.

## Rules

1. **Every pull request is reviewed**, once its checks pass, it was
   [tried](trying.md) if it has to be, and it is out of draft. The pull requests that [make a release](releasing.md#4-publish-it) and
   [bring it back to `main`](releasing.md#5-bring-it-back-to-main) are the exception: a
   script writes them, a check compares them with what the script makes, and
   they bring nothing that was not reviewed when it landed. [GOVERNANCE.md](../GOVERNANCE.md#merging) says who may merge them.
   A commit that is [picked into a release branch](releasing.md#3-pick-a-fix-or-the-introduction) is reviewed again, for
   whether it is complete there without the rest of `main`.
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
- **Look for the bugs yourself that a reviewer would find.** If the change alters what phones, gNBs or the core do, run
  [`random-scenarios.py`](working.md#where-the-bugs-were) with numbers that CI does not use, also after each fix. About half of
  what later reviews found had been there since the first one, and most of the rest was in a fix
  ([#1279](https://github.com/aruizrab/rusty-core/issues/1279)).
- **Take out each new check, limit or special case, one at a time**, and see a test fail. If none does, one is missing.
- **Search the documentation for what is no longer true**: the user guides, the threat model, the changelog and the
  description of the pull request.
- **After a second blocking finding of the same kind, stop fixing one case at a time.** Write down every case, such as
  each message that can arrive in each state, and check them all before the next review.
- **Once three reviews have blocked because of what the program does, stop patching it.** From there on, the next finding
  is often in the fix of the last one ([#1117](https://github.com/aruizrab/rusty-core/pull/1117) took 13 reviews). A new
  agent, which has not worked on the change, reads the issue and all findings. It writes on the pull request what has to
  hold in every case, and then makes that part simpler or builds it anew. If only some of the change is affected, the rest
  can land first. Mistakes in a text and missing tests do not count.
- **See whether anything after the last `Tried:` comment needs [another tester](trying.md#how)**: behavior that is more than a
  fix of what was found, also where your change now works differently together with what came from `main`. Without one, the
  review sends the change back.

## Two reviewers for a large change

One reviewer finds only a part of what is wrong. So if a change has to be [tried](trying.md) and adds more than 800 lines, two
fresh reviewers do its first review at the same time, on the same commit. Start both in the same way, and tell neither of the other.

- Wait for both before you change anything. Then fix the findings of both together.
- The change has passed only if both say `PASS`. If one of them blocks, it needs another review, as always.
- Each later review has one reviewer.

## Starting a reviewer

Start a new general-purpose agent, not a fork of your session, set its model
explicitly, and send it exactly this:

> Review pull request #N of aruizrab/rusty-core. First run
> `gh api "repos/aruizrab/rusty-core/contents/docs/reviewer-prompt.md?ref=main" -H "Accept: application/vnd.github.raw"`
> and follow what it prints.

For a fix in the [private fork of an advisory](../SECURITY.md#how-a-fix-gets-out), put the name of
the fork in place of `aruizrab/rusty-core` in the first sentence, and leave the rest as it is.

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
- **That review is a short one if only texts or tests were wrong.** The reviewer then looks at what changed since the last
  review, and not at the whole change again. The reviewer, not the author, checks that all of this is true:
  - The last review is from the maintainer's account, which agents use, and its text starts with `Independent review:`.
    Anyone can post a review, and GitHub also lists replies on threads as reviews. Neither counts.
  - None of its blocking findings is about what the program does. If two reviewed the same commit, that holds for both.
  - Since the commit on its `Commit:` line, only documentation, comments and tests have changed, besides clean merges from
    `main`.
- **`PASS` covers the commit it names.** Any later commit needs a new review,
  except a clean merge from `main`. Whoever merges the pull request confirms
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
