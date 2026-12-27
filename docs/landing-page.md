# The landing page

`site/` is the page that presents Rusty Core. A visitor can run a small network in it, because the page has the
[core for a browser](browser.md). It is plain HTML, CSS and JavaScript without packages from npm, and it asks no other
server for anything.

## Build and open it

```sh
cargo install wasm-bindgen-cli --version 0.2.130 --locked # The version of wasm-bindgen in Cargo.lock.
scripts/build-site.sh target/site                         # Needs Node.js, and an empty or new directory.
python3 -m http.server 8123 --bind 127.0.0.1 --directory target/site
```

Then open <http://127.0.0.1:8123>. It needs Chrome or Edge 123, Firefox 120 or Safari 17.5: a little more than
[the core itself](browser.md#browsers), because of `light-dark()` in its colors. With `?recorded` at the end of the
address, the page shows the recording that others get whose browser cannot start the core. `scripts/check-site.sh`
tests all of it.

## How the network works

- **The core runs first, and the page plays it afterwards.** In a simulation messages take no time, so a whole
  registration happens at one moment. The page therefore shows one message after the other, at a pace for people.
- **A fault is a line in the scenario.** Whoever breaks something changes [`network.yaml`](../site/network.yaml), and the core
  runs all of it again. Everything before the fault stays as it was, so the page goes on where the
  visitor is. The scenario can be saved, and
  gives the same dataset with `rusty-core sim`.
- **The recording** is made by the build, with the same core and scenario.

| File | Does |
|---|---|
| `main.js` | Connects the parts with the buttons |
| `control.js` | Reads and writes the few messages of the control API that the page needs |
| `run.js` | Turns events into steps, and says what they mean |
| `faults.js` | Turns what a visitor breaks into faults of the scenario |
| `network.js`, `player.js` | Draw the network, and play the steps |

The look comes from [`docs/style`](style/README.md). The numbers on the page are copies of those in
[Speed and memory](performance.md). What works is what `main` can do, so it can be ahead of the last release and of the
goals that are complete. Change both when they change.

## Publish it

The workflow [`pages.yml`](../.github/workflows/pages.yml) publishes the page after every change of `main`, to
<https://aruizrab.github.io/rusty-core/>. It does nothing until the maintainer turns GitHub Pages on: in the settings of the
repository, under Pages, choose *GitHub Actions* as the source. Then start the workflow once by hand, or wait for the
next change.
