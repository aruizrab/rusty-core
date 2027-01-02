# 14. Measurements as events of a run, and a file for Prometheus

Date: 2026-12-25. Status: accepted.

## Context

Every run should have measurements with the names of TS 28.552, in the dataset and for Prometheus
([#49](https://github.com/aruizrab/rusty-core/issues/49)). [The goals](https://github.com/aruizrab/rusty-core/blob/v0.10.0-rc.1/docs/goals.md) want them as events
with causes, for the dataset and for whoever is watching. Their definitions have to be right, they are
part of the checksum of a run, and a run of 100,000 phones has
[little time and memory left](../performance.md).

## Decision

- **They are events of the run**, at the end of each interval, with a number and a cause like any
  other. So the recorder, a console or an agent all see the same, and a measurement leads to the
  event behind it.
- **They are computed from events, by what stands between the nodes.** That is the hook that also
  makes faults happen. It sees each event, also when nobody watches, and is saved with the run. So
  watching does not change the numbers of events, and a restored run goes on measuring.
- **A node knows neither intervals nor names of measurements.** It reports what happened to it.
  Another interval or a new measurement does not change what it does. The AMF got three reports for
  this, because its messages do not say what it makes of a request.
- **In the event table they have a kind of their own**, `measured`. They are not what a node says,
  and most queries want either them or the rest. The name is the one of the document, without the
  part for a slice. That is in `data`, where a query can filter by it.
- **What happens at the end of an interval belongs to it.** Then a value is about everything that
  came before it, and nothing after it, and the last interval needs no exception.
- **Numbers of phones and sessions are weighted by time.** The document takes samples "at a
  pre-defined interval" and does not say which. Without samples, there is nothing to choose or to
  miss.
- **Zeros are written**, so that nobody has to guess whether a row is missing. A time without
  anything to time has no value, and so no row. Failures by cause, handovers, and what a gNB refuses or loses begin
  with the first one, because rows of zeros for every gNB cost too much (#1164).
- **Prometheus gets a file in the OpenMetrics format** with the virtual time of each value. A simulated
  minute takes less than a second, so a server that asks every few seconds would miss nearly all of it.
  Prometheus can import such a file with its own tool, which CI does. A core that runs in real
  time also has a page to ask, with the values of the last interval
  ([#310](https://github.com/aruizrab/rusty-core/issues/310)).
- **Names for Prometheus are built as in Open5GS**, a core that many people know. It has some of the
  same measurements, so what is made for those works here with little change.

## Rejected

- **The recorder computes them.** That is what we built first. Nobody but the recorder would see them.
- **Nodes that count for themselves.** Each would need the interval and state for it, and a restart
  would lose the counts.
- **A table of its own.** It would be simpler to read, but a cause would lead into another file.
- **Queries over the finished table.** Everybody would have to repeat the definitions, and get them
  right.
- **The names of the document in Prometheus.** Only newer versions accept dots in a name, and only
  in quotes.

## Consequences

- A run measures also if nobody watches. That costs time, and memory for each open session.
- With an interval of 1 ms, a run of an hour has tens of millions of rows, and the file for
  Prometheus needs about 1 GiB of memory. Shorter intervals are refused.
- Handover, paging and quality of service have more measurements in the document. They come with
  those features.
