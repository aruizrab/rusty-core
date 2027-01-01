// Opens page.js in a headless browser and waits for what it reports. scripts/check-browser.sh
// starts it with a directory that has the built core in `site`, and `snapshot.json`.
import { readFile, writeFile } from "node:fs/promises";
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

// What the browser asks for, not what we think it needs: the files until the core has answered for the
// first time, those that a live core asks for afterwards, which has to be none, and those of the first
// recording.
const loaded = new Map();
const downloads = {};
function count(name) {
  const before = Object.values(downloads).flatMap(({ files }) => files);
  const files = [...loaded.keys()].filter((file) => !before.includes(file));
  let octets = 0;
  for (const file of files) octets += brotliCompressSync(loaded.get(file)).length;
  downloads[name] = { files, octets };
  loaded.clear();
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

// Which files are missing or damaged below /without-<kind>/ and /damaged-<kind>/.
const KINDS = {
  wasm: /\.wasm(\.brotli)?$/, // Every program, plain and packed.
  packed: /\.brotli$/,
  unpack: /rusty_core_unpack(_bg\.wasm|\.js)$/,
  worker: /worker\.js$/,
  recorder: /recorder\.js$/,
};

/** The files of the core. Below some paths, one of them is missing or damaged, or has a bug. */
async function fileOfCore(path) {
  const [, state, kind, name] = path.match(/^\/(?:(without|damaged|cut|failing)-(wasm|packed|unpack|worker|recorder)\/)?(.*)$/);
  if (state && KINDS[kind].test(name)) {
    if (state === "without") throw new Error("left out");
    if (state === "cut") return (await readFile(join(site, name))).subarray(0, -1);
    if (state === "failing") return failingWorker();
    return "not what it should be";
  }
  const content = await readFile(join(site, name));
  if (!state) loaded.set(name, content);
  return content;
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
  keep: (path, content) => (path.startsWith("/loaded/") ? count(path.slice(8)) : writeFile(join(work, path), content)),
  profile: join(work, "profile"),
});
clearInterval(timer);
if (error) {
  console.error(`error: ${error}`);
  process.exit(1);
}
for (const [name, { files, octets }] of Object.entries(downloads)) {
  measurements[name] = octets;
  console.log(`${name} counts ${files.join(", ") || "no file"}`);
  // The page falls back to the plain programs if it cannot unpack them, which nothing else notices.
  const plain = files.filter((file) => /^rusty_core_browser.*\.wasm$/.test(file));
  if (plain.length > 0) {
    console.error(`error: the page loads ${plain.join(", ")} instead of the packed program`);
    failed = true;
  }
  const early = name !== "recorder_octets" && files.filter((file) => file.includes("recorder"));
  if (early.length > 0) {
    console.error(`error: the page loads ${early.join(", ")} although nothing is recorded`);
    failed = true;
  }
}
const { longest, start, task } = measurements.freeze;
const meanwhile = late.filter((pause) => pause.start < start + longest && pause.end > start);
const lateness = Math.max(0, ...meanwhile.map((pause) => pause.end - pause.start));
// A long task alone is no proof against our code, because a busy machine makes tasks longer too.
console.log(`during the longest freeze, this process stood still for ${lateness} ms, and a task of the page took ${Math.round(task)} ms, or less than 50 if 0`);
for (const name of Object.keys(limits)) measured(name, measurements[name]);
process.exit(failed ? 1 : 0);
