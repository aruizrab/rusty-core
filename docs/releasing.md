# Releasing

Work lands on `main` all the time. A release is a tag for one state of it, with signed
files. The version and the changelog come from the titles of the merged pull requests.

| | Who decides | How |
|---|---|---|
| Official release of `0.x`, such as `v0.3.0` | The maintainer, or an agent under [these conditions](../GOVERNANCE.md#merging) | Merges the release pull request |
| `v1.0.0` and later official ones | Only the maintainer | Merges the release pull request |
| Release candidate, such as `v0.3.0-rc.1` | The maintainer, or an agent when something is worth testing | Starts a workflow |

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
is a release made from `main`. Whoever can push could tag any commit with a `release.yml` of its own, but a
file that it signs fails the [check in the readme](../README.md#download-and-verify), which asks for a run on `main`.

## Release candidate

Open [Start a release candidate](https://github.com/aruizrab/rusty-core/actions/workflows/start-candidate.yml),
tap **Run workflow**, keep the branch `main`, and tap the green button. After about
10 minutes the pre-release is under [Releases](https://github.com/aruizrab/rusty-core/releases).

It has the newest commit of `main`, whose CI must have passed. `scripts/main-state.sh` says whether
`main` passes. The workflow finds the version and the number. If the candidate has a bug, fix it on `main` and start the next one.

The tag names a commit beside `main` that changes only the version, the changelog and the
[skill for AI agents](ai-agents.md), which is made from the documentation. So
the program knows its version, and `main` keeps the changelog for the official release.

## Official release

After each merge, once CI has passed on `main`, the workflow updates the
[release pull request](https://github.com/aruizrab/rusty-core/pulls?q=is%3Aopen+head%3Aautomation%2Frelease).
It holds the next version, its changelog and the [skill](ai-agents.md) for it. The readme, the
quick start, [container.md](container.md), the [job for Kubernetes](clusters.md#kubernetes) and the landing page get the
version too, so that `main` always shows how to try the newest release and links to the quick start that fits it.
From the merge until the release is published, the quick start, container.md and the job name a version that is not
there yet, so their commands fail. The command in the readme asks the [install script](install.md) for the newest release, so it goes
on installing the one before.

Start with a [release candidate](#release-candidate), and use it as its users would. Only the maintainer can leave that out,
for example to get the fix of a vulnerability out sooner. [GOVERNANCE.md](../GOVERNANCE.md#merging) says what else an
agent has to do.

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
- **The code of a candidate has to change:** fix `main` and start the next one.
- **The merge made no release:** open the CI run of the merged commit and re-run it.
- **CI of the merged commit cannot pass, or its release workflow cannot:** the release was never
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
  called `release/*`. No release uses one yet ([#1255](https://github.com/aruizrab/rusty-core/issues/1255)).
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
