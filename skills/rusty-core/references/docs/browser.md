# The core in a browser

A page can run the whole core: the same code as the command line, compiled to WebAssembly, in a
[Web Worker](https://developer.mozilla.org/en-US/docs/Web/API/Web_Workers_API). It needs no server beyond one that
serves files, and nothing leaves the browser. It runs simulations only, because browsers have no raw sockets.

## Build it

To run simulations in a browser, open the [web console](https://aruizrab.github.io/rusty-core/console/). To put the core into a page of your
own, build it from a clone, because releases do not have this form of it:

```sh
cargo install wasm-bindgen-cli --version 0.2.130 --locked # The version of wasm-bindgen in Cargo.lock.
scripts/build-browser.sh target/browser
```

The build also needs Node.js, which packs the programs. The directory then has all that a page needs: `core.js`, which the page imports, and two workers with their
WebAssembly, `worker.js` for a live core and `recorder.js` for [recording](#record-a-dataset). A browser loads the second
only when a page records. Keep all files together and serve them from the origin of the page, with the type
`application/wasm` for those that end in `.wasm`. `licenses/` has our license and those of the crates and the standard
library in all of them. They ask whoever passes the core on, as a public page does, to pass these texts on too.

### Packed files

Many servers, such as GitHub Pages, compress only with gzip, so the build packs each of the two programs with Brotli
(`*.wasm.brotli`), and `unpack.js` unpacks it in the worker. Firefox from 147 and Safari from 18.4 do that
[themselves](https://developer.mozilla.org/en-US/docs/Web/API/DecompressionStream). Others load a small decoder of
ours first, `rusty_core_unpack`. A visitor downloads about 30% less than with the plain program and gzip. If a packed
file or the decoder is missing, or the file cannot be unpacked or instantiated, the plain `*.wasm` is loaded, and the
console of the browser says why. So serve both. Brotli has no checksum, so damage that still gives a valid program
goes unnoticed, and a packed file of another build can stop the core from starting. A server needs no setting for the packed files, and must not add `Content-Encoding: br` to them.

## Browsers

| Browser | Oldest version |
| --- | --- |
| Chrome, Edge, and Chrome for Android | 100 |
| Firefox, also for Android | 114 |
| Safari, also on iPhones and iPads | 15.4 |

These are the oldest versions that have everything that the core uses, according to version 8.1.14 of MDN's
[browser-compat-data](https://github.com/mdn/browser-compat-data). The newest parts are
[`AbortSignal.throwIfAborted`](https://developer.mozilla.org/en-US/docs/Web/API/AbortSignal/throwIfAborted) and, in
Firefox, [workers that are modules](https://developer.mozilla.org/en-US/docs/Web/API/Worker/Worker#type). CI uses the current
Chrome, and Firefox 162 was tried by hand. Safari and the oldest versions were not tried.

## Use it

```js
import { create, fromBinary, toBinary } from "@bufbuild/protobuf";
import { ControlService } from "./generated/rusty_core/control/v1alpha1/control_pb.js";
import { Core } from "./core.js";

const { createRun, play, streamEvents } = ControlService.method;
const encode = (method, request) => toBinary(method.input, create(method.input, request));

const core = new Core();
const { run } = fromBinary(createRun.output, await core.call(createRun.name, encode(createRun, { scenario })));
await core.call(play.name, encode(play, { run, speed: 1 }));
for await (const answer of core.stream(streamEvents.name, encode(streamEvents, { run }))) {
  show(fromBinary(streamEvents.output, answer).events);
}
```

- **It is the [control API](../crates/portable/control/proto/rusty_core/control/v1alpha1/control.proto)**, the same as
  for a core on one's own machine. `call` is for methods with one answer, and `stream` for `StreamEvents` and `StreamLabeledEvents`. Both take
  and give octets of protobuf. The page brings the code for the messages, which every generator for JavaScript can
  make from the definition. Here it is that of [Protobuf-ES](https://github.com/bufbuild/protobuf-es), as in the
  [console](https://github.com/aruizrab/rusty-core/tree/v0.11.0-rc.1/console/src/core).
- **Errors** are a `CoreError`, whose `code` is the number of a
  [gRPC status](https://grpc.io/docs/guides/status-codes/). The core goes on afterwards. If it cannot, because its
  memory is full or it has a bug, every call fails from then on, with a message that says how much memory it used.
  Then make a new one. Code 14 and "the core cannot start" say that a file of it is missing or damaged.
  An empty `worker.js` or `recorder.js` is a program that does nothing, so the calls or the recording wait for it without
  an error.
- **A stream** gets its next answer when the page asks for it. Leave the loop to end it, or give `stream` an
  [`AbortSignal`](https://developer.mozilla.org/en-US/docs/Web/API/AbortSignal) as `{ signal }`, which also ends one that waits.
  One that is dropped without either stays in the core until `close()`.
- **`core.close()`** ends the core with all its runs.

### Record a dataset

A dataset is recorded separately, by running the scenario again in another worker. It has the same bytes, because runs
are [reproducible](architecture.md), so a live core does not have to record anything in advance. Its call `StartRecording` says
so too:

```js
const { checksum, file } = await Core.record({ scenario }, { signal }); // Or { snapshot }, up to its place.
link.href = URL.createObjectURL(file);
link.download = "dataset.tar";
```

`file` is a tar archive with the files that [Datasets](datasets.md) describes, except `host.json`. `checksum` is the one
that `rusty-core sim` prints. The second argument can be left out. Its `signal` ends the recording early.
The first recording loads the recorder, which is [as large as the core](#how-large-a-run-can-be) again, because it
runs the scenario itself. Later ones take it from the cache of the browser, if the server allows that.
If somebody added phones or faults to the run of the snapshot, the dataset has
[these too](datasets.md#runs-that-somebody-changed).

If the scenario has `export_keys: true`, the dataset has the keys of the simulated phones, as everywhere else. The
control API never returns them.

A recording has no limit for the phones or the length of the scenario, unlike a live core. It ends when the memory of
WebAssembly or the storage of the browser is full, so be careful with scenarios of strangers.

## How large a run can be

Measured on 28 December 2026, the downloads on 1 January 2027 (in a browser that needs the decoder) and the recording without JSONL on the 27th, in headless Chromium, in a virtual machine with 4 cores, with phones that all open a data session
and use it like smartphones for up to a minute:

| What | Measured | Limit in CI |
| --- | --- | --- |
| Download until the core answers, compressed with Brotli | 1.73 MB | 2.0 MB |
| Download for the first recording, in addition | 1.81 MB | 2.2 MB |
| From `new Core()` to its first answer, files from the same machine | 0.07 s | 1 s |
| 60 seconds of 2,000 phones, as fast as possible | 8 s | 30 s |
| Slowest answer to another call meanwhile | 0.1 s | 0.3 s |
| Longest time in which the page could do nothing | 0.02 s | 0.15 s |
| Recording the same run, 0.6 GB | 11 s | None |
| The same with [JSONL](datasets.md#events) too, about 4 GB | 31 s | 120 s |
| 60 seconds of 10,000 phones, as fast as possible | 48 to 61 s | None |

So 10,000 phones, the most that the control API accepts, are only just possible in real time, depending on the machine. Recorded for 60 seconds,
so many busy phones give 3 GB, and 19 GB with JSONL too, for which 2,000 are a practical limit. WebAssembly can use 4 GB of memory. Files of a dataset leave it while they
grow, and the browser keeps them, on the disk if they are large.

`scripts/check-browser.sh` measures the lines that have a limit, and compares the files of a dataset with those of the command line.
The limits are in `crates/portable/browser/tests/limits.json`. It reads the files of the browser first, because that can take
seconds on a new machine. For the longest freeze, it also prints whether the page itself was
busy and whether the machine stood still.
