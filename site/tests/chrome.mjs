// Drives a headless browser with real keys, clicks and fingers, over its DevTools protocol
// (https://chromedevtools.github.io/devtools-protocol/) and without packages from npm.
import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { FLAGS, findBrowser, serve } from "../../crates/portable/browser/tests/browser.mjs";

const KEYS = { Backspace: 8, Tab: 9, Enter: 13, Escape: 27, End: 35, Home: 36, ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, " ": 32 };
const SHIFT = 8;
const CONTROL = 2;
/** What a page is asked takes a few seconds at most, so after so many it hangs. */
const PATIENCE = 30_000;

/** The browser or a page hangs or is gone. */
class NoAnswer extends Error {}

/** Serves a directory, and starts a browser with `profile` as its own. */
export async function openBrowser(directory, profile) {
  if (!directory) throw new Error("say in SITE where the built site is");
  const chrome = findBrowser();
  const server = await serve((path) => readFile(join(directory, path.endsWith("/") ? `${path}index.html` : path)));

  const browser = spawn(chrome, [
    ...FLAGS, "--remote-debugging-port=0", `--user-data-dir=${profile}`, "about:blank",
  ], { stdio: ["ignore", "ignore", "pipe"] });
  const ended = new Promise((resolve) => {
    browser.on("exit", resolve);
    browser.on("error", (error) => resolve(error.message));
  });
  let late;
  const address = await new Promise((resolve, reject) => {
    let said = "";
    late = setTimeout(() => reject(new Error(`the browser does not start within ${PATIENCE / 1000} s\n${said}`)), PATIENCE);
    browser.stderr.on("data", (text) => {
      said += text;
      const found = said.match(/DevTools listening on (ws:\S+)/)?.[1];
      if (found) resolve(found);
    });
    ended.then((code) => reject(new Error(`the browser ended with ${code}\n${said}`)));
  }).catch((error) => {
    // Otherwise they keep the tests from ending.
    browser.kill();
    browser.stderr.destroy();
    server.close();
    throw error;
  }).finally(() => clearTimeout(late));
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
    // It can answer after nobody waits any more.
    const { resolve, reject } = waiting.get(id) ?? {};
    if (!waiting.delete(id)) return;
    if (error) reject(new Error(error.message));
    else resolve(result);
  };
  const send = (method, params = {}, sessionId) =>
    new Promise((resolve, reject) => {
      const id = ++next;
      const giveUp = (why) => {
        waiting.delete(id);
        reject(new NoAnswer(`${why} (${method} ${params.expression ?? ""})`));
      };
      const late = setTimeout(giveUp, PATIENCE, `no answer in ${PATIENCE / 1000} s`);
      const once = (then) => (value) => {
        clearTimeout(late);
        then(value);
      };
      waiting.set(id, { resolve: once(resolve), reject: once(reject), giveUp: once(giveUp) });
      socket.send(JSON.stringify({ id, method, params, sessionId }));
    });
  socket.onclose = () => {
    for (const { giveUp } of [...waiting.values()]) giveUp("the browser is gone");
  };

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
    if (method === "Runtime.consoleAPICalled" && params.type === "error") this.problems.push(params.args.map((one) => one.value ?? one.description).join(" "));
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
      const found = await this.do(isTrue, ...values).catch((error) => {
        if (error instanceof NoAnswer) throw new Error(`waited for this: ${what}`, { cause: error });
      });
      if (found) return found;
      await wait(50);
    }
    throw new Error(`waited 15 s for this: ${what}. The page shows: ${await this.do(() => document.body.innerText.slice(0, 400))}`);
  }

  async press(key, { shift = false, control = false } = {}) {
    const isLetter = /^[a-z]$/.test(key);
    const code = isLetter ? `Key${key.toUpperCase()}` : key === " " ? "Space" : key;
    const windowsVirtualKeyCode = isLetter ? key.toUpperCase().charCodeAt(0) : KEYS[key];
    const about = { key, code, windowsVirtualKeyCode, modifiers: (shift ? SHIFT : 0) + (control ? CONTROL : 0) };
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

  /** Moves two fingers away from each other, from 40 to 120 px. */
  async pinch([x, y]) {
    const at = (way) => [{ x: x - way, y, id: 1 }, { x: x + way, y, id: 2 }];
    await this.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: at(20) });
    for (let way = 25; way <= 60; way += 5) await this.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: at(way) });
    await this.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  }

  async turnWheel([x, y], down) {
    await this.send("Input.dispatchMouseEvent", { type: "mouseWheel", x, y, deltaX: 0, deltaY: down });
  }

  /** Drops files or directories of this computer on the page. */
  async drop([x, y], files) {
    const data = { items: [], files, dragOperationsMask: 1 };
    for (const type of ["dragEnter", "dragOver", "dragOver", "drop"]) {
      await this.send("Input.dispatchDragEvent", { type, x, y, data });
      // The browser only drops them once it knows that the page takes them.
      await wait(200);
    }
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
