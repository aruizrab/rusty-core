// The page: starts the real core from docs/browser.md, lets the scene show what it did, and runs it again with what the visitor breaks.
// docs/landing-page.md says how the parts work together.

import { readEvents, readHello, runToEnd } from "./control.js";
import { losing, nextOn, restarting, struckBy, withFaults } from "./faults.js";
import { cut, Dots, fingerprint, Tape } from "./pictures.js";
import { Player } from "./player.js";
import { Run, title } from "./run.js";
import { NODES, Scene } from "./scene.js";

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

/** After this time without an answer, the visitor may watch a recording instead. */
const PATIENCE = 8_000;

/** What core.js gives, once it has loaded. Without it, the page still has its recording. */
let Core;
/** The core, or nothing if it has not started, or if a recording is shown instead. */
let core;
/** The scenario without faults, or nothing if it did not load yet. */
let source;
/** The request for it, unless it failed. */
let coming;
let faults = [];
/** The node that the visitor chose to break. */
let selected;
/** What is under way: starting the core, or running the scenario again. */
let isBusy = false;
/** Whether the core shows how fast it is. Drawing would take its share of the time. */
let isMeasuring = false;
/** Whether the network has played, which it does by itself once. */
let hasPlayed = false;
/** The run on the first disc, with its fingerprint. */
let first;
let areDiscsSeen = false;

const player = new Player(scene, () => show(), isStill);
const tape = new Tape(get("reel"), get("lanes"), get("row"), title);

async function load(path, kind) {
  const answer = await fetch(path);
  if (!answer.ok) throw new Error(`${path}: ${answer.status}`);
  return answer[kind]();
}

const scenarioNow = () => (source === undefined ? "" : withFaults(source, faults));
const simulate = async (live, scenario) => new Run((await runToEnd(live, scenario)).flatMap(readEvents));

/** The run that the build recorded with the same core: answers of it, each after its length. */
async function loadRecording() {
  const content = await load("./recorded.bin", "arrayBuffer");
  const view = new DataView(content);
  const events = [];
  for (let at = 0; at < content.byteLength; ) {
    const length = view.getUint32(at);
    events.push(...readEvents(new Uint8Array(content, at + 4, length)));
    at += 4 + length;
  }
  return new Run(events);
}

/** Waits for the scenario, with one request for all who need it. */
function loadScenario() {
  if (source !== undefined) return Promise.resolve();
  coming ??= load("./network.yaml", "text").then(
    (text) => {
      source = text;
      show();
    },
    (error) => {
      coming = undefined;
      throw error;
    },
  );
  return coming;
}

async function loadCore() {
  // If the first request fails only now, there is a second one.
  [{ Core }] = await Promise.all([import("./core/core.js"), loadScenario().catch(loadScenario)]);
}

/** Says where the run comes from. On small screens, only if it is not what everybody expects. */
function tellOrigin(text, isUsual = false) {
  get("origin").textContent = text;
  get("origin").parentElement.classList.toggle("usual", isUsual);
}

/** Resolves once the visitor gives up waiting for the core. */
function givenUp() {
  const button = get("give-up");
  const timer = setTimeout(() => (button.hidden = false), PATIENCE);
  const promise = new Promise((resolve) => (button.onclick = () => resolve()));
  return { promise, end: () => { clearTimeout(timer); button.hidden = true; } };
}

/** Writes a text, of which every second part is bold. */
function write(node, ...parts) {
  node.replaceChildren(...parts.map((part, i) => (i % 2 ? Object.assign(document.createElement("b"), { textContent: part }) : part)));
}

let started;
/** Starts the core, once. */
const start = () => (started ??= startCore());

async function startCore() {
  isBusy = true;
  get("proof").textContent = "It is starting in this page.";
  tellOrigin("Loading the core into this page.");
  show();
  const waiting = givenUp();
  let isWanted = true;
  let live;
  let run;
  try {
    if (new URLSearchParams(location.search).has("recorded")) throw new Error("the address asks for the recording");
    const running = (async () => {
      await loadCore();
      // The visitor may have given up in the meantime.
      if (!isWanted) return;
      live = new Core();
      const { version } = readHello(await live.call("Hello"));
      // The first run warms the browser up, so the second one says how fast the core is.
      await simulate(live, source);
      if (!isWanted) return;
      isMeasuring = true;
      const begun = performance.now();
      const answers = await runToEnd(live, source);
      return { version, took: performance.now() - begun, first: new Run(answers.flatMap(readEvents)) };
    })();
    const result = await Promise.race([running, waiting.promise]);
    if (!result) throw new Error("it took too long");
    core = live;
    run = result.first;
    const took = `${Math.max(Math.round(result.took), 1)} ms`;
    write(get("proof"), "It already runs in this page. Your device just simulated ", "45 seconds", " of a 5G network in ", took, ".");
    tellOrigin(`Rusty Core ${result.version} runs in this page. Nothing leaves your browser.`, true);
  } catch (error) {
    isWanted = false;
    live?.close();
    // The console needs the core too, so the button for the recording takes its place.
    get("try").classList.add("main");
    if (document.activeElement === get("console")) get("try").focus();
    get("console").hidden = true;
    run = await loadRecording().catch(() => undefined);
    get("proof").textContent = run ? "The core did not start here, so this page plays a recording of it." : "It did not start. Please reload the page.";
    tellOrigin(run
      ? `This is a recording of the same run, because the core did not start here (${error.message}). You can play it, but not change it.`
      : `The core did not start: ${error.message}. The recording did not load either. Please reload the page.`);
  } finally {
    waiting.end();
    isBusy = isMeasuring = false;
  }
  if (run) {
    scene?.ignite();
    open(run);
  }
  show();
}

function open(run, played = 0) {
  first = undefined;
  areDiscsSeen = false;
  tape.show(run);
  player.open(run, played);
}

/** Runs the network with these faults, and goes on after `from` steps of it. */
async function change(next, from) {
  if (isBusy || !core) return;
  isBusy = true;
  show();
  try {
    const run = await simulate(core, withFaults(source, next));
    faults = next;
    forgetDataset();
    open(run, from(run));
    player.play();
  } catch (error) {
    tellOrigin(`The core did not run this: ${error.message}`);
  } finally {
    isBusy = false;
    show();
  }
}

function add(fault) {
  const { played, isOver } = player;
  // Pressed again at the same moment, a restart would be the same one.
  if (faults.some((other) => fault.do === "restart" && other.at === fault.at && other.who === fault.who)) return;
  // All before the fault stays as it was, so it goes on where it is.
  const later = (run) => Math.max(run.steps.findIndex(({ time }) => time >= fault.at * 1e6), 0);
  change([...faults, fault], isOver || played === 0 ? later : () => played);
}

/** What a fault does in this run. One that comes later in the run can miss its message because of another. */
function describe(fault, index) {
  const time = `${(fault.at / 1e3).toFixed(3)} s`;
  if (fault.do === "restart") return `${title(fault.who)} restarts at ${time}`;
  const ends = `from ${title(fault.who.from)} to ${title(fault.who.to)}`;
  const struck = struckBy(player.run, index);
  return struck
    ? `“${struck.name}” ${ends} is lost at ${time}`
    : `no message ${ends} is lost at ${time} any more, because the run is another one now`;
}

// ---- The desk next to the network ----

const INTERFACES = { n1: "N1", radio: "radio", n2: "N2", n3: "N3", n4: "N4", n6: "N6", n9: "N9", xn: "Xn" };
const nameOf = (on) => INTERFACES[on] ?? on[0].toUpperCase() + on.slice(1);

/** What is on the screen now: where, and what happens. */
function tell() {
  const { run, step, isPlaying, isStepping, isOver } = player;
  if (isOver && !isPlaying && !isStepping) return [`${run.steps.length} messages, ${run.events.length.toLocaleString("en")} events`, run.ending];
  if (!step) return ["One phone, two base stations (gNBs) and a whole core", "Press play, and follow each message."];
  if (step.kind !== "message") return [title(step.node), step.says.join(" ")];
  return [`${title(step.from)} to ${title(step.to)} (${nameOf(step.on)})`, [`${step.name}.`, ...step.says].join(" ")];
}

/** A control that lost the keyboard focus because it was disabled. It gets it back once it can be used again. */
let unfocused;

function keepFocus(focused) {
  if (focused.disabled) unfocused = focused;
  if (!unfocused || isBusy) return;
  const target = unfocused.disabled ? get("play") : unfocused;
  // Unless the visitor went on to something else.
  if ([document.body, unfocused].includes(document.activeElement)) target.focus({ preventScroll: true });
  unfocused = undefined;
}

function show() {
  const focused = document.activeElement;
  const { run, step, isPlaying, isOver, played } = player;
  const can = run !== undefined && !isBusy;
  if (run) {
    const [message, says] = tell();
    get("message").textContent = message;
    // Screen readers say it when it changes, and only then.
    if (get("says").textContent !== says) get("says").textContent = says;
  } else get("says").textContent = isBusy ? "The core is starting." : started ? "The core did not start." : "Press play to start the core. It downloads a few megabytes.";
  get("says").classList.toggle("trouble", Boolean(step?.trouble));
  const play = get("play");
  // Before the start, it starts the core.
  play.disabled = started !== undefined && !can;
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

  const next = selected && run && nextOn(run, played, [selected]);
  get("restart").disabled = !can || !core || !selected;
  // At the start and at the end of a run there is nothing to break, so the restart comes later or earlier.
  const isElsewhere = selected && run && (isOver || played === 0);
  get("restart").textContent = isElsewhere ? `Restart it at ${Math.round(restarting(run, played, selected).at / 1e3)} s` : "Restart it";
  get("lose").disabled = !can || !core || !next;
  get("repair").disabled = !can || faults.length === 0;
  get("faults").textContent = faults.length === 0 ? "" : `Broken: ${faults.map(describe).join("; ")}.`;
  for (const id of ["break", "take"]) get(id).hidden = run !== undefined && !core;
  get("record").disabled = isBusy;
  for (const id of ["again", "other"]) get(id).disabled = !can || !core;
  // Without the scenario, there is nothing to read or save yet.
  get("file").hidden = source === undefined;
  if (get("scenario").textContent !== scenarioNow()) get("scenario").textContent = scenarioNow();
  if (!selected) get("target").textContent = "Choose a function or a gNB to break it.";
  else if (next) get("target").textContent = `Next for ${title(selected)}: ${next.name}.`;
  else get("target").textContent = `${title(selected)} has no message left in this run.`;
  for (const label of labels.querySelectorAll("button")) label.setAttribute("aria-pressed", label.dataset.name === selected);
  keepFocus(focused);
}

const hold = () => player.isPlaying && player.pause();
get("play").onclick = async () => {
  hasPlayed = true;
  if (!player.run) await start();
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
get("lose").onclick = () => add(losing(player.run, nextOn(player.run, player.played, [selected])));
get("repair").onclick = () => change([], () => 0);

for (const name of NODES) {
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
      if (scene) scene.selected = selected;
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
  const begun = performance.now();
  return new Promise((resolve) => {
    const next = (now) => {
      const part = Math.min(Math.max((now - begun) / 1400, 0), 1);
      cut(canvas, events, part);
      if (part < 1) requestAnimationFrame(next);
      else resolve();
    };
    requestAnimationFrame(next);
  });
}

/** Runs the network again, with this seed or with the same one, and compares both runs. */
async function compare(seed) {
  if (isCutting || !player.run) return;
  isCutting = true;
  // Not `disabled`, which would take the keyboard focus away.
  for (const id of ["again", "other"]) get(id).setAttribute("aria-disabled", true);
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
    const { events: again } = await simulate(core, seed === undefined ? scenario : scenario.replace(/^seed: .*$/m, `seed: ${seed}`));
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
    for (const id of ["again", "other"]) get(id).setAttribute("aria-disabled", false);
  }
}
/** The seed of the scenario is 1. */
let seed = 1;
get("again").onclick = () => compare();
get("other").onclick = () => isCutting || compare((seed += 1));

const dots = new Dots(get("dots"));
get("copy").onclick = async ({ target }) => {
  const isDone = await navigator.clipboard.writeText(get("commands").textContent).then(() => true, () => false);
  if (!isDone) getSelection().selectAllChildren(get("commands"));
  target.textContent = isDone ? "Copied" : "Selected, now copy them";
  setTimeout(() => (target.textContent = "Copy the commands"), 2500);
};

// ---- Files ----

const addresses = new Map();

function offer(link, content, name) {
  URL.revokeObjectURL(addresses.get(link));
  addresses.set(link, URL.createObjectURL(content));
  link.href = addresses.get(link);
  link.download = name;
}

/** Stops the recording that is under way, if there is one. */
let recording;

/** The dataset is one of a scenario that has changed. */
function forgetDataset() {
  if (recording) recording.abort(new Error("The network has changed, so the recording stopped. You can record it again."));
  else fill();
}

/** Shows something about the dataset. If that takes away what has the keyboard focus, the button for recording gets it. */
function fill(...content) {
  const isFocused = get("dataset").contains(document.activeElement);
  get("dataset").replaceChildren(...content);
  if (isFocused) get("record").focus({ preventScroll: true });
}

async function record() {
  if (get("record").getAttribute("aria-disabled") === "true") return;
  recording = new AbortController();
  const { signal } = recording;
  const stopped = new Promise((_, reject) => signal.addEventListener("abort", () => reject(signal.reason)));
  const timer = setTimeout(() => {
    const stop = Object.assign(document.createElement("button"), { type: "button", textContent: "Stop waiting" });
    stop.onclick = () => recording.abort(new Error("Stopped. You can try it again."));
    fill("This takes long, maybe because a file does not arrive. ", stop);
  }, PATIENCE);
  // Not `disabled`, which would take the keyboard focus away.
  get("record").setAttribute("aria-disabled", true);
  fill("Recording the run.");
  try {
    await Promise.race([loadCore(), stopped]);
    const { checksum, file } = await Core.record({ scenario: scenarioNow() }, { signal });
    const link = document.createElement("a");
    link.textContent = `Save the dataset (${(file.size / 1e6).toFixed(1)} MB)`;
    offer(link, file, "rusty-core-dataset.tar");
    const sum = Object.assign(document.createElement("code"), { textContent: checksum });
    const text = "SHA-256 of its manifest. Record it again, and it is the same: ";
    fill(link, document.createElement("br"), text, sum);
  } catch (error) {
    if (signal.aborted) {
      // The next try asks for the scenario again.
      coming = undefined;
      fill(signal.reason.message);
    } else fill(`The run could not be recorded: ${error.message}`);
  } finally {
    clearTimeout(timer);
    recording = undefined;
    get("record").setAttribute("aria-disabled", false);
  }
}

get("record").onclick = record;
get("save").onclick = () => offer(get("save"), new Blob([scenarioNow()], { type: "application/yaml" }), "network.yaml");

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
  start();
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
// In the next frame, because measuring can change sizes again.
const sizes = new ResizeObserver(() => requestAnimationFrame(measure));
for (const node of [document.documentElement, document.querySelector(".desk")]) sizes.observe(node);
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

/** Where a part of the page is. The network stays on the screen while the next part comes over it, so that one counts. */
function placeOf(part) {
  const { top, height } = part.getBoundingClientRect();
  return { top: part === live ? twice.getBoundingClientRect().top - height : top, height };
}

/** The part of the page at the upper edge of the screen, and how much of it is above that, as a share of its height. */
function placeNow() {
  const parts = [...document.querySelectorAll("#top, main > section")];
  const part = parts.findLast((one) => placeOf(one).top < 1) ?? parts[0];
  const { top, height } = placeOf(part);
  return { part, share: top / height };
}

/** Goes back to a place after the page has changed its size. */
function goBack({ part, share }) {
  const { top, height } = placeOf(part);
  scrollBy({ top: top - share * height, behavior: "instant" });
}

/** What the height of the parts depends on. The bars of a phone, which come and go, are not in it. */
const sizeNow = () => `${innerWidth} ${get("top").offsetHeight}`;
/** Where the visitor was in the last frame, and the size of the window then. */
let [place, size] = [placeNow(), sizeNow()];

/** For how many seconds the picture has been gone. */
let lostFor = 0;
let before;
function draw(now) {
  requestAnimationFrame(draw);
  if (isMeasuring) return;
  const passed = Math.min((now - (before ?? now)) / 1000, 1);
  before = now;
  // Whoever turns their phone stays where they are.
  if (size !== sizeNow()) {
    size = sizeNow();
    measure();
    goBack(place);
  }
  place = placeNow();
  const step = Math.min(passed, 0.1);

  // The next part can lie over the desk.
  const desk = document.querySelector(".desk").getBoundingClientRect();
  const isWatched = Math.min(desk.bottom, innerHeight, twice.getBoundingClientRect().top) - Math.max(desk.top, 0) > 60;
  if (isWatched) player.advance(passed);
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

  // Most often the picture comes back at once. If not, the page goes on as one without it.
  lostFor = scene?.isLost ? lostFor + passed : 0;
  document.documentElement.classList.toggle("lost", lostFor > 3);

  // Other parts of the page cover the scene completely.
  const isEnding = isSeen(own);
  if (!scene || (!isEnding && twice.getBoundingClientRect().top <= 0)) return;
  scene.isEnding = isEnding;
  // On a phone the core stays below the text while that scrolls away.
  const open = document.querySelector(".window").getBoundingClientRect();
  scene.shift = innerWidth < 900 ? 0.67 * 2 - ((open.top + open.height * 0.5) / get("scene").clientHeight) * 2 : 0;
  const morph = Math.min(Math.max(scrollY / liveTop, 0), 1);
  // Without motion there is nothing between the name and the network.
  scene.morph = isStill ? Math.round(morph) : morph;
  scene.frame(passed);
  document.documentElement.classList.add("drawn");
  const areOn = !scene.isLost && !isEnding && morph > 0.93;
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
loadScenario().catch(() => {}); // It is tried again when it is needed.
// A visitor who saves data decides about the few megabytes of the core.
if (navigator.connection?.saveData) get("proof").textContent = "It runs in this page too. Try it: it downloads a few megabytes.";
else start();
