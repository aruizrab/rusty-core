// Opens page.js in a headless browser and waits for what it reports. scripts/check-browser.sh
// starts it with a directory that has the built core in `site`, and `snapshot.json`.
import { readFile, readdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { brotliCompressSync } from "node:zlib";
import { openPage } from "./browser.mjs";

const work = process.argv[2];
const here = import.meta.dirname;
const limits = JSON.parse(await readFile(join(here, "limits.json"), "utf8"));

let failed = false;
function measured(name, value) {
  const isOver = !(value <= limits[name]);
  failed ||= isOver;
  console.log(`${isOver ? "error: " : ""}${name}: ${Math.round(value)}, limit ${limits[name]}`);
}

const site = join(work, "site");
let download = 0;
for (const entry of await readdir(site, { withFileTypes: true })) {
  if (entry.name === "licenses") continue; // No page loads them.
  download += brotliCompressSync(await readFile(join(site, entry.name))).length;
}

const files = {
  "/": () => `<!doctype html><title>Test</title><script type="module" src="/page.js"></script>`,
  "/page.js": () => readFile(join(here, "page.js")),
  "/scenario.yaml": () => readFile(join(here, "../../../../scenarios/first-dataset.yaml")),
  "/snapshot.json": () => readFile(join(work, "snapshot.json")),
};
/** The program of the worker, with an error that nothing catches at the second message. */
async function failingWorker() {
  const program = await readFile(join(site, "worker.js"), "utf8");
  return `${program}\naddEventListener("message", ({ data }) => { if (data.id === 2) throw new Error("a bug"); });\n`;
}

/** The files of the core. Below some paths, one of them is missing or damaged, or has a bug. */
function fileOfCore(path) {
  const [, state, kind, name] = path.match(/^\/(?:(without|damaged|failing)-(wasm|worker)\/)?(.*)$/);
  if (state && name.endsWith({ wasm: ".wasm", worker: "worker.js" }[kind])) {
    if (state === "without") throw new Error("left out");
    if (state === "failing") return failingWorker();
    return "not what it should be";
  }
  return readFile(join(site, name));
}

// How late this process is, which has nothing to do with the page. If both stand still at the same
// time, it was the machine.
const late = [];
let last = Date.now();
const timer = setInterval(() => {
  const now = Date.now();
  if (now - last > 30) late.push({ start: last, end: now });
  last = now;
}, 10);
const { error, measurements = {} } = await openPage({
  file: (path) => (files[path] ?? (() => fileOfCore(path)))(),
  keep: (path, content) => writeFile(join(work, path), content),
  profile: join(work, "profile"),
});
clearInterval(timer);
if (error) {
  console.error(`error: ${error}`);
  process.exit(1);
}
// The size of the download is measured above.
measurements.download_octets = download;
const { longest, start, task } = measurements.freeze;
const meanwhile = late.filter((pause) => pause.start < start + longest && pause.end > start);
const lateness = Math.max(0, ...meanwhile.map((pause) => pause.end - pause.start));
// A long task alone is no proof against our code, because a busy machine makes tasks longer too.
console.log(`during the longest freeze, this process stood still for ${lateness} ms, and a task of the page took ${Math.round(task)} ms, or less than 50 if 0`);
for (const name of Object.keys(limits)) measured(name, measurements[name]);
process.exit(failed ? 1 : 0);
