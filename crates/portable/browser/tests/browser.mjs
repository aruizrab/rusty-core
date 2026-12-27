// Opens a page in a headless browser and waits for its report, without packages from npm.
import { spawn } from "node:child_process";
import { existsSync, realpathSync } from "node:fs";
import { readFile, readdir, stat } from "node:fs/promises";
import { createServer } from "node:http";
import { dirname, extname, join } from "node:path";

const TYPES = { "": "text/html", ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".svg": "image/svg+xml", ".wasm": "application/wasm" };

/**
 * Reads the browser once, so that it is in memory. The first read of a file can take long on a
 * new machine, and the page stands still while the browser waits for a part of itself.
 */
async function readBrowser(chrome) {
  const directory = dirname(realpathSync(chrome));
  // Otherwise the program is only a script that starts a browser from elsewhere.
  if (!existsSync(join(directory, "resources.pak"))) return;
  for (const name of await readdir(directory)) {
    const path = join(directory, name);
    if ((await stat(path)).isFile()) await readFile(path);
  }
}

/**
 * Opens `/` and returns what the page posts to `/report` as JSON, or `{ error }`.
 *
 * @param {object} options
 * @param {(path: string) => Promise<Buffer | string> | string} options.file The content of a path. If it fails, the browser gets a 404.
 * @param {(path: string, content: Buffer) => Promise<void>} options.keep Gets everything else that the page posts.
 * @param {string} options.profile A directory for the browser.
 */
export async function openPage({ file, keep, profile }) {
  const chrome = process.env.CHROME ?? ["/usr/bin/google-chrome", "/usr/bin/chromium", "/opt/pw-browsers/chromium"].find(existsSync);
  if (!chrome) throw new Error("found no browser, so say in CHROME where it is");
  await readBrowser(chrome);

  let report;
  const reported = new Promise((resolve) => (report = resolve));
  const server = createServer(async (request, response) => {
    const { pathname } = new URL(request.url, "http://localhost");
    if (request.method === "POST") {
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const body = Buffer.concat(chunks);
      if (pathname === "/report") report(JSON.parse(body));
      else await keep(pathname, body);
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

  const browser = spawn(chrome, [
    "--headless", "--no-sandbox", "--disable-gpu", `--user-data-dir=${profile}`,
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
