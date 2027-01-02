# Security policy

**Rusty Core is pre-alpha. Do not run it in a production network.** The
[threat model](docs/threat-model.md) says what it protects against and what is missing.

## Report a vulnerability

[Report it privately on GitHub](https://github.com/aruizrab/rusty-core/security/advisories/new).
Do not open a public issue. Include the affected commit or version, how to
reproduce the problem, and its impact. Leave out real subscriber data and keys.

You can expect:

- an acknowledgement within 14 days;
- an assessment, and a plan if it is confirmed;
- a fix and a public [advisory](https://github.com/aruizrab/rusty-core/security/advisories)
  within 90 days, on a date agreed with you;
- credit in the advisory, unless you prefer otherwise.

A flaw in a 3GPP specification itself should go to
[GSMA's disclosure program](https://www.gsma.com/solutions-and-impact/technologies/security/gsma-coordinated-vulnerability-disclosure-programme/).
Tell us as well if this implementation is affected.

## How a fix gets out

Until its advisory is published, the fix is made in the
[temporary private fork](https://docs.github.com/en/code-security/security-advisories/working-with-repository-security-advisories/collaborating-in-a-temporary-private-fork-to-resolve-a-repository-security-vulnerability)
of the draft advisory. The maintainer creates it and decides who works there. GitHub lets the reporter push there too, so
agents never build or run what somebody else pushed. They write the fix themselves.

No checks run in it, and the rules that protect `main` do not hold for a merge from it. So before the merge:

- the checks of [CONTRIBUTING.md](CONTRIBUTING.md) pass on your own machine, on the newest `main`;
- a fresh agent reviews the fix as [docs/review.md](docs/review.md) says, but the message to it
  names the fork, and its review stays there;
- the fix has an entry in [`changelog/`](changelog/README.md) that names the advisory, in a file named after it, such as
  `GHSA-xxxx-xxxx-xxxx.md`.

The maintainer merges it. That makes the fix public, so it is best to do it only when there is time for an
[official release](docs/releasing.md#a-release-on-a-branch-of-its-own) right after it, which takes about an hour. Start it
without an introduction, from the commit of the fix. If another release is under way, [give its branch
up](docs/releasing.md#give-a-branch-up) first, because such a fix cannot be picked into it. The advisory is published with the release.

## Supported versions

A major version gets security fixes until the next major version is released, and all of
`0.x` until `1.0`. After that it gets none.

Fixes come only as a new release, never as a patch to an older one. While 1.x is
supported and 1.4 is its newest release, a fix for 1.2 is in the release after 1.4, so
update to that one. Before 1.0, that update can contain breaking changes.
