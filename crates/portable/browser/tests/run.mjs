// Opens page.js in a headless browser and waits for what it reports. scripts/check-browser.sh
// starts it with a directory that has the built core in `site`, and `snapshot.json`.
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { readFile, readdir, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { extname, join } from "node:path";
import { brotliCompressSync } from "node:zlib";

const work = process.argv[2];
const here = import.meta.dirname;
const limits = JSON.parse(await readFile(join(here, "limits.json"), "utf8"));
const chrome = process.env.CHROME ?? ["/usr/bin/google-chrome", "/usr/bin/chromium", "/opt/pw-browsers/chromium"].find(existsSync);
if (!chrome) throw new Error("found no browser, so say in CHROME where it is");

let failed = false;
function measured(name, value) {
  const isOver = !(value <= limits[name]);
  failed ||= isOver;
  console.log(`${isOver ? "error: " : ""}${name}: ${Math.round(value)}, limit ${limits[name]}`);
}

const site = join(work, "site");
let download = 0;
for (const name of await readdir(site)) download += brotliCompressSync(await readFile(join(site, name))).length;

const files = {
  "/": () => `<!doctype html><title>Test</title><script type="module" src="/page.js"></script>`,
  "/page.js": () => readFile(join(here, "page.js")),
  "/scenario.yaml": () => readFile(join(here, "../../../../scenarios/first-dataset.yaml")),
  "/snapshot.json": () => readFile(join(work, "snapshot.json")),
};
const types = { "": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };

let report;
const reported = new Promise((resolve) => (report = resolve));
const server = createServer(async (request, response) => {
  const { pathname } = new URL(request.url, "http://localhost");
  if (request.method === "POST") {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = Buffer.concat(chunks);
    if (pathname === "/report") report(JSON.parse(body));
    else await writeFile(join(work, pathname), body);
    return response.end();
  }
  try {
    const content = await (files[pathname] ?? (() => readFile(join(site, pathname))))();
    response.writeHead(200, { "Content-Type": types[extname(pathname)] ?? "text/plain" }).end(content);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));

const browser = spawn(chrome, [
  "--headless", "--no-sandbox", "--disable-gpu", `--user-data-dir=${join(work, "profile")}`,
  `http://127.0.0.1:${server.address().port}/`,
], { stdio: ["ignore", "ignore", "pipe"] });
let complaints = "";
browser.stderr.on("data", (text) => (complaints += text));
const ended = new Promise((resolve) => browser.on("exit", resolve));
const gone = ended.then((code) => ({ error: `the browser ended with ${code}\n${complaints}` }));
const late = new Promise((resolve) => setTimeout(resolve, 300_000, { error: `no report in time\n${complaints}` }).unref());

const { error, measurements = {} } = await Promise.race([reported, gone, late]);
browser.kill();
await ended;
server.close();
if (error) {
  console.error(`error: ${error}`);
  process.exit(1);
}
// The size of the download is measured above.
measurements.download_octets = download;
for (const name of Object.keys(limits)) measured(name, measurements[name]);
process.exit(failed ? 1 : 0);
