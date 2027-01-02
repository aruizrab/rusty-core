# 19. The web console is a TypeScript page that draws the network as SVG

Date: 2026-12-27. Status: accepted.

## Context

The console shows saved runs, a core in the same page, one on the user's machine and one in a cluster
([goals](https://github.com/aruizrab/rusty-core/blob/v0.11.0-rc.1/docs/goals.md#a-saved-run-opens-in-the-browser)). For a live core, it draws a map of the network
([#67](https://github.com/aruizrab/rusty-core/issues/67)). Playing a saved run on such a canvas, also on the
landing page, is a proposal that waits for the maintainer
([#552](https://github.com/aruizrab/rusty-core/issues/552)). This ADR says how a canvas is drawn, not where
one is shown.

[ADR 18](0018-control-api.md) settles the contract: one protobuf definition, answered with octets, with only unary and
server-streaming calls. What is open is how the console is built, how it draws, and how it reaches a core.

[Measured](https://github.com/aruizrab/rusty-core/issues/58) in Chromium on a machine without a graphics card: SVG draws
500 elements at 60 frames a second, 1,000 at about 30, and a 2D canvas half as many. A run of 3.7 million events loads
in 1.8 s from Parquet and 9.9 s from JSONL. It fits into the page as columns of numbers, but takes 2.5 GB as one object for
each event.

## Decision

- **A page of static files in `console/`**, written in TypeScript with [Preact](https://preactjs.com) and its signals,
  and built by [esbuild](https://esbuild.github.io). It is designed for a laptop. Reading still works at 390 pixels wide.
- **The canvas is SVG, drawn by our own code**, without a graph library. At most 300 elements are drawn one by one. Above
  that, phones are only shown as groups, from which one can be picked. The canvas and its playback do not depend on the
  rest of the console, so another page can use them alone.
- **Everything on the screen comes from one store of events, and the view has a place of its own in it.** A saved run
  fills the store once, and a live core goes on filling it. The view can then stop, go back and step while the core
  runs on, also with a core in real time. Pausing the core itself is another action, which only a simulation offers.
- **A worker holds the events**, as typed arrays with one column each. It reads Parquet if
  the dataset has it, and JSONL otherwise. At first [hyparquet](https://github.com/hyparam/hyparquet) did this. Since
  [#886](https://github.com/aruizrab/rusty-core/pull/886) it is our own code, because hyparquet takes gigabytes of
  memory when a small file says that it needs them, and such files can come from strangers. Octets and `data` of a
  saved run are read from the file when an event is chosen. For JSONL, the worker remembers where each line starts.
  Of a live run, it keeps them itself, packed one after the other. The columns of a saved run go to the page once they are
  complete, because it filters them faster than it could ask the worker.
- **The store has a limit**, about 4 million events, and one for the octets and `data` of a live run. Of a larger saved
  run, the user opens a part, such as a span of time or some phones
  ([#59](https://github.com/aruizrab/rusty-core/issues/59)). With a live core, the oldest events go, and the view shows
  a gap, as when the core itself dropped some.
- **[Protobuf-ES](https://github.com/bufbuild/protobuf-es) makes the messages from `control.proto`** while the console is
  built, with the program `buf` from npm. The generated code is not in the repository.
- **One client interface has two transports.** It has two functions: one call with one answer, and one stream. To a core in
  a Web Worker it passes the octets of protobuf on. To a core on a server it speaks REST, made from the annotations that
  [#542](https://github.com/aruizrab/rusty-core/pull/542) adds to the definition, and which
  Protobuf-ES keeps. What a core can do comes only from its first answer, never from the transport.
- **Decoded fields come from our codec, compiled to wasm** on its own, without the rest of the core. That is 0.2 MB
  compressed. If the canvas shows how strong a cell's signal is, that comes from the crate `radio` in the same way, so no
  formula of 3GPP is written twice. These two wrappers are crates of their own, beside `crates/portable/browser`.
- **Few dependencies, and no code from npm runs while they are installed.** Versions are pinned in a lock file and at
  least seven days old. Their licenses are checked against the same list as those of our crates.

## Consequences

- There is a second language in the repository, with its own checks in CI
  ([#68](https://github.com/aruizrab/rusty-core/issues/68)). Building the core still needs only Rust.
  How `serve` gets the files of the console is decided in [#61](https://github.com/aruizrab/rusty-core/issues/61).
- Packages from npm are a new way to attack the build. The page is made of what they contain, so the change that adds
  them also adds them to the [threat model](../threat-model.md), with the checks of the rules above
  ([#572](https://github.com/aruizrab/rusty-core/issues/572)).
- Text from a run is shown by Preact as text. Setting HTML directly is forbidden by a check, as
  [#299](https://github.com/aruizrab/rusty-core/issues/299) needs.
- REST carries octets as Base64 and numbers of 64 bits as text. If that is too slow for a live run, gRPC-Web can take
  the place of that one transport, with a change in the server.
- The codec does not say yet which octets a field came from. [#60](https://github.com/aruizrab/rusty-core/issues/60) adds it.
- Firefox, Safari and real phones were not measured. If SVG turns out too slow there, the drawing can be replaced
  without the rest, but text, focus and screen readers would then have to be rebuilt.

## Alternatives

- **[React](https://react.dev).** The best known, and nearly the same code. A page with one button is 69 KB compressed, and
  8 KB with Preact and signals. That counts on the landing page, which has to show something before the core is loaded.
- **[Svelte](https://svelte.dev).** Less code for the same page, and 22 KB for the one button. But its files are a language
  of their own, which needs its own compiler, checker and editor support.
- **[Vite](https://vite.dev) instead of esbuild alone.** It reloads the page while somebody works on it. But it brings along
  fourteen other packages, two of them under a license (MPL-2.0) that this project has not allowed so far.
- **No framework.** The mockup was written that way. It drew everything again on each step, and keeping it correct by hand
  would get harder with each view.
- **A Rust interface drawn on a canvas.** One language, but it has to rebuild text selection, screen readers and what
  browsers do on phones.
- **WebGL.** Draws many thousands of elements. Nobody can read that many, so groups are the better answer.
- **[ts-proto](https://github.com/stephenh/ts-proto) instead of Protobuf-ES.** Its messages are plain objects without a
  library. We tried Protobuf-ES, which gives the REST transport what it needs, and saw no reason to go on looking.
- **The `parquet` crate as wasm instead of hyparquet.** We write our files with it, and it already builds for the browser
  ([ADR 13](0013-event-tables.md)). But hyparquet reads single groups of rows straight from a file on disk, in little
  code, and we would have to write that part ourselves. We did not measure the crate. Either way, the file may come from a
  stranger ([#299](https://github.com/aruizrab/rusty-core/issues/299)).
- **[DuckDB](https://duckdb.org) in the browser.** It would allow SQL over a run, but is far larger than the rest of the
  console together. It can be added later for that purpose.
