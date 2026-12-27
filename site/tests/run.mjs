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
    } else if (!path.startsWith("https://")) await access(join(site, path));
  } catch (error) {
    problems.push(`the link ${target} leads nowhere: ${error.message}`);
  }
}

/** Until the page says so, the scenario of /late/ does not come. */
let letCome;
const late = new Promise((resolve) => (letCome = resolve));

let refusals = 0;
const isMissing = new Set();
const { error, failures = [] } = await openPage({
  file: async (path) => {
    if (path === "/") return `<!doctype html><title>Test</title><script type="module" src="/page.js"></script>`;
    if (path === "/page.js") return readFile(join(here, "page.js"));
    // Below /without/ is the same page, but without a file of the core, or in a browser without `Promise.withResolvers`.
    const [, missing, name] = path.match(/^\/(?:site|late|refused|without\/([^/]+))\/(.*)$/) ?? [];
    if (path === "/late/network.yaml") await late;
    if (path === "/refused/network.yaml" && refusals++ === 0) throw new Error("not the first time");
    if (missing === "resolvers" && name === "main.js") {
      return `delete Promise.withResolvers;\n${await readFile(join(site, name), "utf8")}`;
    }
    if (missing && name.endsWith({ wasm: ".wasm", script: "core/core.js" }[missing])) throw new Error("left out");
    try {
      return await readFile(join(site, name || "index.html"));
    } catch (error) {
      if (path !== "/favicon.ico") isMissing.add(path);
      throw error;
    }
  },
  keep: (path, content) => (path === "/late" ? letCome() : writeFile(join(work, path), content)),
  profile: join(work, "profile"),
});
if (error) problems.push(error);
problems.push(...failures, ...[...isMissing].map((path) => `the page asked for ${path}, which does not exist`));
for (const problem of problems) console.error(`error: ${problem}`);
if (problems.length === 0) console.log("The page works in a browser, and its links lead somewhere.");
process.exit(problems.length === 0 ? 0 : 1);
