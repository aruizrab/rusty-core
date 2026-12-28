// Opens the published page on a screen as small as a phone's, and the console through its button, and waits until the core
// runs in both. Without packages from npm. Usage: node published.mjs <address> <commit> <directory for pictures>
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

const [address, commit, pictures] = process.argv.slice(2);
if (!pictures) throw new Error("usage: node published.mjs <address> <commit> <directory for pictures>");
/** The version of a build ends with so much of its commit. */
const version = `+${commit.slice(0, 12)}`;
const PATIENCE = 60_000;
/** The servers of Pages can go on with the older page for some minutes. */
const TRIES = 20;

const chrome = process.env.CHROME ?? ["/usr/bin/google-chrome", "/usr/bin/chromium", "/opt/pw-browsers/chromium"].find(existsSync);
if (!chrome) throw new Error("found no browser, so say in CHROME where it is");
const browser = spawn(chrome, [
  "--headless", "--no-sandbox", "--remote-debugging-port=0", `--user-data-dir=${await mkdtemp(join(tmpdir(), "published-"))}`,
  // Machines for tests have no graphics card, so the processor draws.
  "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "about:blank",
], { stdio: ["ignore", "ignore", "pipe"] });
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const failures = [];
try {
  const port = await new Promise((resolve, reject) => {
    createInterface(browser.stderr).on("line", (line) => {
      const found = line.match(/^DevTools listening on ws:\/\/[^:]+:(\d+)/);
      if (found) resolve(found[1]);
    });
    browser.on("exit", (code) => reject(new Error(`the browser ended with ${code}`)));
  });
  const tabs = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
  const socket = new WebSocket(tabs.find(({ type }) => type === "page").webSocketDebuggerUrl);
  await new Promise((resolve, reject) => Object.assign(socket, { onopen: resolve, onerror: reject }));

  const answers = new Map();
  let last = 0;
  socket.onmessage = ({ data }) => {
    const { id, method, params, result, error } = JSON.parse(data);
    const answer = answers.get(id);
    if (typeof answer === "function") answer(error ? Promise.reject(new Error(error.message)) : result);
    if (method === "Runtime.exceptionThrown") failures.push(params.exceptionDetails.exception?.description ?? params.exceptionDetails.text);
    if (method === "Log.entryAdded" && params.entry.level === "error") failures.push(`${params.entry.text} ${params.entry.url ?? ""}`);
  };
  const call = (method, params = {}) => new Promise((resolve) => {
    answers.set(++last, resolve);
    socket.send(JSON.stringify({ id: last, method, params }));
  });
  /** The value of an expression in the page, or nothing while the page changes. */
  const ask = async (expression) => {
    try {
      return (await call("Runtime.evaluate", { expression, returnByValue: true, userGesture: true })).result.value;
    } catch {
      return undefined;
    }
  };
  const until = async (what, expression) => {
    for (const end = Date.now() + PATIENCE; Date.now() < end; await pause(200)) if (await ask(expression)) return;
    throw new Error(`waited ${PATIENCE / 1000} s, but ${what}. ${await ask("location.href + ' shows: ' + document.body.innerText.slice(0, 500)")}`);
  };
  const picture = async (name) => {
    const { data } = await call("Page.captureScreenshot", { format: "png" });
    await writeFile(join(pictures, `${name}.png`), Buffer.from(data, "base64"));
  };

  await mkdir(pictures, { recursive: true });
  for (const domain of ["Page", "Runtime", "Log", "Network"]) await call(`${domain}.enable`);
  await call("Network.setCacheDisabled", { cacheDisabled: true });
  await call("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });

  for (let tries = 1; ; tries++) {
    failures.length = 0;
    await call("Page.navigate", { url: address });
    await until("the core did not start on the page", `/simulated/.test(document.getElementById("proof")?.textContent)`);
    if (await ask(`document.getElementById("origin").textContent.includes(${JSON.stringify(version)})`)) break;
    if (tries === TRIES) throw new Error(`the page is not that of ${commit}: ${await ask(`document.getElementById("origin").textContent`)}`);
    await pause(15_000);
  }
  await pause(1000);
  await picture("page");
  await ask(`document.getElementById("try").click()`);
  await until("the network does not play", `document.getElementById("labels").className === "on" && document.getElementById("position").value > 0`);
  await picture("network");

  await ask(`[...document.querySelectorAll(".hook a")].find((one) => one.textContent === "Try it in your browser").click()`);
  const button = (name) => `[...document.querySelectorAll("button")].find((one) => (one.ariaLabel ?? one.innerText.trim()) === "${name}")`;
  await until("the console did not start its run", `location.pathname.endsWith("/console/") && ${button("Play")}`);
  const run = await ask(`document.querySelector("h1").innerText`);
  if (!run.includes("moving-phones")) throw new Error(`the button opens another run: ${run}`);
  const now = await ask(`document.querySelector(".now").innerText`);
  await ask(`${button("Play")}.click()`);
  await until("the console does not play", `${button("Pause")} && document.querySelector(".now").innerText !== ${JSON.stringify(now)}`);
  await pause(1000);
  await picture("console");
} catch (error) {
  failures.push(error.message);
} finally {
  browser.kill();
}
for (const problem of failures) console.error(`error: ${problem}`);
if (failures.length === 0) console.log(`The page and the console of ${commit} run at ${address}.`);
process.exit(failures.length === 0 ? 0 : 1);
