// Drives a headless browser with real keys, clicks and fingers, over its DevTools protocol
// (https://chromedevtools.github.io/devtools-protocol/) and without packages from npm.
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { extname, join } from "node:path";

const TYPES = { ".css": "text/css", ".html": "text/html", ".js": "text/javascript", ".json": "application/json", ".svg": "image/svg+xml", ".wasm": "application/wasm", ".woff2": "font/woff2" };
const KEYS = { Tab: 9, Enter: 13, Escape: 27, End: 35, Home: 36, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, " ": 32 };
const SHIFT = 8;

/** Serves a directory, and starts a browser with `profile` as its own. */
export async function openBrowser(directory, profile) {
  const chrome = process.env.CHROME ?? ["/usr/bin/google-chrome", "/usr/bin/chromium", "/opt/pw-browsers/chromium"].find(existsSync);
  if (!chrome) throw new Error("found no browser, so say in CHROME where it is");
  const server = createServer(async (request, response) => {
    const { pathname } = new URL(request.url, "http://localhost");
    const path = pathname.endsWith("/") ? `${pathname}index.html` : pathname;
    try {
      const content = await readFile(join(directory, path));
      response.writeHead(200, { "Content-Type": TYPES[extname(path)] ?? "text/plain" }).end(content);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));

  const browser = spawn(chrome, [
    "--headless", "--no-sandbox", "--disable-gpu", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "about:blank",
  ], { stdio: ["ignore", "ignore", "pipe"] });
  const ended = new Promise((resolve) => browser.on("exit", resolve));
  const address = await new Promise((resolve, reject) => {
    let said = "";
    browser.stderr.on("data", (text) => {
      said += text;
      const found = said.match(/DevTools listening on (ws:\S+)/)?.[1];
      if (found) resolve(found);
    });
    ended.then((code) => reject(new Error(`the browser ended with ${code}\n${said}`)));
  });
  const socket = new WebSocket(address);
  await new Promise((resolve, reject) => {
    socket.onopen = resolve;
    socket.onerror = () => reject(new Error("the browser does not answer"));
  });
  let next = 0;
  const waiting = new Map();
  const listeners = new Map();
  socket.onmessage = ({ data }) => {
    const { id, sessionId, method, params, result, error } = JSON.parse(data);
    if (id === undefined) {
      const listener = listeners.get(sessionId);
      if (typeof listener === "function") listener(method, params);
      return;
    }
    const { resolve, reject } = waiting.get(id);
    waiting.delete(id);
    if (error) reject(new Error(error.message));
    else resolve(result);
  };
  const send = (method, params = {}, sessionId) =>
    new Promise((resolve, reject) => {
      waiting.set(++next, { resolve, reject });
      socket.send(JSON.stringify({ id: next, method, params, sessionId }));
    });

  return {
    /** Opens a page of its own. `isPhone` gives it a finger in place of a mouse. */
    async open(path, { width, height, isPhone = false, isDark = false, isStill = false }) {
      const { browserContextId } = await send("Target.createBrowserContext");
      const { targetId } = await send("Target.createTarget", { url: "about:blank", browserContextId });
      const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
      const page = new Page((method, params) => send(method, params, sessionId));
      listeners.set(sessionId, (method, params) => page.hear(method, params));
      await page.send("Runtime.enable");
      await page.send("Log.enable");
      await page.send("Emulation.setFocusEmulationEnabled", { enabled: true });
      await page.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: isPhone ? 2 : 1, mobile: isPhone });
      await page.send("Emulation.setTouchEmulationEnabled", { enabled: isPhone });
      await page.send("Emulation.setEmulatedMedia", {
        features: [
          { name: "prefers-color-scheme", value: isDark ? "dark" : "light" },
          { name: "prefers-reduced-motion", value: isStill ? "reduce" : "no-preference" },
        ],
      });
      await page.send("Page.navigate", { url: `http://127.0.0.1:${server.address().port}${path}` });
      return page;
    },
    async close() {
      browser.kill();
      await ended;
      server.close();
    },
  };
}

class Page {
  /** What went wrong in the page: errors that nobody caught, and what the browser refused. */
  problems = [];

  constructor(send) {
    this.send = send;
  }

  hear(method, params) {
    if (method === "Runtime.exceptionThrown") {
      const { text, exception } = params.exceptionDetails;
      this.problems.push(exception?.description ?? text);
    }
    if (method === "Log.entryAdded" && params.entry.level === "error") this.problems.push(`${params.entry.text} ${params.entry.url ?? ""}`);
  }

  /** Runs a function in the page with values that can be written as JSON, and returns what it returns. */
  async do(work, ...values) {
    const { result, exceptionDetails } = await this.send("Runtime.evaluate", {
      expression: `(${work})(...${JSON.stringify(values)})`,
      awaitPromise: true,
      returnByValue: true,
    });
    if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    return result.value;
  }

  /** Waits until a function in the page returns something true, and returns that. */
  async until(what, isTrue, ...values) {
    for (let tries = 0; tries < 300; tries++) {
      // Until the page has started, it can lack everything.
      const found = await this.do(isTrue, ...values).catch(() => undefined);
      if (found) return found;
      await wait(50);
    }
    throw new Error(`waited 15 s for this: ${what}. The page shows: ${await this.do(() => document.body.innerText.slice(0, 400))}`);
  }

  async press(key, { shift = false } = {}) {
    const about = { key, code: key === " " ? "Space" : key, windowsVirtualKeyCode: KEYS[key], modifiers: shift ? SHIFT : 0 };
    const text = { Enter: "\r", " ": " " }[key];
    await this.send("Input.dispatchKeyEvent", { type: "keyDown", ...about, ...(text && { text }) });
    await this.send("Input.dispatchKeyEvent", { type: "keyUp", ...about });
  }

  /** Writes in the field that has the focus. */
  type(text) {
    return this.send("Input.insertText", { text });
  }

  async click([x, y]) {
    for (const type of ["mousePressed", "mouseReleased"]) {
      await this.send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
    }
  }

  async tap([x, y]) {
    await this.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x, y }] });
    await this.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  }

  /** Drags with the mouse or a finger, in steps as a hand does. */
  async drag([x, y], [right, down], { isFinger = false } = {}) {
    const steps = 5;
    const at = (step) => ({ x: x + (right * step) / steps, y: y + (down * step) / steps });
    if (isFinger) {
      await this.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [at(0)] });
      for (let step = 1; step <= steps; step++) await this.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [at(step)] });
      // Who lifts a finger in full motion throws the page, and the browser ignores the next tap while that lasts.
      await wait(100);
      await this.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [at(steps)] });
      await this.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      return;
    }
    const mouse = { button: "left", buttons: 1, clickCount: 1 };
    await this.send("Input.dispatchMouseEvent", { type: "mousePressed", ...at(0), ...mouse });
    for (let step = 1; step <= steps; step++) await this.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...at(step), ...mouse });
    await this.send("Input.dispatchMouseEvent", { type: "mouseReleased", ...at(steps), ...mouse, buttons: 0 });
  }

  /** What a screen reader gets: the role and the name of everything. */
  async spoken() {
    const { nodes } = await this.send("Accessibility.getFullAXTree");
    return nodes.flatMap(({ ignored, role, name, properties = [] }) =>
      ignored ? [] : [{ role: role?.value, name: name?.value ?? "", canFocus: properties.some((one) => one.name === "focusable" && one.value.value) }],
    );
  }
}

export const wait = (time) => new Promise((resolve) => setTimeout(resolve, time));
