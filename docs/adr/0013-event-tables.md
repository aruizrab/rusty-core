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
- **Every recorded run has the tables.** A run without them has no complete record of its
  events, and later features build on them.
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
- In the browser build, `parquet` compiles in a random number for its hash tables. It does not
  reach the files, which CI compares between native and wasm.
- That build uses a macro with a crate under CC0-1.0, for which `deny.toml` has an exception.
