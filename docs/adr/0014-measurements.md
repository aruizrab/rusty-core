# 14. Measurements computed by the recorder, and a file for Prometheus

Date: 2026-12-25. Status: accepted.

## Context

Every run should have measurements with the names of TS 28.552, in the dataset and for Prometheus
([#49](https://github.com/aruizrab/rusty-core/issues/49)). Their definitions have to be right, their
rows are part of the checksum of a run, and a run of 100,000 phones has
[little time and memory left](../performance.md).

## Decision

- **The recorder computes them from events.** A node reports what happened to it, and knows
  neither intervals nor names of measurements. Another interval or a new measurement does not change
  what a node does. The AMF got three reports for this, because its messages do not say what it
  makes of a request.
- **They are rows of the event table**, of the kind `measured`, at the end of their interval. So a
  measurement leads to the event that caused it like any other row. It has no `id`, because the
  numbers belong to the run and must not depend on who watches it.
- **The name is the one of the document, without the part for a slice.** That is in `data`, where a
  query can filter by it.
- **Numbers of phones and sessions are weighted by time.** The document takes samples "at a
  pre-defined interval" and does not say which. Without samples, there is nothing to choose or to
  miss.
- **Zeros are written**, so that nobody has to guess whether a row is missing. A time without
  anything to time has no value, and so no row.
- **Prometheus gets a file in the OpenMetrics format** with the virtual time of each value. A simulated
  minute takes less than a second, so a server that asks every few seconds would miss nearly all of it.
  Prometheus can import such a file with its own tool, which CI does. A core that runs in real
  time will need a page to ask as well.
- **Names for Prometheus are built as in Open5GS**, a core that many people know. It has some of the
  same measurements, so what is made for those works here with little change.

## Rejected

- **Nodes that count for themselves.** Each would need the interval and state for it, and a restart
  would lose the counts.
- **A table of its own.** It would be simpler to read, but a cause would lead into another file.
- **Queries over the finished table.** Everybody would have to repeat the definitions, and get them
  right.
- **The names of the document in Prometheus.** Only newer versions accept dots in a name, and only
  in quotes.

## Consequences

- The column `id` can be empty, so the version of the tables is now 3.
- The recorder remembers each open session. With an interval of 1 ms, a run of an hour has tens of
  millions of rows, so shorter ones are refused.
- Handover, paging and quality of service have more measurements in the document. They come with
  those features.
