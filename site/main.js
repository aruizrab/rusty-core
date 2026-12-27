// The live network on the landing page: starts the core, plays what it did, and runs it again with
// what the visitor breaks. The core comes from docs/browser.md.

import { readEvents, readHello, runToEnd } from "./control.js";
import { losing, nextOn, restarting, struckBy, withFaults } from "./faults.js";
import { Network } from "./network.js";
import { Player } from "./player.js";
import { Run, title } from "./run.js";

/** After this time without an answer, the visitor may watch a recording instead. */
const PATIENCE = 8_000;

const get = (id) => document.getElementById(id);
const nodes = {
  play: get("play"), back: get("back"), step: get("step"), speed: get("speed"), times: get("times"), position: get("position"),
  clock: get("clock"), says: get("says"), message: get("message"), octets: get("octets"), log: get("log"),
  lose: get("lose"), next: get("next"), restart: get("restart"), repair: get("repair"), faults: get("faults"),
  origin: get("origin"), scenario: get("scenario"), file: get("file"), save: get("save"), record: get("record"), dataset: get("dataset"),
};

/** The scenario without faults, or nothing if it did not load yet. Waiting for it here would stop the whole page. */
let source;
/** The request for it, unless it failed. */
let coming;
const network = new Network(get("network"), () => show());
const player = new Player(network, show);

/** What core.js gives, once it has loaded. Without it, the page still has its recording. */
let Core;
/** The core, or nothing if it has not started, or if a recording is shown instead. */
let core;
let faults = [];
/** What is under way: starting the core, or running the scenario again. */
let isBusy = false;

async function loadText(path) {
  const answer = await fetch(path);
  if (!answer.ok) throw new Error(`${path}: ${answer.status}`);
  return answer.text();
}

// ---- The core ----

const scenarioNow = () => (source === undefined ? "" : withFaults(source, faults));

async function simulate(live, scenario) {
  const answers = await runToEnd(live, scenario);
  return new Run(answers.flatMap(readEvents));
}

/** The run that the build recorded with the same core: answers of it, each after its length. */
async function loadRecording() {
  const answer = await fetch("./recorded.bin");
  if (!answer.ok) throw new Error(`recorded.bin: ${answer.status}`);
  const content = await answer.arrayBuffer();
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
  coming ??= loadText("./network.yaml").then(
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

async function load() {
  // If the first request fails only now, there is a second one.
  [{ Core }] = await Promise.all([import("./core/core.js"), loadScenario().catch(loadScenario)]);
}

/** Resolves once the visitor gives up waiting for the core. */
function givenUp() {
  const button = get("give-up");
  const timer = setTimeout(() => (button.hidden = false), PATIENCE);
  const promise = new Promise((resolve) => (button.onclick = () => resolve()));
  return { promise, end: () => { clearTimeout(timer); button.hidden = true; } };
}

async function start() {
  isBusy = true;
  nodes.origin.textContent = "Loading the core into this page.";
  show();
  const waiting = givenUp();
  let isWanted = true;
  let live;
  let run;
  try {
    if (new URLSearchParams(location.search).has("recorded")) throw new Error("the address asks for the recording");
    const started = (async () => {
      await load();
      // The visitor may have given up in the meantime.
      if (!isWanted) return;
      live = new Core();
      const { version } = readHello(await live.call("Hello"));
      const first = await simulate(live, source);
      return { version, first };
    })();
    const result = await Promise.race([started, waiting.promise]);
    if (!result) throw new Error("it took too long");
    core = live;
    run = result.first;
    nodes.origin.textContent = `Rusty Core ${result.version} runs in this page. Nothing leaves your browser.`;
  } catch (error) {
    isWanted = false;
    live?.close();
    run = await loadRecording().catch(() => undefined);
    nodes.origin.textContent = run
      ? `This is a recording of the same run, because the core did not start here (${error.message}). You can play it, but not change it.`
      : `The core did not start: ${error.message}. The recording did not load either. Please reload the page.`;
  } finally {
    waiting.end();
    isBusy = false;
  }
  if (run) player.open(run);
  show();
}

/**
 * Runs the scenario with these faults.
 *
 * @param {(run: Run) => number} from After how many steps of the new run to go on.
 */
async function change(next, from) {
  if (isBusy) return;
  isBusy = true;
  show();
  try {
    const run = await simulate(core, withFaults(source, next));
    faults = next;
    forgetDataset();
    player.open(run, from(run));
    player.play();
  } catch (error) {
    nodes.origin.textContent = `The core did not run this: ${error.message}`;
  } finally {
    isBusy = false;
    show();
  }
}

/** Starts the core if it has not. Returns whether it runs, so that it can be changed. */
async function ready() {
  if (!player.run && !isBusy) await start();
  return core !== undefined && !isBusy;
}

async function add(makeFault) {
  if (!(await ready())) return;
  const { played, isOver } = player;
  const fault = makeFault(player.run, played);
  // All before the fault stays as it was, so it goes on where it is.
  // Pressed again at the same moment, a restart would be the same one.
  if (faults.some((other) => fault?.do === "restart" && other.at === fault.at && other.node === fault.node)) return;
  const start = (run) => Math.max(run.steps.findIndex(({ time }) => time >= fault.at * 1e6), 0);
  if (fault) await change([...faults, fault], isOver ? start : () => played);
}

// ---- What the visitor sees ----

/** What a fault does in this run. One that comes later in the run can miss its message because of another. */
function describe(fault, index) {
  const time = `${(fault.at / 1e3).toFixed(3)} s`;
  if (fault.do === "restart") return `${title(fault.node)} restarts at ${time}`;
  const ends = `from ${title(fault.from)} to ${title(fault.to)}`;
  const struck = struckBy(player.run, index);
  return struck
    ? `“${struck.name}” ${ends} is lost at ${time}`
    : `no message ${ends} is lost at ${time} any more, because the run is another one now`;
}

const LINE_NAMES = { n1: "N1", radio: "Radio", n2: "N2", n3: "N3", n4: "N4", n6: "N6", xn: "Xn" };
const nameOfLine = (on) => LINE_NAMES[on] ?? on[0].toUpperCase() + on.slice(1);

function hex(octets) {
  const shown = [...octets.subarray(0, 48)].map((octet) => octet.toString(16).padStart(2, "0")).join(" ");
  return octets.length > 48 ? `${shown} … ${octets.length} bytes` : shown;
}

/**
 * A control that lost the keyboard focus, because the browser takes it from what is disabled. It gets
 * it back once it can be used again.
 */
let unfocused;

function keepFocus(focused) {
  const isGone = (control) => control.disabled || control.hidden;
  if (Object.values(nodes).includes(focused) && isGone(focused)) unfocused = focused;
  if (!unfocused || isBusy) return;
  const target = isGone(unfocused) ? nodes.play : unfocused;
  // Unless the visitor went on to something else.
  if ([document.body, unfocused].includes(document.activeElement)) target.focus({ preventScroll: true });
  unfocused = undefined;
}

function showButtons() {
  const focused = document.activeElement;
  const { line, node } = network.selected;
  const { run, isPlaying, isOver, played } = player;
  nodes.play.textContent = isBusy && !run ? "Starting…" : isPlaying ? "Pause" : isOver ? "Play again" : run ? "Play" : "Start the core";
  nodes.play.classList.toggle("runs", isPlaying);
  const canStep = run !== undefined && !isBusy;
  nodes.play.disabled = isBusy;
  nodes.back.disabled = !canStep || played === 0;
  nodes.step.disabled = !canStep || isOver;
  nodes.position.disabled = !canStep;
  const isRecording = run !== undefined && core === undefined;
  for (const name of ["break", "take"]) get(name).hidden = isRecording;
  for (const name of ["restart", "record"]) nodes[name].disabled = isBusy;
  const next = run && nextOn(run, played, line);
  nodes.lose.disabled = isBusy || (run !== undefined && !next);
  const ends = line.map(title).join(" and ");
  nodes.lose.textContent = run && !next ? `No more messages between ${ends}` : `Lose the next message between ${ends}`;
  nodes.next.textContent = next ? `Next between ${ends}: ${next.name}, at ${(next.time / 1e9).toFixed(3)} s.` : "";
  nodes.restart.textContent = `Restart ${title(node)}`;
  nodes.repair.hidden = faults.length === 0;
  nodes.repair.disabled = isBusy;
  nodes.faults.textContent = faults.length === 0 ? "" : `Broken: ${faults.map(describe).join("; ")}.`;
  keepFocus(focused);
}

/** Why a message has no octets. */
const withoutOctets = ({ on }) =>
  on === "radio"
    ? "Between phone and gNB about their connection, without bytes in a simulation."
    : "Between functions of the core, without bytes in a simulation.";

function showStep() {
  const { run, step, played, isOver } = player;
  nodes.position.max = run?.steps.length ?? 0;
  nodes.position.value = played;
  nodes.position.setAttribute("aria-valuetext", `Message ${played} of ${run?.steps.length ?? 0}`);
  nodes.clock.textContent = `${((step?.time ?? 0) / 1e9).toFixed(3)} s`;
  if (!run) return;
  const says = isOver ? [run.ending] : lastSaid();
  const text = says.join(" ");
  // Screen readers say it when it changes, and only then.
  if (nodes.says.textContent !== text) nodes.says.textContent = text;
  nodes.says.classList.toggle("trouble", !isOver && Boolean(step?.trouble));
  const isMessage = step?.kind === "message";
  nodes.message.textContent = isMessage
    ? `${title(step.from)} → ${title(step.to)}, ${nameOfLine(step.on)}: ${step.name}`
    : step ? title(step.node) : "";
  nodes.octets.textContent = isMessage ? (step.octets?.length ? hex(step.octets) : withoutOctets(step)) : "";
  showLog();
}

/** What was said last, so that it can be read while more messages go by. */
function lastSaid() {
  const { run, played } = player;
  const silence = played > 0 && run.silenceBefore(played - 1);
  const said = run.steps.slice(0, played).findLast(({ says }) => says.length > 0);
  if (silence && run.steps[played - 1] !== said) return [`${silence}.`];
  return said?.says ?? ["The core has run the scenario. Now watch what happened, message by message."];
}

/** A row of the log: a time, and what happened. */
function row(step, texts, isTrouble) {
  const item = document.createElement("li");
  item.classList.toggle("trouble", isTrouble);
  const cells = [(step.time / 1e9).toFixed(3), ...texts];
  item.append(...cells.map((text) => Object.assign(document.createElement("span"), { textContent: text })));
  return item;
}

function rowsOf(step) {
  if (step.kind !== "message") return [row(step, [title(step.node), step.says.join(" ")], Boolean(step.trouble))];
  const isLost = Boolean(step.lost);
  const message = row(step, [`${title(step.from)} → ${title(step.to)}`, isLost ? `${step.name}, lost` : step.name], isLost);
  // Trouble can come at the same moment as a message that arrived.
  return [message, ...(step.wrong ?? []).map(({ node, text }) => row(step, [title(node), text], true))];
}

/** The rows that the log has, and the run that they are from. */
let logged = { count: 0 };

function showLog() {
  const { run, played } = player;
  if (logged.run !== run || played < logged.count) {
    nodes.log.replaceChildren();
    logged = { run, count: 0 };
  }
  nodes.log.append(...run.steps.slice(logged.count, played).flatMap(rowsOf));
  logged.count = played;
  nodes.log.scrollTop = nodes.log.scrollHeight;
}

function show() {
  network.isRunning = player.isMoving;
  showButtons();
  showStep();
  nodes.scenario.textContent = scenarioNow();
  // Without it, there is nothing to read or save yet.
  nodes.file.hidden = source === undefined;
}

// ---- Files ----

const addresses = new Map();

function offer(link, content, name) {
  URL.revokeObjectURL(addresses.get(link));
  addresses.set(link, URL.createObjectURL(content));
  link.href = addresses.get(link);
  link.download = name;
}

/** Counts changes of the scenario, so that a dataset of an older one is not shown. */
let changes = 0;

function forgetDataset() {
  changes += 1;
  nodes.dataset.replaceChildren();
}

async function record() {
  if (nodes.record.getAttribute("aria-disabled") === "true") return;
  let now = changes;
  // Not `disabled`, which would take the keyboard focus away.
  nodes.record.setAttribute("aria-disabled", true);
  nodes.dataset.textContent = "Recording the run.";
  try {
    await load();
    now = changes;
    const { checksum, file } = await Core.record({ scenario: scenarioNow() });
    if (now !== changes) return;
    const link = document.createElement("a");
    link.textContent = `Save the dataset (${(file.size / 1e6).toFixed(1)} MB)`;
    offer(link, file, "rusty-core-dataset.tar");
    const sum = Object.assign(document.createElement("code"), { textContent: checksum });
    const text = "SHA-256 of its manifest. Record it again, and it is the same: ";
    nodes.dataset.replaceChildren(link, document.createElement("br"), text, sum);
  } catch (error) {
    if (now === changes) nodes.dataset.textContent = `The run could not be recorded: ${error.message}`;
  } finally {
    nodes.record.setAttribute("aria-disabled", false);
  }
}

// ---- What the visitor does ----

nodes.play.onclick = async () => {
  if (player.isPlaying) return player.pause();
  if (!player.run) await start();
  player.play();
};
get("try").onclick = () => {
  if (!player.run && !isBusy) nodes.play.click();
};
nodes.back.onclick = () => player.back();
nodes.step.onclick = () => player.next();
nodes.position.oninput = () => {
  // Pausing shows the position that it stopped at, in this same control.
  const wanted = Number(nodes.position.value);
  if (player.isPlaying) player.pause();
  player.goTo(wanted);
};
// Each step of the slider makes it faster by the same factor, from ×0.1 to ×5.
const setSpeed = () => {
  player.speed = Number((10 ** nodes.speed.value).toPrecision(2));
  nodes.times.textContent = `×${player.speed}`;
  nodes.speed.setAttribute("aria-valuetext", nodes.times.textContent);
};
nodes.speed.oninput = setSpeed;
setSpeed(); // A browser can keep the place of the slider when the page loads again.
nodes.lose.onclick = () =>
  add((run, played) => {
    const next = nextOn(run, played, network.selected.line);
    return next && losing(run, next);
  });
nodes.restart.onclick = () => add((run, played) => restarting(run, played, network.selected.node));
nodes.repair.onclick = () => change([], () => 0);
nodes.record.onclick = record;
nodes.save.onclick = () => offer(nodes.save, new Blob([scenarioNow()], { type: "application/yaml" }), "network.yaml");

const narrow = matchMedia("(max-width: 700px)");
const layOut = () => {
  network.layOut(narrow.matches ? "narrow" : "wide");
  if (player.run && !player.isPlaying) player.goTo(player.played);
};
narrow.onchange = layOut;
network.select({ line: ["gnb-1", "amf"] });
network.select({ node: "amf" });
layOut();
show();
loadScenario().catch(() => {}); // It is tried again when it is needed.
