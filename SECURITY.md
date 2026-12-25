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

## Supported versions

A major version gets security fixes until the next major version is released, and all of
`0.x` until `1.0`. After that it gets none.

Fixes come only as a new release, never as a patch to an older one. While 1.x is
supported and 1.4 is its newest release, a fix for 1.2 is in the release after 1.4, so
update to that one. Before 1.0, that update can contain breaking changes.

There are no releases yet, so for now fixes are on `main`.
