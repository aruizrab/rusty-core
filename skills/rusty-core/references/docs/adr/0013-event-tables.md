# 13. One table of events, written with the parquet crate

Date: 2026-12-25. Status: accepted.

## Context

Data work should start from tables, in JSONL and Parquet
([#48](https://github.com/aruizrab/rusty-core/issues/48)). Everybody who reads a dataset
depends on the columns, and the bytes of the files are part of the checksum of a run, so both
are costly to change.

## Decision

- **One table for all kinds of events**, with one row for each. Its order is the order of the
  run, and a cause is always an earlier row of the same table. Columns are for what most
  questions filter by.
- **The rest is in `octets` or `data`.** What has an encoding is stored as it was sent. What
  has none, such as calls between functions, is JSON made from the types of the program. A
  new report or message needs no change here, but renaming a type changes the dataset.
- **Content is stored once**, where a message is sent or a timer is set. Every arrival would
  otherwise double the size.
- **Labels come from causes** ([#47](https://github.com/aruizrab/rusty-core/issues/47)). A row names
  the last fault or misbehavior behind it, and this one can name another. Nothing is guessed from
  how an event looks, so what has no trail of causes has no label. One number for each row is
  enough for that, and the recorder only remembers events that can still cause others.
  A limit or a rate that a fault changed is [the one exception](0022-limits-and-congestion.md#labels).
- **Every recorded run has its events.** A run without them has no complete record, and later
  features build on them. Until 2026-12-27 they were always in both formats. Since then a scenario
  chooses Parquet, JSONL or both, and gets Parquet if it does not say
  ([#453](https://github.com/aruizrab/rusty-core/issues/453)), because with much traffic JSONL takes
  most of the disk and the time. What reads a dataset has to cope with either.
- **The [`parquet`](https://crates.io/crates/parquet) crate writes the file**, without its
  Arrow part, at one exact version. An update changes every checksum, so it is a decision of
  its own and the manifest names the version. It writes groups of rows of limited size, which
  limits the memory.
- **DuckDB checks the files in CI**, because it is not ours and reads both formats.

## Rejected

- **One table for each kind of event.** Following a cause would need a search in all of them.
- **A column for each field of each message.** Hundreds of columns, almost all empty, that
  change with each new message.
- **Writing Parquet ourselves.** It avoids about 20 small dependencies, but mistakes in the
  format would only show in other people's tools.
- **Arrow record batches.** More dependencies, for a conversion that nothing here needs.

## Consequences

- Recording a run costs more than before, also when a scenario captures nothing.
  [Speed and memory](../performance.md) has the numbers. JSONL takes 14 times the space of
  Parquet.
- In the browser build, `parquet` compiles in a random number for its hash tables. It does not
  reach the files, which CI compares between native and wasm.
- That build needs a crate under CC0-1.0, which the next section is about.

## The license of tiny-keccak

`parquet` needs `ahash`, which on wasm needs the macro `const-random`, which needs
[`tiny-keccak`](https://crates.io/crates/tiny-keccak). We found no release of `parquet` from
50.0.0 to 60.2.0 without it, except withdrawn ones. Its license, CC0-1.0, was not on our list.

CC0 gives up the copyright, so anybody may use, change and pass on the code. But it
[does not affect patents](https://wiki.creativecommons.org/CC0_FAQ): the author could hold one
on what the code does. For that reason Fedora
[stopped accepting it for code](https://www.bleepingcomputer.com/news/security/fedora-ditches-cc0-no-rights-reserved-software-over-patent-concerns/)
in 2022, and the Open Source Initiative has not approved it.

We consider the risk here close to zero:

- The crate is a small implementation of a published hash function, and the macro uses it only
  to draw a number while the browser build compiles.
- Nothing of it is in what that build makes, and the native build does not use it at all.
- MIT, which we accept, does not mention patents either.

The maintainer allowed it on 2026-12-25 for this crate only, and on 2026-12-27 for every library
([governance](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/GOVERNANCE.md#merging)). As it covers no patents, prefer another library if
there is one as good.
