# Releasing

Work lands on `main` all the time. A release is a tag for one state of it, with signed
files. The version and the changelog come from the titles of the merged pull requests.

There are two ways to make one. **Use [a branch of its own](#a-release-on-a-branch-of-its-own)**, which lets others go on
merging while the release is tried. The older way [on `main`](#a-release-on-main) stays until one release was made the
new way ([#1255](https://github.com/aruizrab/rusty-core/issues/1255)), in case that does not work. The scripts refuse to
mix them: while a release branch exists, `main` makes no release and no candidate.

| | Who decides | How |
|---|---|---|
| Official release of `0.x`, such as `v0.3.0` | The maintainer, or an agent under [these conditions](../GOVERNANCE.md#merging) | Merges the release pull request |
| `v1.0.0` and later official ones | Only the maintainer | Merges the release pull request |
| Release candidate, such as `v0.3.0-rc.1` | The maintainer, or an agent when something is worth testing | Starts a workflow |

An agent that prepares a release writes that on [issue #938](https://github.com/aruizrab/rusty-core/issues/938), and again
when it is published, so that no second one begins. Where this page tells others to wait, it writes that at the top of the
issue below a heading that begins with `# STOP`, which `scripts/main-state.sh` shows to whoever wants to merge.

Before 1.0, releases are small and frequent, so that people can soon use what is new. A release is due once
something new is worth using, and at the latest when a new feature has waited two days. It does not wait for other features.

Everything after that runs by itself: tag, build, signatures and publishing. Every step
works in a browser, also on a phone. At the end, new machines of both architectures download, verify and use
the release as its documentation says. If only that fails, the release is out but something in it or in its
documentation is wrong. Another run of
[Published release](https://github.com/aruizrab/rusty-core/actions/workflows/check-published.yml) repeats it.

If only the jobs under "Speed" fail, the static program of the release has become much slower or larger than one
from a plain `cargo build` ([why](performance.md)). The release is out and works. Open an issue for it.
A candidate that fails there cannot become a release by an agent, because it has not
[passed all jobs](../GOVERNANCE.md#merging).

When a new feature has waited on `main` for more than two days, the
[workflow Release due](https://github.com/aruizrab/rusty-core/actions/workflows/release-due.yml) opens an issue that lists what
waits, and closes it once an official release has it.

The tag alone starts nothing. The workflow that creates it starts
[`release.yml`](../.github/workflows/release.yml) on `main`, which first checks that the tagged commit
is a release made from `main`, or from a release branch that has nothing but commits of `main`. Whoever can push could
tag any commit with a `release.yml` of its own, but a
file that it signs fails the [check in the readme](../README.md#download-and-verify), which asks for a run on `main`.

## A release on a branch of its own

The branch is called `release/<version>`, such as `release/0.10.0`. It is cut from `main`, makes one release, and is then
deleted. Only fixes and the introduction come to it after the cut, and each of them lands on `main` first.

### 1. Start it

Open [Start a release](https://github.com/aruizrab/rusty-core/actions/workflows/start-release.yml), tap **Run workflow**, keep the
branch `main`, leave everything else empty, and tap the green button. It

- takes the newest commit of `main` that passed CI, and Security and Cluster if they ran on it;
- works out the version, creates the branch there, and publishes the first [candidate](#release-candidate) after about 10 minutes;
- closes the release pull request of `main`, if one is open.

Choose **without introduction** only for the release right after the
[fix of a vulnerability](../SECURITY.md#how-a-fix-gets-out). With a commit, it starts from that one.

### 2. Write the introduction

A release with a new feature or a breaking change needs one. It says what is new, and what users of the last release have
to change. Compare the last release with the commit where the branch was cut, which
`git merge-base origin/main origin/release/<version>` prints. Write it under `Unreleased` in the
[changelog](../CHANGELOG.md) on `main`, have it reviewed and merged, and [pick it](#3-pick-a-fix-or-the-introduction).
Until the release is back on `main`, nothing else goes under `Unreleased`. What else is worth more than a title goes into
[a file of its own](../changelog/README.md), as always. Files in `changelog/` that were there at the cut belong to this
release: change one only to pick that change too, and do not rename it. Otherwise the release cannot come back to `main`.

### 3. Pick a fix or the introduction

Try the candidate as its users would. If something has to change, it lands on `main` first, with its review. Then bring
exactly that commit to the branch. For `release/0.10.0` and the commit `1a2b3c4` of `main`:

```sh
git fetch origin
git switch --create pick-1a2b3c4 origin/release/0.10.0
git cherry-pick 1a2b3c4
```

Push it, and open a pull request **into `release/0.10.0`**. Its title is the whole one that the commit has on `main`, **also
the number at its end**, such as `fix(smf): release the address (#1301)`. The scripts find the commit by it. In the
description, write `Closes #` with the number of the same issue. It gets all checks and a [review](review.md) like any other, and `pr-policy`
compares it with the commit on `main`. At the merge, GitHub adds a second number. Keep both:
`fix(smf): release the address (#1301) (#1302)`.

After a fix, look whether the introduction is still true.

If the cherry-pick conflicts, [give the branch up](#give-a-branch-up).

After a change of anything but documentation, open [Start a release](https://github.com/aruizrab/rusty-core/actions/workflows/start-release.yml) again
with the version, such as `0.10.0`. That makes the next candidate. Try it again.

### 4. Publish it

CI opens the pull request `chore: release <version>` into the branch once the introduction is there, or at once if the release needs
none. It follows the branch by itself. Who may merge it, and when, is in [GOVERNANCE.md](../GOVERNANCE.md#merging).

1. Open it and tap **Approve workflows to run**. GitHub asks for this because a workflow wrote the pull request.
2. When the checks have passed, tap **Squash and merge**, and keep the title.

An agent first checks it with the scripts of the newest `main`:

```sh
git fetch --tags origin
git rev-parse <head commit>^ origin/release/<version>            # Have to be the same.
scripts/check-release-branch.sh <version> origin/release/<version>
scripts/check-prepared.sh <head commit>
```

Then it approves each waiting run with `POST .../actions/runs/<id>/approve`, and merges with the head commit pinned.

CI runs once more on the branch, then the release is tagged, built and published. That takes about half an hour.

### 5. Bring it back to `main`

Right after publishing, a workflow opens the pull request `chore: bring <version> back to main`. It has the version, the
section of the changelog and the [skill](ai-agents.md), and nothing else. No other release can start before it has landed.

**Other pull requests wait for this one**, because every merge to `main` makes it again. That is one run of its checks. An
agent writes the stop at the top of [#938](https://github.com/aruizrab/rusty-core/issues/938), and takes it away afterwards. Then
approve and merge it as in step 4. The agent looks whether the parent of its commit is the newest `main`, and runs
`scripts/check-brought-back.sh <head commit>`.

After that, CI on `main` deletes the branch. The tag keeps its commits.

Nobody reviews the two pull requests of steps 4 and 5. The check `pr-policy` makes their commits again with our scripts, and
fails if there is any difference. If a person or an agent pushes to one, another workflow, which the pull request cannot
change, closes it. So do not edit them, and do not tap **Update branch**.

### Give a branch up

This is normal, and nothing is lost. Do it if a pick conflicts, if it changes the version, or if the fix of a vulnerability has
to get out, which cannot be picked. It is too late once the release pull request is merged: then see
[below](#if-something-goes-wrong).

1. Close the release pull request `chore: release <version>`, if it is open.
2. Delete the branch `release/<version>` under [Branches](https://github.com/aruizrab/rusty-core/branches), or with
   `git push origin --delete release/<version>`.
3. Delete `automation/release-<version>` too, if it is there. If the next try has another version, nothing else does that.
4. Start again with step 1. It takes the newest `main`, so compare the introduction with what landed since. The numbers of
   the candidates go on.

## Release candidate

On a branch of its own, [Start a release](https://github.com/aruizrab/rusty-core/actions/workflows/start-release.yml) makes the candidates.
For the release on `main`, or to try the newest `main` while no release is being made, there is another workflow.

Open [Start a release candidate](https://github.com/aruizrab/rusty-core/actions/workflows/start-candidate.yml),
tap **Run workflow**, keep the branch `main`, and tap the green button. After about
10 minutes the pre-release is under [Releases](https://github.com/aruizrab/rusty-core/releases).

It has the newest commit of `main`, whose CI must have passed. `scripts/main-state.sh` says whether
`main` passes. The workflow finds the version and the number. If the candidate has a bug, fix it on `main` and start the next one.

The tag names a commit beside `main` that changes only the version, the changelog and the
[skill for AI agents](ai-agents.md), which is made from the documentation. So
the program knows its version, and `main` keeps the changelog for the official release.

## Official release

[GOVERNANCE.md](../GOVERNANCE.md#merging) says who may publish one and when. It begins with a
[candidate](#release-candidate), which whoever releases uses as its users would. Only the maintainer can leave that out, for
example to get the fix of a vulnerability out sooner. Make it on
[a branch of its own](#a-release-on-a-branch-of-its-own).

## A release on `main`

The older way. All other merges wait from the candidate until the release is published.

After each merge, once CI has passed on `main`, the workflow updates the
[release pull request](https://github.com/aruizrab/rusty-core/pulls?q=is%3Aopen+head%3Aautomation%2Frelease).
It holds the next version, its changelog and the [skill](ai-agents.md) for it. The readme, the
quick start, [container.md](container.md), the [job for Kubernetes](clusters.md#kubernetes) and the landing page get the
version too, so that `main` always shows how to try the newest release and links to the quick start that fits it.
From the merge until the release is published, the quick start, container.md and the job name a version that is not
there yet, so their commands fail. The command in the readme asks the [install script](install.md) for the newest release, so it goes
on installing the one before.

1. Open it and tap **Approve workflows to run**. GitHub asks for this because a workflow
   wrote the pull request.
2. When the checks have passed, after about 10 minutes, tap **Squash and merge**. Other
   pull requests wait from step 1 until the release is published: a merge to `main` before yours makes this
   pull request again, and you would start over. During the
   [trial](../GOVERNANCE.md#trial-landing-without-being-up-to-date) GitHub does not refuse a pull request that is behind `main`,
   so look first that nothing landed after it was made. Otherwise it usually publishes nothing and has to be
   [taken back](#if-something-goes-wrong). After yours, the checks of a later merge could finish before those of the release
   and fail, because its tag is not there yet. Once it is, the builds of the release still need the machines.

An agent prepares the introduction of the release, under `Unreleased` in the [changelog](../CHANGELOG.md), and has it
reviewed and merged before it asks anybody to stop merging. It says what is new and what users of the last release have to
change. After that review, a pull request with a breaking change lands only after the release, or the introduction is
corrected and reviewed again before the stop. So right before the stop, look at the titles with a `!` and
the new files in `changelog/` that landed since that review. For the release right after the
[fix of a vulnerability](../SECURITY.md#how-a-fix-gets-out), the entry that comes with the fix is enough.

Then it writes on [issue #938](https://github.com/aruizrab/rusty-core/issues/938) that it makes a release, so that
others stop merging, and there again when the release is published. On the newest `main`, it fetches the pull request, looks
whether its parent is that commit, and runs `scripts/check-prepared.sh <head commit>`. The script fails if anything in it is not from our scripts, for example in the workflows
that the approval would start. Then it does the same as above with the API: `POST .../actions/runs/<id>/approve` for each
waiting run, and a squash merge with that head commit pinned.

CI then runs once more on `main`, and the release is published about a quarter of an hour after
the merge. The pull request is not reviewed: the check `pr-policy` makes its commit
again with the scripts of `main`, and fails if there is any difference. If a person or
an agent pushes to its branch, another workflow, which the pull request cannot change, closes
it. So do not edit it, and do not tap **Update branch**. The next merge to `main` updates it
or opens a new one.

## Version and changelog

| Since the last release | Before 1.0 | After 1.0 |
|---|---|---|
| A breaking change (`!`) | 0.2.0 to 0.3.0 | 1.2.0 to 2.0.0 |
| `feat` | 0.2.0 to 0.3.0 | 1.2.0 to 1.3.0 |
| `fix`, `perf`, `revert` or `build` | 0.2.0 to 0.2.1 | 1.2.0 to 1.2.1 |
| Only other types | No release | No release |

- **More than a title:** write it into a new file in [`changelog/`](../changelog/README.md),
  for example what users have to change, or the advisory of a fixed vulnerability. It
  comes first in the next release, after any text that is still under `Unreleased` in the
  [changelog](../CHANGELOG.md). Preparing the release removes the files.
- **A merge from the private fork of an advisory:** GitHub gives it the title `Merge commit from fork`. It counts as a
  `fix`, so [a release comes after it](../SECURITY.md#how-a-fix-gets-out). If the fix breaks something for users, it
  also has to choose the version itself, as the next point says, because that title cannot say so.
- **Another version:** set a higher one in `Cargo.toml` and both lock files, such as `1.0.0-dev`.
  The maintainer decides on 1.0.

## If something goes wrong

- **The build fails by chance:** open the run and tap **Re-run failed jobs**. Nothing is
  published before all files are signed and uploaded.
- **The code of a candidate has to change:** fix `main` and start the next one. On a release branch, [pick the
  fix](#3-pick-a-fix-or-the-introduction) first.
- **Start a release stops halfway:** if it has created the branch, run it again with the version. Otherwise run it as before.
  It does only what is missing. If you had chosen **without introduction**, choose that again.
- **The last job of CI on a release branch stops halfway:** re-run it.
- **The release branch is refused because of a commit:** it has something that is not exactly a commit of `main`, or has another
  title. [Give it up](#give-a-branch-up).
- **Somebody pushed to one of the pull requests of our workflows, so it was closed:** for the one into a release branch, run
  **Start a release** with the version, and with **without introduction** if the release was started like that. For one into
  `main`, re-run the last job of the newest CI run on `main`.
- **The pull request that brings a release back cannot be made:** the run says which file of `main` is in the way, because
  somebody changed text that the release was made from. Put that text back on `main`, and what is new into another file in `changelog/`.
- **A release branch is gone before its release is back on `main`:** create it again at the tag, because the checks look at it:
  `git push origin 'v<version>^{commit}:refs/heads/release/<version>'`.
- **`main` has a version without a tag while a release branch exists:** somebody merged the release pull request of `main`
  although it was closed. Revert that commit, in a pull request whose title begins with `chore:`, because a `revert:` would
  be news for the next release.
- **The release on a branch cannot be published, because its CI or its build cannot pass:** the maintainer deletes its draft
  under [Releases](https://github.com/aruizrab/rusty-core/releases) and its tag under
  [Tags](https://github.com/aruizrab/rusty-core/tags), if they exist. While the tag is there, no other release can start. Then
  [give the branch up](#give-a-branch-up), and repair it on `main`.
- **The merge made no release:** open the CI run of the merged commit and re-run it.
- **A release on `main` cannot be published, because its CI or its build cannot pass:** the release was never
  published, so take it back. The maintainer deletes its draft under
  [Releases](https://github.com/aruizrab/rusty-core/releases) and its tag under
  [Tags](https://github.com/aruizrab/rusty-core/tags), if they exist. Then the pull request with the fix
  also reverts the release commit, with `git revert --no-commit`. The next release pull
  request has the version and everything in it again. If the tag stayed, the next version
  would leave out what was in this one.
- **Only the image is missing:** open the run and tap **Re-run failed jobs**, which uploads the image that was built
  before. GitHub keeps that for 7 days. The release itself is complete. If the script that uploads refuses, no
  run can use a corrected one for this version, so the next release has the first image.
- **It is already published:** never replace it. Merge the fix and make the next release. If the
  old one is harmful, say so at the top of its notes.

Do not use **Draft a new release** on GitHub. It makes a release without our files.

## Settings

The maintainer sets these once under
[Settings](https://github.com/aruizrab/rusty-core/settings):

- **Actions**, **General**, **Workflow permissions**: select **Allow GitHub Actions to create and
  approve pull requests**. Otherwise there is no release pull request.
- **Actions**, **Policies**: import [`policy-release-guard.json`](../.github/policy-release-guard.json).
  Otherwise GitHub blocks the workflow that closes a changed release pull request, because it blocks
  the event `pull_request_target` in public repositories by default.
- **Rules**, **Rulesets**: import [`ruleset-release.json`](../.github/ruleset-release.json), which protects branches
  called `release/*`. The scripts do not rely on it: they check every commit of such a branch.
- **General**, **Pull Requests**, **Allow squash merging**: select **Pull request title** as the default
  commit message, because the title is what we check and what the changelog uses.
- **General**, **Releases**: select **Enable release immutability**. GitHub then refuses
  changes to the files and the tag of a published release.

## What a release has

| File | What it is |
|---|---|
| `rusty-core-<tag>-<target>.tar.gz` | The static Linux binary, our license, those of the crates, Rust's standard library and musl in it, the changelog, scenarios and the [skill for AI agents](ai-agents.md) |
| `rusty-core-<tag>-<target>.cdx.json` | The SBOM of that binary, in CycloneDX |
| `SHA256SUMS` | The checksums of these files |
| `rusty-core-<tag>.sigstore.json` | The signed provenance of all of them, for tools that do not ask GitHub |

The [container image](container.md) `ghcr.io/aruizrab/rusty-core:<tag>` has the programs, licenses and scenarios of
these archives. It is uploaded after the release is published, and gets the same signatures. An official release also
gets the name `latest`.

The provenance says which workflow signed a file, on which branch, and the commit of `main` that the
workflow came from. The release itself can be another commit: its first 12 digits are in
`rusty-core --version`, and the log of the workflow run has all of them. v0.2.0 and its
candidate were signed for their tags instead. Sigstore signs the provenance for the run of the
workflow, so there is no key that we could lose. GitHub keeps it too, together with a signature that ties each SBOM to its archive.

The jobs that run code of our dependencies can neither sign nor write, and the jobs that can do so
never start what was built. That does not protect against a dependency that changes the binary while
it is built: the signature says where a file was built, not that the code is good.
