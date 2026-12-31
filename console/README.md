# Web console

A page that shows what happened in a run, and runs scenarios on a core in the browser. [How to use it](../docs/console.md) is on another page.
[ADR 19](../docs/adr/0019-web-console.md) says how it is built and why, and [Style](../docs/style/README.md) how it looks.

## Work on it

You need [Node.js](https://nodejs.org) 22.18 or newer, and Rust only for the core in the browser.

```sh
npm ci            # Install the packages in package-lock.json.
npm run dev       # Serve it on http://127.0.0.1:8123/ and build after each change. Reload the page yourself.
npm run format    # Format the code, and fix what the lints can fix.
npm run check     # What CI checks: format, lints, types, no HTML set directly, tests.
npm run build     # Write the page to dist/.
```

`dist/` is all that a server needs. Its addresses are relative, so it works in any directory. To run scenarios, it also needs the
[core for a browser](../docs/browser.md) in `core/`. Each build and each start of `npm run dev` empties `dist/`, so add it afterwards:
`../scripts/build-browser.sh dist/core`. [`build-site.sh`](../scripts/build-site.sh) builds the whole website, with both.

- `src/run` reads a run and answers questions about it. It knows nothing of the page. `src/state.ts` holds what is on the screen, and `src/ui`
  draws it. The files are read in a worker, which hands the columns over to the page.
- `src/core` speaks the [control API](../docs/control-api.md) with a core. `browser.ts` reaches the one in the page. `live.ts` keeps it a little ahead of
  the playback, and hands its events in pieces to the worker, which reads them as it does a recorded run.
- `src/canvas` is the network with its playback. It takes only a run, so another page can show it alone: `showNetwork` in
  `network.js`, with `network.css`, `worker.js` and the tokens of [Style](../docs/style/README.md). A content security policy of
  that page has to allow workers from `blob:`, and then covers the worker too. It takes the element,
  the files as `{ name, parquet }` or `{ name, jsonl }` with a `File` each, and the name of the phone to follow first.
- `src/build` is where people build a network by hand. The text of the scenario is all that it keeps: `scenario.ts` changes it and leaves
  comments and all other lines alone, `board.ts` says where things stand, and `builder.tsx` is the screen.
- `example` is a small run that the page offers and the tests read. After a change of the tables, record it again and copy
  `events.parquet`, `events.jsonl` and `manifest.json`: `cargo run -- sim console/example/scenario.yaml runs/example`.
- `src/generated` has the messages of the [control API](../crates/portable/control/proto), made from its definition by
  each of these commands except the first and `format`. It is not in the repository.
- Tests are next to the code, as `*.test.ts`. Node.js runs them as they are, so types must be
  [erasable](https://nodejs.org/api/typescript.html#type-stripping): no `enum`, no `namespace`.
- `licenses.mjs` writes the licenses of the packages in the page to `dist/licenses.txt`, which whoever serves the page has
  to pass on. The build fails if a package has none.
- `site/tests/console.test.mjs` uses the built console in a browser: on a laptop and a phone, in light and dark, with the
  mouse, a finger or only the keys. It checks contrast, names for screen readers, that nothing went wrong in the page, and 44 px for fingers in what it opens.
  Whoever adds something that can be dragged tests there that keys do the same. `scripts/check-site.sh` runs it, or, much
  faster, `SITE=<site> node --test site/tests/console.test.mjs` with a built site whose `console/` is a new build.
- Text from a run can come from a stranger. Show it only through Preact, which never takes it for HTML. The page also has a
  content security policy in `src/index.html`.

## Packages

`npm run check-packages` holds these rules for every package in the lock file, also those that only build the console:

- The file in the lock file is the one that npm has for this name and version, and is at least seven days old.
- It has no known security hole.
- Its license is on the list in [`deny.toml`](../deny.toml). For another one, the maintainer decides.

No package may run code while it is installed, which `.npmrc` sees to. To add one, use `npm install`, and say in the pull request
why it is worth it. Before you install a lock file that somebody else changed, delete `node_modules` and run the check,
because an installed package could answer for it. For an update that closes a security hole and cannot wait, see `urgent` in `check-packages.mjs`.
