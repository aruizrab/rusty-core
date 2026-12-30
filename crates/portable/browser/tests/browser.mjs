// Opens a page in a headless browser and waits for its report, without packages from npm.
import { spawn } from "node:child_process";
import { existsSync, realpathSync, statSync } from "node:fs";
import { readFile, readdir } from "node:fs/promises";
import { createServer } from "node:http";
import { dirname, extname, join } from "node:path";

const TYPES = { "": "text/html", ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".json": "application/json", ".svg": "image/svg+xml", ".wasm": "application/wasm", ".woff2": "font/woff2" };

/** Options that every browser here is started with. */
export const FLAGS = ["--headless", "--no-sandbox", "--disable-gpu"];

export function findBrowser() {
  const chrome = process.env.CHROME ?? ["/usr/bin/google-chrome", "/usr/bin/chromium", "/opt/pw-browsers/chromium"].find(existsSync);
  if (!chrome) throw new Error("found no browser, so say in CHROME where it is");
  return chrome;
}

/**
 * Serves what `file` returns for a path, on a free port. If it fails, the browser gets a 404.
 * `keep` gets what a page posts.
 */
export async function serve(file, keep = () => {}) {
  const server = createServer(async (request, response) => {
    const { pathname } = new URL(request.url, "http://localhost");
    if (request.method === "POST") {
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      await keep(pathname, Buffer.concat(chunks));
      return response.end();
    }
    try {
      const content = await file(pathname);
      response.writeHead(200, { "Content-Type": TYPES[extname(pathname)] ?? "text/plain" }).end(content);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return server;
}

/**
 * Reads the browser once, so that it is in memory. The first read of its files can take seconds on
 * a new machine, and that may be why a page sometimes froze in CI (#610).
 */
async function readBrowser(chrome) {
  // CHROME can also be a name on the PATH, or a script that starts a browser from elsewhere.
  const directory = existsSync(chrome) && dirname(realpathSync(chrome));
  if (!directory || !existsSync(join(directory, "resources.pak"))) {
    console.log(`did not read the browser first, because its files are not next to ${chrome}`);
    return;
  }
  const started = performance.now();
  let octets = 0;
  for (const name of await readdir(directory, { recursive: true })) {
    const path = join(directory, name);
    try {
      if (statSync(path, { throwIfNoEntry: false })?.isFile()) octets += (await readFile(path)).length;
    } catch (error) {
      // The browser may start all the same.
      console.log(`did not read ${path}: ${error.message}`);
    }
  }
  console.log(`read ${Math.round(octets / 1e6)} MB of the browser in ${Math.round(performance.now() - started)} ms`);
}

/**
 * Opens `/` and returns what the page posts to `/report` as JSON, or `{ error }`.
 *
 * @param {object} options
 * @param {(path: string) => Promise<Buffer | string> | string} options.file The content of a path. If it fails, the browser gets a 404.
 * @param {(path: string, content: Buffer) => Promise<void>} options.keep Gets everything else that the page posts.
 * @param {string} options.profile A directory for the browser.
 * @param {string[]} [options.flags] More options for the browser.
 */
export async function openPage({ file, keep, profile, flags = [] }) {
  const chrome = findBrowser();
  await readBrowser(chrome);

  let report;
  const reported = new Promise((resolve) => (report = resolve));
  const server = await serve(file, async (path, body) => {
    if (path === "/report") report(JSON.parse(body));
    else await keep(path, body);
  });

  const browser = spawn(chrome, [
    ...FLAGS, `--user-data-dir=${profile}`, ...flags,
    `http://127.0.0.1:${server.address().port}/`,
  ], { stdio: ["ignore", "ignore", "pipe"] });
  let complaints = "";
  browser.stderr.on("data", (text) => (complaints += text));
  const ended = new Promise((resolve) => browser.on("exit", resolve));
  const gone = ended.then((code) => ({ error: `the browser ended with ${code}\n${complaints}` }));
  const late = new Promise((resolve) => setTimeout(() => resolve({ error: `no report in time\n${complaints}` }), 300_000).unref());

  const result = await Promise.race([reported, gone, late]);
  browser.kill();
  await ended;
  server.close();
  return result;
}
