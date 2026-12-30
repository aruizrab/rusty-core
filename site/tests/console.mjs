// Runs a scenario in the console of a built site, in a headless browser, from its first event to the last.
// Usage: node console.mjs <directory of the built site> <directory for the browser>
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { openPage } from "../../crates/portable/browser/tests/browser.mjs";

const [site, profile] = process.argv.slice(2);

/** Runs in the page that has the console in a frame. */
async function visit() {
  const failures = [];
  const frame = Object.assign(document.createElement("iframe"), { width: 1280, height: 800, src: "/console/?run=one-ping" });
  const loaded = new Promise((resolve) => (frame.onload = resolve));
  document.body.append(frame);
  await loaded;
  const page = frame.contentDocument;
  page.addEventListener("securitypolicyviolation", ({ blockedURI, violatedDirective }) =>
    failures.push(`${violatedDirective} blocked ${blockedURI}`));
  frame.contentWindow.addEventListener("error", ({ message }) => failures.push(message));
  frame.contentWindow.addEventListener("unhandledrejection", ({ reason }) => failures.push(String(reason)));

  const until = async (what, isTrue) => {
    for (let tries = 0; tries < 600; tries++) {
      if (isTrue()) return;
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    throw new Error(`waited 30 s, but ${what}. It shows: ${page.body.innerText.slice(0, 500)}`);
  };
  const button = (name) => [...page.querySelectorAll("button")].find((one) => name === (one.ariaLabel ?? one.innerText.trim()));
  const now = () => page.querySelector(".now")?.innerText ?? "";
  const set = (selector, value, event) => {
    const element = page.querySelector(selector);
    element.value = value;
    element.dispatchEvent(new Event(event, { bubbles: true }));
  };
  const choose = async (name, content, place = -1) => {
    button("Open another")?.click();
    await until("the start page is not there", () => button("Choose files"));
    const { DataTransfer, File, Event } = frame.contentWindow;
    const chosen = new DataTransfer();
    chosen.items.add(new File([content], name));
    const input = [...page.querySelectorAll("input[type=file]")].at(place);
    input.files = chosen.files;
    input.dispatchEvent(new Event("change", { bubbles: true }));
  };
  try {
    await until("the run did not start", () => button("Play"));
    button("One step on").click();
    await until("the first step did not happen", () => /A step of the scenario begins/.test(now()));
    for (const line of page.querySelectorAll(".line")) {
      const [outer, inner] = [line, line.querySelector(".name")].map((part) => part.getBoundingClientRect());
      if (inner.top < outer.top || inner.bottom > outer.bottom) failures.push(`${line.title} is not on its line of the list`);
    }
    button("Play").click();
    await until("it does not play", () => button("Pause") && /RegistrationRequest|InitialUeMessage/.test(now()));
    button("Pause").click();
    await until("it does not pause", () => button("Play"));
    set(".until select", "end", "change");
    button("Run until").click();
    await until("it did not get to the end", () => button("One step on").disabled && /^\d+\.\d+ s/.test(now()));
    if (!page.body.innerText.includes("PingAnswered")) failures.push("nobody answered the ping");
    // The keys also work next to the list alone, and after the end.
    button("Messages").click();
    const press = (key) => page.body.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    const last = now();
    press("ArrowLeft");
    await until("the left arrow does nothing in Messages", () => now() !== last);
    button("Both").click();

    // The messages of a line stay open next to another view, and inside of the canvas on every screen.
    await until("the canvas did not come back", () => page.querySelector("[data-line]"));
    page.querySelector("[data-line]").dispatchEvent(new MouseEvent("click", { bubbles: true }));
    const opened = () => page.querySelector(".window");
    await until("a line does not open its messages", () => opened()?.querySelector(".row"));
    if (!opened().querySelector("footer input")?.checked && !/phone-1/.test(opened().ariaLabel)) {
      failures.push("a window does not say that it only has the messages of one phone");
    }
    // Its list follows what happens now, but not while somebody reads above it.
    const list = () => opened().querySelector(".rows");
    await until("the messages of a line do not start at the newest", () => list().scrollTop > 0);
    list().scrollTop = 0;
    const seen = now();
    await new Promise((resolve) => setTimeout(resolve, 100));
    press("ArrowLeft");
    await until("the left arrow does nothing next to a window", () => now() !== seen);
    await new Promise((resolve) => setTimeout(resolve, 100));
    if (list().scrollTop !== 0) failures.push("the messages of a line do not stay where somebody reads");
    button("Messages").click();
    await until("the canvas is still there", () => !page.querySelector(".canvas"));
    button("Both").click();
    await until("the messages of a line closed next to another view", () => opened()?.querySelector(".row"));
    for (const key of ["ArrowRight", "ArrowDown"]) {
      for (let presses = 0; presses < 30; presses++) {
        opened().querySelector(".title").dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
    }
    const [canvas, moved] = [page.querySelector(".canvas"), opened()].map((part) => part.getBoundingClientRect());
    if (moved.right > canvas.right + 1 || moved.bottom > canvas.bottom + 1) failures.push("a window leaves the canvas");
    if (moved.left < canvas.left + 50) failures.push("the arrow keys do not move a window");
    // On a phone, the messages, the network and the list keep room next to the details of an event.
    Object.assign(frame, { width: 412, height: 839 });
    await until("the messages of a line do not fill the width of a phone", () => opened().getBoundingClientRect().width > 400);
    for (const [part, least] of [[".window .rows", 150], [".canvas", 150], [".messages .scroll", 100]]) {
      const height = page.querySelector(part).clientHeight;
      if (height < least) failures.push(`${part} is only ${height} px high on a phone`);
    }
    Object.assign(frame, { width: 1280, height: 800 });
    await until("the window did not come back", () => opened().getBoundingClientRect().width < 400);

    const address = () => frame.contentWindow.location.search;
    if (address() !== "?run=one-ping") failures.push(`the address does not name the open scenario: ${address()}`);
    // The file of this scenario comes only when another one is open.
    button("Open another").click();
    await until("the start page is not there", () => button("Start with nothing"));
    if (address() !== "") failures.push(`the address still names a scenario after it was closed: ${address()}`);
    [...page.querySelectorAll("button")].find((one) => one.innerText.startsWith("Things go wrong")).click();
    await until("it does not say that it starts", () => button("Cancel"));
    button("Cancel").click();
    await until("the start page did not come back", () => button("Start with nothing"));
    [...page.querySelectorAll("button")].find((one) => one.innerText.startsWith("One phone")).click();
    await until("the other scenario did not start", () => button("Play"));
    await fetch("/release", { method: "POST" });
    await new Promise((resolve) => setTimeout(resolve, 500));
    if (!button("Play") || !page.querySelector("h1").innerText.includes("one-ping")) {
      failures.push("a scenario that came late took the place of the one that was opened after it");
    }
    if (address() !== "?run=one-ping") failures.push(`the address names another scenario: ${address()}`);

    // Whoever opens this one wants to see something go wrong, and does not know yet where to look.
    button("Open another").click();
    await until("the start page is not there", () => button("Choose files"));
    [...page.querySelectorAll("button")].find((one) => one.innerText.startsWith("Things go wrong")).click();
    await until("the scenario with faults did not start", () => button("Run until"));
    button("Run until").click();
    await until("nothing goes wrong", () => /never arrives|fault strikes/i.test(now()));
    // A phone that no fault strikes offers to look further.
    page.querySelector(".phones li button").click();
    set(".until select", "trouble", "change");
    button("Run until").click();
    await until("it does not offer the whole network", () => button("Look in the whole network"));
    button("Look in the whole network").click();
    await until("it does not show the whole network", () => page.querySelector(".phones .entry[aria-current=true]").innerText.includes("Whole network"));

    // The line under a resting mouse is highlighted, also when the view moves below it.
    const sheet = page.querySelector(".sheet");
    const underIt = () => page.querySelector(".grip.under")?.dataset.line;
    const [spot, line] = [...page.querySelectorAll(".grip")].map((one) => {
      const { left, top, width, height } = one.getBoundingClientRect();
      const at = { clientX: left + width / 2, clientY: top + height / 2 };
      return [at, page.elementFromPoint(at.clientX, at.clientY)?.closest(".grip")?.dataset.line];
    }).find(([, line]) => line) ?? [];
    sheet.dispatchEvent(new frame.contentWindow.PointerEvent("pointermove", { ...spot, pointerType: "mouse", bubbles: true }));
    await until(`the line ${line} is not highlighted`, () => line && underIt());
    // It moves along when the view is dragged, and is highlighted again once the button is up.
    const drag = (type, by, buttons) => sheet.dispatchEvent(new frame.contentWindow.PointerEvent(type, {
      clientX: spot.clientX + by, clientY: spot.clientY + by, pointerType: "mouse", isPrimary: true, buttons, bubbles: true }));
    // The browser knows no such pointer.
    sheet.setPointerCapture = () => {};
    drag("pointerdown", 0, 1);
    drag("pointermove", 30, 1);
    await until("a line is highlighted while the view is dragged", () => !underIt());
    drag("pointerup", 30, 0);
    await until("no line is highlighted after the view was dragged", underIt);
    drag("pointermove", 30, 0);
    for (let step = 0; step < 30; step++) {
      sheet.dispatchEvent(new frame.contentWindow.KeyboardEvent("keydown", { key: "ArrowDown", shiftKey: true, bubbles: true }));
    }
    await until("a line stays highlighted that is no longer under the mouse", () => !underIt());

    // The causes of a handover say in a few lines why the phone wanted it, and what repeats can be opened.
    button("Open another").click();
    await until("the start page is not there", () => button("Start with nothing"));
    [...page.querySelectorAll("button")].find((one) => one.innerText.startsWith("Phones on the move")).click();
    await until("the scenario with handovers did not start", () => button("Run until"));
    set(".until select", "handover", "change");
    button("Run until").click();
    await until("it does not say why a phone is handed over", () =>
      /It heard \S+ clearly better than/.test(page.querySelector(".detail")?.innerText));
    const repeated = page.querySelector(".detail .step.more");
    if (!/ran out [0-9]+ times/.test(repeated?.innerText)) failures.push(`a timer is not one line: ${repeated?.innerText}`);
    repeated?.click();
    await until("the keys do not go on from what was opened", () =>
      page.activeElement.matches(".detail .step") && /runs out/.test(page.activeElement.innerText));
    [...page.querySelectorAll(".detail .step.more")].find((one) => /more cause/.test(one.innerText)).click();
    await until("the keys do not go on from the first cause that was hidden", () =>
      page.activeElement === page.querySelectorAll(".detail ol .step")[8]);
    // What stands above the list explains itself too.
    const above = [...page.querySelectorAll(".lanes title")].map((one) => one.textContent);
    if (!above.some((text) => /^amf\nAccess and Mobility Management Function/.test(text))) failures.push(`above the list: ${above}`);

    // Somebody restarts functions, one of them before the other, and takes it all back.
    const did = () => page.querySelector(".done")?.innerText ?? "";
    const pick = async (name) => {
      const mark = [...page.querySelectorAll("[data-mark]")].find((one) => one.dataset.mark === `node ${name}`);
      mark.focus();
      mark.dispatchEvent(new page.defaultView.KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
      await until(`${name} cannot be restarted`, () => page.querySelector(".card h2")?.innerText === name && button("Restart it now"));
    };
    const restart = async (name) => {
      await pick(name);
      button("Restart it now").click();
      await until(`${name} did not restart`, () => now().includes(`A fault strikes ${name}: Restarted`));
    };
    const before = [now(), page.querySelector(".filters")?.innerText];
    await restart("smf");
    const place = now();
    set(".player .track input", "3", "input");
    await restart("amf");
    if (/smf restarted/.test(did()) || !/What you did later went away/.test(did())) failures.push(`it does not say what went away: ${did()}`);
    button("Undo").click();
    await until("undo does not bring the later action back", () => /smf restarted/.test(did()) && !/amf restarted/.test(did()));
    if (now() !== place) failures.push(`after undo, it is at ${now()} instead of ${place}`);
    button("Undo").click();
    await until("undo does not take the first action back", () => /You did nothing/.test(did()) && button("Undo").disabled);
    if (before[0].split(" ")[0] !== now().split(" ")[0]) failures.push(`after undoing all, it is at ${now()} instead of ${before[0]}`);
    button("Redo").click();
    await until("redo does not do it again", () => /smf restarted/.test(did()) && now() === place);
    button("Undo").click();
    await until("undo does not take it back again", () => /You did nothing/.test(did()));

    // Somebody lets messages on a line go wrong. The fault waits there, and strikes.
    page.querySelector(".phones .entry").click();
    set(".player .track input", "3", "input");
    const n2 = () => [...page.querySelectorAll("[data-line]")].find((one) => /and amf on N2/.test(one.getAttribute("aria-label")));
    await until("the line cannot be reached", () => {
      n2()?.focus();
      return n2()?.tabIndex === 0;
    });
    n2().dispatchEvent(new page.defaultView.KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await until("a line cannot be broken", () => button("Break it"));
    button("Break it").click();
    await until("it does not ask what goes wrong", () => button("Do it"));
    set("[aria-label='Which messages']", "all", "change");
    await until("it does not ask for how long", () => page.querySelector("[aria-label='For how long']"));
    set("[aria-label='For how long']", "", "change");
    await until("it does not say what it does", () =>
      /All messages between \S+ and amf lost from now on/.test(page.querySelector(".break p").innerText));
    button("Do it").click();
    await until("no fault waits on the line", () => page.querySelector(".trap title")?.textContent.startsWith("You set a fault here: all messages"));
    set(".until select", "trouble", "change");
    button("Run until").click();
    await until("the fault does not strike", () => /never arrives/.test(now()));
    // The run is saved with the fault, and opened again.
    const saved = new Promise((resolve) => {
      const { URL } = frame.contentWindow;
      const make = URL.createObjectURL;
      URL.createObjectURL = (blob) => {
        URL.createObjectURL = make;
        resolve(blob.text());
        return make.call(URL, new Blob());
      };
    });
    const strikes = now();
    button("Save").click();
    const file = await saved;
    button("Undo").click();
    await until("the fault is not gone", () => !page.querySelector(".trap") && /You did nothing/.test(did()));

    await choose("mine.run.json", file);
    await until("the saved run does not open", () => page.querySelector(".bar h1")?.innerText === "mine" && button("Run until"));
    if (!/This run was saved/.test(page.querySelector(".notes")?.innerText)) failures.push("it does not say that the run was saved");
    set(".until select", "trouble", "change");
    button("Run until").click();
    await until("the fault is not in the saved run", () => now() === strikes);
    await pick("amf");
    button("Restart it now").click();
    await until("what was saved can be changed", () => /can only be changed after what is in the file/.test(did()));

    // The bar has room for all buttons and the name of a live run at each width, and for all of the name in a wide window.
    button("Open another").click();
    await until("the start page is not there", () => button("Start with nothing"));
    [...page.querySelectorAll("button")].find((one) => one.innerText.startsWith("Phones that attack")).click();
    await until("the scenario with attacks did not start", () => button("Run until"));
    for (const width of [390, 701, 760, 900, 901, 960, 1000, 1001, 1100, 1101, 1200, 1201, 1280, 1440, 1640, 1641]) {
      frame.width = width;
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const { scrollWidth, clientWidth } = page.querySelector(".bar h1");
      const wide = page.documentElement.scrollWidth;
      if (wide > width || clientWidth < (width > 900 ? scrollWidth : 70)) {
        failures.push(`at ${width} px, the page is ${wide} px wide, and the name has ${clientWidth} px and needs ${scrollWidth}`);
      }
    }
    frame.width = 1280;

    // A recording from a stranger is text, whatever it says.
    const attacks = [
      "<img src=/hostile onerror=top.isHarmed=1>",
      // With a backslash, because this function is itself in a script of the page.
      "<script>top.isHarmed=1<\/script>",
      "<a href=javascript:top.isHarmed=1>x</a>",
      '"><svg onload=top.isHarmed=1>',
      "javascript:top.isHarmed=1",
    ];
    const events = attacks.flatMap((text, at) => [
      { id: 2 * at, time_ns: at, node: text, peer: `gnb${text}`, kind: "sent", interface: text, name: text,
        octets: "00", data: { [text]: [text] } },
      { id: 2 * at + 1, time_ns: at, node: `gnb${text}`, peer: text, kind: text, interface: "n2", name: text, cause: 2 * at },
    ]);
    await choose("events.jsonl", events.map((event) => `${JSON.stringify(event)}\n`).join(""));
    await until("the hostile run did not open", () => page.querySelectorAll(".messages .line").length >= events.length);
    const own = page.querySelectorAll("img, script, iframe, a").length;
    for (const [at, text] of attacks.entries()) {
      page.querySelectorAll(".messages .line")[2 * at].click();
      const detail = () => page.querySelector(".detail").innerText;
      await until(`it does not show ${text} as text`, () =>
        detail().includes(`${text} sends ${text} to gnb${text}`) && detail().includes(JSON.stringify(text)));
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
    if (page.querySelectorAll("img, script, iframe, a").length !== own || page.querySelector("[onload], [onerror]")) {
      failures.push("text of a run became a part of the page");
    }
    if (window.isHarmed) failures.push("text of a run ran as a script");
    // The worker that reads a run has the policy of the page. One from a file would have none.
    const { Blob, URL, Worker } = frame.contentWindow;
    const workers = [];
    frame.contentWindow.Worker = class extends Worker {
      constructor(address, options) {
        super(address, options);
        workers.push(String(address));
      }
    };
    await choose("events.jsonl", `${JSON.stringify(events[0])}\n`);
    await until("the run did not open", () => page.querySelectorAll(".messages .line").length === 1);
    if (workers.length === 0 || !workers.every((one) => one.startsWith("blob:"))) failures.push(`the policy does not cover ${workers}`);
    // Whatever runs in such a worker cannot get out. The second address is the same server, but another origin.
    const tries = `const tried = async (what) => { try { await what(); return "worked"; } catch { return "blocked"; } };
      postMessage([await tried(() => fetch("${location.origin}/console/example/manifest.json")),
        await tried(() => fetch("http://localhost:${location.port}/", { mode: "no-cors" })), await tried(() => eval("1"))]);`;
    const worker = new Worker(URL.createObjectURL(new Blob([tries], { type: "text/javascript" })), { type: "module" });
    const found = await new Promise((resolve) => (worker.onmessage = ({ data }) => resolve(String(data))));
    if (found !== "worked,blocked,blocked") failures.push(`in a worker of the page, own files, other origins and eval: ${found}`);
    frame.contentWindow.Worker = Worker;
    // A list in the detail that has no end in the file has one in the page.
    const at = { time_ns: 0, node: "amf" };
    const lost = Array.from({ length: 5000 }, (_, nth) => ({ ...at, id: nth + 3, cause: 0, kind: "sent", peer: "smf", name: "Ask" }));
    const waits = [{ ...at, id: 0, kind: "started" }, { ...at, id: 1, cause: 0, kind: "timer_set", name: "Retry" },
      { ...at, id: 2, kind: "started", node: "smf" }, ...lost,
      { ...at, id: 9000, time_ns: 5, cause: 1, kind: "timer_expired", name: "Retry" }];
    await choose("events.jsonl", waits.map((event) => `${JSON.stringify(event)}\n`).join(""));
    await until("the run with lost messages did not open", () => page.querySelector(".messages .line"));
    page.querySelector("[role=listbox]").dispatchEvent(new frame.contentWindow.KeyboardEvent("keydown", { key: "End", bubbles: true }));
    await until("the last event is not chosen", () => /The timer Retry of amf runs out/.test(page.querySelector(".detail h2")?.innerText));
    const steps = page.querySelectorAll(".detail .step").length;
    if (steps > 50 || !page.querySelector(".detail").innerText.includes("And 4,970 other messages.")) failures.push(`the detail shows ${steps} steps`);
    // What repeats also opens as the last line in sight, below eight others.
    const ranOut = Array.from({ length: 20 }, (_, nth) => ({ ...at, id: nth, time_ns: nth >> 1, cause: nth ? nth - 1 : undefined,
      kind: nth % 2 ? "timer_expired" : "timer_set", name: "Report" }));
    const reports = Array.from({ length: 9 }, (_, nth) => ({ ...at, id: nth + 20, time_ns: 10, cause: nth + 19, kind: "note", name: `Go on ${nth}` }));
    await choose("events.jsonl", [...ranOut, ...reports].map((event) => `${JSON.stringify(event)}\n`).join(""));
    await until("the run with a timer that repeats did not open", () => page.body.innerText.includes("19 events"));
    page.querySelector("[role=listbox]").dispatchEvent(new frame.contentWindow.KeyboardEvent("keydown", { key: "End", bubbles: true }));
    const ninth = () => page.querySelectorAll(".detail ol .step")[8];
    await until("the ninth cause is not a timer that repeats", () => /ran out 10 times/.test(ninth()?.innerText));
    ninth().click();
    await until("what repeats does not open as the last line", () =>
      page.activeElement === ninth() && !/ times/.test(ninth().innerText) && /Report/.test(ninth().innerText));
    // Writing this in hexadecimal would take the page a long time.
    await choose("events.jsonl", `${JSON.stringify({ id: 0, time_ns: 0, node: "amf", kind: "sent", octets: "00".repeat(1_000_001) })}\n`);
    await until("the run with a long message did not open", () => page.querySelectorAll(".messages .line").length === 1);
    page.querySelector(".messages .line").click();
    await until("the long message is not shown", () => page.querySelector(".detail").innerText.includes("1,000,001 octets"));
    if (button("Copy")) failures.push("a message of any length can be copied");
    // What cannot be shown ends in a sentence and with a page that still works.
    const refuses = (why) => until(`it does not say ${why}`, () => why.test(page.querySelector(".problem")?.innerText));
    await choose("events.jsonl", `${JSON.stringify({ ...events[0], name: "A".repeat(3_000_000) })}\n`);
    await refuses(/a name with 3,000,000 characters/);
    const example = new Uint8Array(await (await fetch("/console/example/events.parquet")).arrayBuffer());
    await choose("events.parquet", example.fill(255, 4, 4000));
    await refuses(/events\.parquet is damaged or was cut short/);
    await choose("scenario.yaml", "#".repeat(2_000_000), 0);
    await refuses(/scenario\.yaml is too large for a scenario/);
    button("Open the example").click();
    await until("the example did not open after that", () => button("Play"));
    // Somebody who does not know the names finds out here, with the keyboard too.
    const amf = "Access and Mobility Management Function";
    button("What is what").click();
    const legend = page.querySelector("dialog[open]");
    await until("the parts of the network are not explained", () => legend?.innerText.includes(amf));
    legend.scrollTo(0, legend.scrollHeight);
    legend.close();
    frame.height = 400;
    button("What is what").click();
    await until("the explanations do not begin at their beginning", () =>
      legend.scrollHeight > legend.clientHeight && legend.scrollTop === 0 && page.activeElement === legend);
    legend.close();
    frame.height = 800;
    const mark = page.querySelector('[data-mark="node amf"]');
    if (!mark?.querySelector("title").textContent.includes(amf)) failures.push("pointing at the AMF does not say what it is");
    mark?.dispatchEvent(new frame.contentWindow.KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await until("the window of the AMF does not say what it is", () => page.querySelector(".card")?.innerText.includes(amf));
    page.querySelector(".node.phone").dispatchEvent(new frame.contentWindow.KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await until("the window of a phone does not say what it is", () => /Any device with a SIM/.test(page.querySelector(".card")?.innerText));
  } catch (error) {
    failures.push(error.message);
  }
  await fetch("/report", { method: "POST", body: JSON.stringify({ failures }) });
}

let release;
const released = new Promise((resolve) => (release = resolve));
const { error, failures = [] } = await openPage({
  file: async (path) => {
    if (path === "/") return `<!doctype html><title>Test</title><body><script type="module">(${visit})()</script>`;
    if (path.endsWith("/faults.yaml")) await released;
    return readFile(join(site, path.endsWith("/") ? `${path}index.html` : path));
  },
  keep: async () => release(),
  profile,
});
if (error) failures.push(error);
for (const problem of failures) console.error(`error: ${problem}`);
if (failures.length === 0) console.log("The console runs a network in a browser.");
process.exit(failures.length === 0 ? 0 : 1);
