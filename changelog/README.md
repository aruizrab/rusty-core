# Entries for the next release

If users need to know more about a change than the title of its pull request says, add a file here, such as
`825.md` with the number of its issue. A file of its own cannot conflict with those of others.

```markdown
- `batch` has the new option [`--part`](docs/scenarios.md#several-machines), which splits the runs over
  several machines.
```

- Write a list. Lines that belong to the entry above them start with two spaces.
- Write links as in [CHANGELOG.md](../CHANGELOG.md), so without `../`. They do not work here, but in the changelog.
- To change an entry that is not released yet, edit its file, or its text under `Unreleased` in the changelog. While
  a branch `release/<version>` exists, first read [what may change](../docs/releasing.md#1-write-the-introduction).

[Preparing a release](../docs/releasing.md#version-and-changelog) moves the files into the changelog, sorted by name.
