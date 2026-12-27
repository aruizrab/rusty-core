// The page: starts the real core, lets the scene show what it did, and runs it again with what the visitor breaks.
// control.js, run.js and faults.js are those of site/, and docs/landing-page.md says how they work.

import { readEvents, readHello, runToEnd } from "./control.js";
import { losing, restarting, withFaults } from "./faults.js";
import { cut, Dots, fingerprint, Tape } from "./pictures.js";
import { Player } from "./play.js";
import { Run, title } from "./run.js";
import { Scene } from "./scene.js";

const get = (id) => document.getElementById(id);
const isStill = matchMedia("(prefers-reduced-motion: reduce)").matches;
const [live, stage, own, twice, labels] = ["live", "stage", "own", "twice", "labels"].map(get);

let scene;
try {
  // `?quality=1` draws one point per pixel, whatever the device can do. Tests use it.
  scene = new Scene(get("scene"), Number(new URLSearchParams(location.search).get("quality")));
  scene.isStill = isStill;
} catch (error) {
  console.info(`The scene is not drawn: ${error.message}`);
  document.documentElement.classList.add("flat");
}

// ---- The core ----

let core;
let source;
let faults = [];
let selected;
let isBusy = true;
let isMeasuring = false;
/** Whether the network has played, which it does by itself once. */
let hasPlayed = false;
/** The run on the first disc, with its fingerprint. */
let first;

const player = new Player(scene, () => show(), isStill);
const tape = new Tape(get("reel"), get("lanes"), get("row"), title);

async function load(path, kind) {
  const answer = await fetch(path);
  if (!answer.ok) throw new Error(`${path}: ${answer.status}`);
  return answer[kind]();
}

const eventsOf = async (scenario) => (await runToEnd(core, scenario)).flatMap(readEvents);

/** The run that the build recorded with the same core: answers of it, each after its length. */
async function loadRecording() {
  const content = await load("./recorded.bin", "arrayBuffer");
  const events = [];
  for (let at = 0; at < content.byteLength; ) {
    const length = new DataView(content).getUint32(at);
    events.push(...readEvents(new Uint8Array(content, at + 4, length)));
    at += 4 + length;
  }
  return events;
}

/** Writes a text, of which every second part is bold. */
function write(node, ...parts) {
  node.replaceChildren(...parts.map((part, i) => (i % 2 ? Object.assign(document.createElement("b"), { textContent: part }) : part)));
}

async function start() {
  let events;
  try {
    source = await load("./network.yaml", "text");
    const { Core } = await import("./core/core.js");
    core = new Core();
    const { version } = readHello(await core.call("Hello"));
    // The first run warms the browser up, so the second one says how fast the core is.
    await eventsOf(source);
    // Drawing would take its share of the time.
    isMeasuring = true;
    const begun = performance.now();
    events = await eventsOf(source);
    const took = Math.max(Math.round(performance.now() - begun), 1);
    isMeasuring = false;
    write(get("proof"), "It already runs in this page. Your device just simulated ", "45 seconds", " of a 5G network in ", `${took} ms`, ".");
    get("origin").textContent = `Rusty Core ${version}, compiled for your browser. Nothing leaves this page.`;
  } catch (error) {
    core?.close();
    core = undefined;
    events = await loadRecording().catch(() => undefined);
    write(get("proof"), events ? "Your browser could not start it, so this page plays a recording of the same core." : "It did not start. Please reload the page.");
    get("origin").textContent = events
      ? `This is a recording, because the core did not start here (${error.message}). You cannot break it.`
      : `The core did not start: ${error.message}`;
    for (const id of ["again", "other"]) get(id).disabled = true;
  }
  isBusy = isMeasuring = false;
  if (!events) return show();
  scene?.ignite();
  open(new Run(events));
}

function open(run, played = 0) {
  player.open(run, played);
  tape.show(run);
  first = undefined;
}

/** Runs the network with these faults, and goes on after `from` steps of it. */
async function change(next, from) {
  if (isBusy || !core) return;
  isBusy = true;
  show();
  try {
    const run = new Run(await eventsOf(withFaults(source, next)));
    faults = next;
    open(run, from(run));
    player.play();
  } catch (error) {
    get("origin").textContent = `The core did not run this: ${error.message}`;
  } finally {
    isBusy = false;
    show();
  }
}

/** The next message that a node sends or gets. After the end, it is the first one. */
function nextOf(node) {
  const { run, played, isOver } = player;
  const fits = (step) => step.kind === "message" && !step.lost && [step.from, step.to].includes(node);
  return run?.steps.slice(isOver ? 0 : played).find(fits);
}

function add(fault) {
  const { played, isOver } = player;
  if (faults.some((other) => JSON.stringify(other) === JSON.stringify(fault))) return;
  // All before the fault stays as it was, so it goes on where it is.
  const later = (run) => Math.max(run.steps.findIndex(({ time }) => time >= fault.at * 1e6), 0);
  change([...faults, fault], isOver || played === 0 ? later : () => played);
}

// ---- The desk next to the network ----

const INTERFACES = { n1: "N1", radio: "radio", n2: "N2", n3: "N3", n4: "N4", n6: "N6", xn: "Xn" };
const nameOf = (on) => INTERFACES[on] ?? on[0].toUpperCase() + on.slice(1);

/** What is on the screen now: where, and what happens. */
function tell() {
  const { run, step, isPlaying, isStepping, isOver } = player;
  if (isOver && !isPlaying && !isStepping) return [`${run.steps.length} messages, ${run.events.length.toLocaleString("en")} events`, run.ending];
  if (!step) return ["One phone, two base stations (gNBs) and a whole core", "Press play, and follow each message."];
  if (step.kind !== "message") return [title(step.node), step.says.join(" ")];
  return [`${title(step.from)} to ${title(step.to)} (${nameOf(step.on)})`, [`${step.name}.`, ...step.says].join(" ")];
}

function show() {
  const { run, step, isPlaying, isOver, played } = player;
  const can = run !== undefined && !isBusy;
  if (run) [get("message").textContent, get("says").textContent] = tell();
  get("says").classList.toggle("trouble", Boolean(step?.trouble));
  const play = get("play");
  play.disabled = !can;
  play.classList.toggle("runs", isPlaying);
  play.setAttribute("aria-label", isPlaying ? "Pause" : isOver ? "Play again" : "Play");
  get("play-icon").setAttribute("d", isPlaying ? "M6 4h4v16H6zM14 4h4v16h-4z" : "M7 4l13 8-13 8z");
  get("back").disabled = !can || played === 0;
  get("step").disabled = !can || isOver;
  const position = get("position");
  position.disabled = !can;
  position.max = run?.steps.length ?? 0;
  position.value = played;
  position.setAttribute("aria-valuetext", `${played} of ${run?.steps.length ?? 0} messages`);
  get("clock").textContent = `${((step?.time ?? 0) / 1e9).toFixed(3)} s`;

  const next = selected && nextOf(selected);
  get("restart").disabled = !can || !core || !selected;
  get("lose").disabled = !can || !core || !next;
  get("repair").disabled = !can || faults.length === 0;
  if (!selected) get("target").textContent = "Tap a function or a gNB in the picture to break it.";
  else if (next) get("target").textContent = `Next for ${title(selected)}: ${next.name}.`;
  else get("target").textContent = `${title(selected)} has no message left in this run.`;
  for (const label of labels.querySelectorAll("button")) label.setAttribute("aria-pressed", label.dataset.name === selected);
}

const hold = () => player.isPlaying && player.pause();
get("play").onclick = () => {
  hasPlayed = true;
  if (player.isPlaying) player.pause();
  else player.play();
};
get("back").onclick = () => {
  hold();
  player.goTo(player.played - 1);
};
get("step").onclick = () => {
  hasPlayed = true;
  hold();
  player.next();
};
get("position").oninput = ({ target }) => {
  const wanted = Number(target.value);
  hold();
  player.goTo(wanted);
};
get("speed").oninput = ({ target }) => {
  // From x0.1 to x5, where the same distance always means as many times faster.
  const speed = 0.1 * 50 ** (target.value / 100);
  player.speed = Math.abs(speed - 1) < 0.03 ? 1 : speed;
  const text = `x${Number(player.speed.toFixed(player.speed < 1 ? 2 : 1))}`;
  get("pace").textContent = text;
  target.setAttribute("aria-valuetext", text);
};
get("restart").onclick = () => add(restarting(player.run, player.played, selected));
get("lose").onclick = () => add(losing(player.run, nextOf(selected)));
get("repair").onclick = () => change([], () => 0);

for (const name of scene?.names() ?? []) {
  const isPlain = ["phone-1", "internet", "nssf"].includes(name);
  const label = document.createElement(isPlain ? "div" : "button");
  label.className = "label";
  label.classList.toggle("plain", isPlain);
  label.classList.toggle("idle", name === "nssf");
  label.dataset.name = name;
  // This scenario has one slice, so nobody asks the NSSF, and the core leaves it out.
  label.append(Object.assign(document.createElement("span"), { textContent: name === "nssf" ? "NSSF, not used" : title(name) }));
  if (!isPlain) {
    label.type = "button";
    label.onclick = () => {
      selected = selected === name ? undefined : name;
      scene.selected = selected;
      show();
    };
  }
  labels.append(label);
}

// ---- The other parts ----

let isCutting = false;
/** A checksum with room for the ends of lines. */
const inParts = (sum) => sum.match(/.{8}/g).join(" ");
let shownDiscs = [];

/** Shows how a disc is cut. */
function turn(canvas, events) {
  if (isStill) return cut(canvas, events);
  const { promise, resolve } = Promise.withResolvers();
  const begun = performance.now();
  const next = (now) => {
    const part = Math.min(Math.max((now - begun) / 1400, 0), 1);
    cut(canvas, events, part);
    if (part < 1) requestAnimationFrame(next);
    else resolve();
  };
  requestAnimationFrame(next);
  return promise;
}

/** Runs the network again, with this seed or with the same one, and compares both runs. */
async function compare(seed) {
  if (isCutting || !player.run) return;
  isCutting = true;
  for (const id of ["again", "other"]) get(id).disabled = true;
  const verdict = get("verdict");
  try {
    if (!first) {
      const { events } = player.run;
      const sum = await fingerprint(events);
      shownDiscs = [events];
      cut(get("disc-two"));
      get("hash-two").textContent = "Second run";
      await turn(get("disc-one"), events);
      get("hash-one").textContent = `First run ${inParts(sum)}`;
      // Unless the visitor broke something meanwhile.
      if (player.run.events === events) first = { events, sum };
    }
    if (!core) return void (verdict.textContent = "This is a recording, so it cannot run again here.");
    if (!first) return;
    const scenario = withFaults(source, faults);
    const again = await eventsOf(seed === undefined ? scenario : scenario.replace(/^seed: .*$/m, `seed: ${seed}`));
    const sum = await fingerprint(again);
    shownDiscs[1] = again;
    await turn(get("disc-two"), again);
    get("hash-two").textContent = `${seed === undefined ? "Second run" : `Seed ${seed}`} ${inParts(sum)}`;
    const count = again.length.toLocaleString("en");
    if (seed !== undefined) verdict.textContent = `Seed ${seed} gives another run, with ${count} events. It repeats just as exactly.`;
    else if (sum === first?.sum) verdict.textContent = `The same. All ${count} events are equal to the last byte, and so is their SHA-256.`;
    else verdict.textContent = first ? "The two runs differ. That is a bug, so please report it." : "You changed the network meanwhile. Run it again.";
  } catch (error) {
    verdict.textContent = `The core did not run this: ${error.message}`;
  } finally {
    isCutting = false;
    for (const id of ["again", "other"]) get(id).disabled = !core;
  }
}
let seed = 1;
get("again").onclick = () => compare();
get("other").onclick = () => compare((seed += 1));

const dots = new Dots(get("dots"));
let areDiscsSeen = false;

get("copy").onclick = async ({ target }) => {
  const isDone = await navigator.clipboard.writeText(get("commands").textContent).then(() => true, () => false);
  if (!isDone) getSelection().selectAllChildren(get("commands"));
  target.textContent = isDone ? "Copied" : "Selected, now copy them";
  setTimeout(() => (target.textContent = "Copy the commands"), 2500);
};

// ---- Scrolling, touching and drawing ----

/** How far down the page the network begins. */
let liveTop = 1;

/** Scrolls slowly enough to see how the name turns into the network. */
function glideTo(top) {
  if (isStill || !scene) return scrollTo(0, top);
  const [from, begun] = [scrollY, performance.now()];
  const own = new AbortController();
  for (const kind of ["wheel", "touchstart", "keydown"]) addEventListener(kind, () => own.abort(), { signal: own.signal, passive: true });
  const next = (now) => {
    if (own.signal.aborted) return;
    const t = Math.min(Math.max((now - begun) / 2600, 0), 1);
    scrollTo(0, from + (top - from) * (t < 0.5 ? 2 * t * t : 1 - 2 * (1 - t) ** 2));
    if (t < 1) requestAnimationFrame(next);
    else own.abort();
  };
  requestAnimationFrame(next);
}
get("try").onclick = (event) => {
  event.preventDefault();
  glideTo(liveTop);
};

let measured = "";
function measure() {
  const canvas = get("scene");
  const [w, h] = [canvas.clientWidth, canvas.clientHeight];
  const hook = document.querySelector(".hook");
  const desk = document.querySelector(".desk");
  // The page also grows for other reasons, which do not matter here.
  const now = [w, h, hook.offsetTop, live.offsetHeight, desk.offsetTop, get("top").offsetHeight].join();
  if (now === measured) return;
  measured = now;
  liveTop = get("top").offsetHeight;
  cut(get("disc-one"), shownDiscs[0]);
  cut(get("disc-two"), shownDiscs[1]);
  dots.resize();
  if (!scene || !w) return;
  const isWide = w >= 900;
  const below = get("live-title").offsetHeight;
  scene.resize(w, h, {
    name: w > h * 1.25 ? [w * 0.46, h * 0.14, w * 0.5, h * 0.72] : [14, 20, w - 28, Math.max(hook.offsetTop + 50, 160)],
    network: isWide ? [24, below * 0.7, stage.offsetWidth - 48, live.offsetHeight - below * 0.7 - 30] : [4, below + 16, w - 8, desk.offsetTop - below - 24],
    end: isWide ? [w * 0.6, h * 0.3, w * 0.38, h * 0.6] : [10, h * 0.42, w - 20, h * 0.5],
  });
}
new ResizeObserver(measure).observe(document.documentElement);
addEventListener("resize", measure);

let wayOfFinger = 0;
for (const place of [get("top"), stage]) {
  place.addEventListener("pointerdown", () => (wayOfFinger = 0));
  place.addEventListener("pointermove", ({ clientX, clientY, movementX, movementY }) => {
    wayOfFinger += Math.hypot(movementX, movementY);
    scene?.rub(clientX, clientY);
  });
  place.addEventListener("click", ({ target, clientX, clientY }) => {
    if (!target.closest("a, button") && wayOfFinger < 12) scene?.strike(clientX, clientY);
  });
}

/** Whether a part of the page is on the screen, and not only in its outer `margin`, a share of the height. */
function isSeen(node, margin = 0) {
  const { top, bottom } = node.getBoundingClientRect();
  return top < innerHeight * (1 - margin) && bottom > innerHeight * margin;
}

let before;
function draw(now) {
  requestAnimationFrame(draw);
  if (isMeasuring) return;
  const passed = Math.min((now - (before ?? now)) / 1000, 1);
  before = now;
  const step = Math.min(passed, 0.1);

  const isWatched = scrollY > liveTop - innerHeight * 0.3 && isSeen(live) && !isSeen(twice, 0.45);
  if (isWatched) player.advance(step);
  if (isWatched && !hasPlayed && !isStill && player.run && scrollY > liveTop - 60) {
    hasPlayed = true;
    player.play();
  }
  if (!areDiscsSeen && player.run && isSeen(twice, 0.3)) {
    areDiscsSeen = true;
    compare();
  }
  if (dots.passed < Dots.SECONDS && isSeen(get("scale"), 0.3)) {
    dots.passed = isStill ? Dots.SECONDS : dots.passed + step;
    dots.show();
    get("count").textContent = dots.count.toLocaleString("en");
  }

  // Other parts of the page cover the scene completely.
  const isEnding = isSeen(own);
  if (!scene || (!isEnding && twice.getBoundingClientRect().top <= 0)) return;
  scene.isEnding = isEnding;
  // On a phone the core stays below the text while that scrolls away.
  const open = document.querySelector(".window").getBoundingClientRect();
  scene.shift = innerWidth < 900 ? 0.67 * 2 - ((open.top + open.height * 0.5) / get("scene").clientHeight) * 2 : 0;
  scene.morph = Math.min(Math.max(scrollY / liveTop, 0), 1);
  scene.frame(passed);
  document.documentElement.classList.add("drawn");
  const areOn = !isEnding && scene.morph > 0.93;
  labels.classList.toggle("on", areOn);
  if (!areOn) return;
  for (const label of labels.children) {
    const [x, y] = scene.project(scene.over(label.dataset.name));
    label.style.transform = `translate(${x.toFixed(1)}px, ${y.toFixed(1)}px) translate(-50%, -62%)`;
  }
}

measure();
document.fonts.ready.then(measure);
show();
requestAnimationFrame(draw);
start();
