# Releasing

A release is a tag on `main` with signed files. Only the maintainer decides to
make one, and only the maintainer publishes it. An agent prepares the pull request,
and starts or publishes nothing that the maintainer did not ask for by its version.

## Steps

Every step works in a browser, also on a phone.

1. **Prepare.** A pull request sets the version in `Cargo.toml` and in both lock files
   (`cargo check`, also in `fuzz`), and moves the entries under
   `Unreleased` in the changelog to `## [0.2.0] - 2027-01-31`, with the day of the
   release. The section becomes the release notes. It names what changed for users and
   each fixed vulnerability. Merge it, and wait until CI has passed on `main`.
2. **Start.** Open
   [Start a release](https://github.com/aruizrab/rusty-core/actions/workflows/start-release.yml),
   tap **Run workflow**, keep the branch `main`, type the tag, such as `v0.2.0`, and
   tap the green button. It checks the version, the changelog and CI, and creates the
   tag. The [Release](https://github.com/aruizrab/rusty-core/actions/workflows/release.yml)
   workflow then builds and signs the files, and leaves a draft. Pushing the tag with
   git does the same.
3. **Look.** Open the draft under
   [Releases](https://github.com/aruizrab/rusty-core/releases). Only people with write
   access see it. Read the notes, and [verify a file](../README.md#download-and-verify).
4. **Publish.** Tap the pencil on the draft, then **Publish release**.
5. **Go on.** A pull request sets the next version with `-dev`, such as `0.3.0-dev`,
   so that builds from `main` do not look like the release.

Do not use **Draft a new release** on GitHub. It makes a release without our files.

## If something goes wrong

- **A check fails:** nothing was tagged. Fix it on `main` and start again.
- **The build fails by chance:** open the run and tap **Re-run failed jobs**. A new
  draft replaces the old one.
- **The code has to change before publishing:** delete the draft, then the tag under
  [Tags](https://github.com/aruizrab/rusty-core/tags). Fix `main` and start again.
- **It is already published:** never replace it. Release a new patch version. If the
  old one is harmful, say so at the top of its notes.

## Before the first release

Under [Settings](https://github.com/aruizrab/rusty-core/settings), in the section
**Releases**, select **Enable release immutability**. GitHub then refuses changes to the
files and the tag of a published release. It does not apply to releases that were
published before.

Signing and drafting have never run, because they need a tag. Try them first with a
release candidate, such as `v0.2.0-rc.1`: follow the steps up to the draft, verify a file,
then delete the draft and the tag. The signatures stay in the public log of Sigstore.
Afterwards a pull request moves the entries of the candidate back under `Unreleased` and
sets the version to `0.2.0-dev`, so that `v0.2.0` gets the complete section.

## What a release has

| File | What it is |
|---|---|
| `rusty-core-<tag>-<target>.tar.gz` | The static Linux binary, our license, those of the crates, Rust's standard library and musl in it, the changelog and scenarios |
| `rusty-core-<tag>-<target>.cdx.json` | The SBOM of that binary, in CycloneDX |
| `SHA256SUMS` | The checksums of these files |
| `rusty-core-<tag>.sigstore.json` | The signed provenance of all of them, for tools that do not ask GitHub |

The provenance says which workflow, commit and tag a file was built from. Sigstore signs
it for the run of the workflow, so there is no key that we could lose. GitHub keeps it
too, together with a signature that ties each SBOM to its archive.

The jobs that run code of our dependencies can neither sign nor write. That does not
protect against a dependency that changes the binary while it is built:
the signature says where a file was built, not that the code is good.
