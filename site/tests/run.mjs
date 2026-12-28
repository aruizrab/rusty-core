// Opens a built page in a headless browser, uses it as page.js says, and checks its links.
// Usage: node run.mjs <directory of the built page> <empty directory for what the browser saves>
import { access, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { openPage } from "../../crates/portable/browser/tests/browser.mjs";

const [site, work] = process.argv.slice(2);
const here = import.meta.dirname;
const repository = join(here, "../..");
const problems = [];

/** The names that GitHub gives to the headings of a document, for links to them. */
const anchors = (text) =>
  [...text.matchAll(/^#+ (.*)$/gm)].map(([, title]) => title.toLowerCase().replace(/[^\p{L}\p{N} _-]/gu, "").replaceAll(" ", "-"));

const html = await readFile(join(site, "index.html"), "utf8");
for (const [, target] of html.matchAll(/(?:href|src|srcset)="([^"]+)"/g)) {
  const [path, anchor] = target.split("#");
  const inRepository = path.match(/^https:\/\/github\.com\/aruizrab\/rusty-core\/blob\/main\/(.*)$/)?.[1];
  try {
    if (inRepository) {
      const content = await readFile(join(repository, inRepository), "utf8");
      if (anchor && !anchors(content).includes(anchor)) throw new Error("no such heading");
    } else if (path === "") {
      if (!html.includes(`id="${anchor}"`)) throw new Error("no such element");
    } else if (!path.startsWith("https://")) await access(join(site, path.replace(/\/(\?.*)?$/, "/index.html")));
  } catch (error) {
    problems.push(`the link ${target} leads nowhere: ${error.message}`);
  }
}

/** Files that do not come until page.js says so, by the start of their path. */
const LATE = {
  "/late/": "network.yaml", "/later/": "network.yaml", "/stopped/": "network.yaml", "/refused/": "network.yaml", "/late-core/": "core/core.js",
  "/held-worker/": "core/worker.js",
};
const releases = new Map();
const late = new Map(Object.keys(LATE).map((path) => [path, new Promise((resolve) => releases.set(path, resolve))]));
let requests = 0;

let refusals = 0;
let held = 0;
let afterStop = 0;
let workers = 0;
const isMissing = new Set();
const { error, failures = [] } = await openPage({
  file: async (path) => {
    if (path === "/") return `<!doctype html><title>Test</title><script type="module" src="/page.js"></script>`;
    if (path === "/page.js") return readFile(join(here, "page.js"));
    // Below /without/ is the same page, but without a file of the core, or in a browser without
    // `Promise.withResolvers` or WebGL, or in one that asks to save data or for no motion.
    const [, missing, name] = path.match(/^\/(?:site|late|later|late-core|refused|stopped|held|held-worker|without\/([^/]+))\/(.*)$/) ?? [];
    const start = path.slice(0, path.indexOf("/", 1) + 1);
    // The first worker is the live core, and the second one records.
    const isFree = path === "/held-worker/core/worker.js" && workers++ === 0;
    if (path === start + LATE[start] && !isFree) await late.get(start);
    if (path === "/late/network.yaml") requests += 1;
    // Only the first answer comes, and it comes late.
    if (path === "/stopped/network.yaml" && afterStop++ > 0) await new Promise(() => {});
    // The first answer never comes.
    if (path === "/held/network.yaml" && held++ === 0) await new Promise(() => {});
    if (/^\/late(r|-core)\/core\/worker\.js$/.test(path)) problems.push(`${start} starts the core although nobody waits for it`);
    if (path === "/refused/network.yaml" && refusals++ === 0) throw new Error("not the first time");
    if (missing === "resolvers" && name === "main.js") {
      return `delete Promise.withResolvers;\n${await readFile(join(site, name), "utf8")}`;
    }
    if ((missing === "data" || ["/held/", "/stopped/"].includes(start)) && name === "main.js") {
      return `Object.defineProperty(navigator, "connection", { value: { saveData: true } });\n${await readFile(join(site, name), "utf8")}`;
    }
    if (missing === "motion" && name === "main.js") {
      return `window.matchMedia = () => ({ matches: true });\n${await readFile(join(site, name), "utf8")}`;
    }
    if (missing === "webgl" && name === "main.js") {
      return `HTMLCanvasElement.prototype.getContext = ((get) => function (kind) {
        return kind === "webgl2" ? null : get.call(this, kind);
      })(HTMLCanvasElement.prototype.getContext);\n${await readFile(join(site, name), "utf8")}`;
    }
    if (missing && name.endsWith({ wasm: ".wasm", script: "core/core.js" }[missing])) throw new Error("left out");
    try {
      return await readFile(join(site, name || "index.html"));
    } catch (error) {
      if (path !== "/favicon.ico") isMissing.add(path);
      throw error;
    }
  },
  keep: (path, content) => (releases.has(path) ? releases.get(path)() : writeFile(join(work, path), content)),
  profile: join(work, "profile"),
  // Machines for tests have no graphics card, so the processor draws.
  flags: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"],
});
if (error) problems.push(error);
if (requests !== 1) problems.push(`the page asked ${requests} times for a scenario that came late`);
problems.push(...failures, ...[...isMissing].map((path) => `the page asked for ${path}, which does not exist`));
for (const problem of problems) console.error(`error: ${problem}`);
if (problems.length === 0) console.log("The page works in a browser, and its links lead somewhere.");
process.exit(problems.length === 0 ? 0 : 1);
