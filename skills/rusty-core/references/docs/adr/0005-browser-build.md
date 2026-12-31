# 5. The browser runs the real core, on one thread

Date: 2026-12-23. Status: accepted.

## Context

The landing page should let a visitor run a live core. It is hosted on GitHub Pages, which does not let a
site set the response headers that browsers demand before they allow threads in WebAssembly. Workarounds
with a service worker exist, but they are fragile.

## Decision

`sim` mode compiles to WebAssembly and runs on one thread inside a Web Worker. It is the same code as the
native build, not a demonstration made for the page. CI builds it and compares its output with the native
build from the first milestone on, long before the page exists.

## Consequences

- Dependencies of the core must compile to wasm. This rules out crates that wrap C libraries or need
  threads, including some faster cryptography.
- WebAssembly memory is limited to 4 GiB on 32-bit wasm, and the demo must also load quickly, so browser
  scenarios are small.
- Browsers have no raw sockets, so outside simulators cannot attach to a core in a browser.
- The console talks to browser, local and cluster cores through the same API.

## Alternatives

- **Replay a recorded run.** Easy and light, but not a live core. It is a good fallback for old browsers.
- **Host a demo server.** Would support every mode, but costs money and must be protected from abuse.
