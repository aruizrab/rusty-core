// The live network on the landing page: starts the core, plays what it did, and runs it again with
// what the visitor breaks. The core comes from docs/browser.md.

import { Core } from "./core/core.js";
import { readEvents, readHello, runToEnd } from "./control.js";
import { losing, restarting, withFaults } from "./faults.js";
import { Network } from "./network.js";
import { Player } from "./player.js";
import { Run, title } from "./run.js";

/** After this time without an answer, the visitor may watch a recording instead. */
const PATIENCE = 8_000;

const get = (id) => document.getElementById(id);
const nodes = {
  play: get("play"), back: get("back"), step: get("step"), speed: get("speed"), position: get("position"),
  clock: get("clock"), says: get("says"), message: get("message"), octets: get("octets"), log: get("log"),
  lose: get("lose"), restart: get("restart"), repair: get("repair"), faults: get("faults"),
  origin: get("origin"), scenario: get("scenario"), save: get("save"), record: get("record"), dataset: get("dataset"),
};

const source = await loadText("./network.yaml");
const chosen = { line: ["gnb-1", "amf"], node: "amf" };
const network = new Network(get("network"), choose);
const player = new Player(network, show);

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

const scenarioNow = () => withFaults(source, faults);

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

/** Resolves once the visitor gives up waiting for the core. */
function givenUp() {
  const { promise, resolve } = Promise.withResolvers();
  const button = get("give-up");
  const timer = setTimeout(() => (button.hidden = false), PATIENCE);
  button.onclick = () => resolve();
  return { promise, end: () => { clearTimeout(timer); button.hidden = true; } };
}

async function start() {
  isBusy = true;
  nodes.origin.textContent = "Loading the core into this page.";
  show();
  const waiting = givenUp();
  let live;
  let run;
  try {
    if (new URLSearchParams(location.search).has("recorded")) throw new Error("you asked for the recording");
    live = new Core();
    const started = (async () => {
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
    live?.close();
    run = await loadRecording().catch(() => undefined);
    nodes.origin.textContent = run
      ? `This is a recording of the same run, because the core did not start here: ${error.message}. You can play it, but not change it.`
      : `The core did not start: ${error.message}. The recording did not load either. Please reload the page.`;
  } finally {
    waiting.end();
    isBusy = false;
  }
  if (run) player.open(run);
  show();
}

/** Runs the scenario with these faults, and goes on from the moment where they first differ. */
async function change(next, time) {
  if (isBusy) return;
  isBusy = true;
  show();
  try {
    const run = await simulate(core, withFaults(source, next));
    faults = next;
    forgetDataset();
    const at = run.steps.findIndex((step) => step.time >= time);
    player.open(run, at < 0 ? run.steps.length : at);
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
  const fault = makeFault(player.run, player.played);
  if (fault) await change([...faults, fault], fault.at * 1e6);
}

// ---- What the visitor sees ----

const describe = (fault) =>
  fault.do === "restart"
    ? `${title(fault.node)} restarts at ${(fault.at / 1e3).toFixed(3)} s`
    : `a message from ${title(fault.from)} to ${title(fault.to)} is lost at ${(fault.at / 1e3).toFixed(3)} s`;

const LINE_NAMES = { n1: "N1", radio: "Radio", n2: "N2", n3: "N3", n4: "N4", n6: "N6", xn: "Xn" };
const nameOfLine = (on) => LINE_NAMES[on] ?? on[0].toUpperCase() + on.slice(1);

function hex(octets) {
  const shown = [...octets.subarray(0, 48)].map((octet) => octet.toString(16).padStart(2, "0")).join(" ");
  return octets.length > 48 ? `${shown} … ${octets.length} bytes` : shown;
}

function choose({ line, node }) {
  if (line) chosen.line = line;
  if (node) chosen.node = node;
  show();
}

function showButtons() {
  const { run, isPlaying, isOver, played } = player;
  nodes.play.textContent = isBusy && !run ? "Starting…" : isPlaying ? "Pause" : isOver ? "Play again" : run ? "Play" : "Start the core";
  nodes.play.classList.toggle("runs", isPlaying);
  const canStep = run !== undefined && !isBusy;
  nodes.play.disabled = isBusy;
  nodes.back.disabled = !canStep || played === 0;
  nodes.step.disabled = !canStep || isOver;
  nodes.position.disabled = !canStep;
  const isRecording = run !== undefined && core === undefined;
  for (const name of ["lose", "restart", "record"]) nodes[name].disabled = isBusy || isRecording;
  nodes.lose.textContent = `Lose the next message between ${chosen.line.map(title).join(" and ")}`;
  nodes.restart.textContent = `Restart ${title(chosen.node)}`;
  nodes.repair.hidden = faults.length === 0;
  nodes.repair.disabled = isBusy;
  nodes.faults.textContent = faults.length === 0 ? "" : `Broken: ${faults.map(describe).join(", ")}.`;
}

function showStep() {
  const { run, step, played, isPlaying, isOver } = player;
  nodes.position.max = run?.steps.length ?? 0;
  nodes.position.value = played;
  nodes.position.setAttribute("aria-valuetext", `Message ${played} of ${run?.steps.length ?? 0}`);
  nodes.clock.textContent = `${((step?.time ?? 0) / 1e9).toFixed(3)} s`;
  if (!run) return;
  const isEnd = isOver && !isPlaying;
  const says = isEnd ? [run.ending] : lastSaid();
  const text = says.join(" ");
  // Screen readers say it when it changes, and only then.
  if (nodes.says.textContent !== text) nodes.says.textContent = text;
  nodes.says.classList.toggle("trouble", !isEnd && Boolean(step?.trouble));
  const isMessage = step?.kind === "message";
  nodes.message.textContent = isMessage
    ? `${title(step.from)} → ${title(step.to)}, ${nameOfLine(step.on)}: ${step.name}`
    : step ? title(step.node) : "";
  nodes.octets.textContent = isMessage ? (step.octets?.length ? hex(step.octets) : "Between functions of the core, without bytes in a simulation.") : "";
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

function row(step) {
  const cells = [`${(step.time / 1e9).toFixed(3)}`];
  if (step.kind === "message") cells.push(`${title(step.from)} → ${title(step.to)}`, step.lost ? `${step.name}, lost` : step.name);
  else cells.push(title(step.node), step.says.join(" "));
  const item = document.createElement("li");
  item.classList.toggle("trouble", Boolean(step.trouble));
  item.append(...cells.map((text) => Object.assign(document.createElement("span"), { textContent: text })));
  return item;
}

/** The rows that the log has, and the run that they are from. */
let logged = { count: 0 };

function showLog() {
  const { run, played } = player;
  if (logged.run !== run || played < logged.count) {
    nodes.log.replaceChildren();
    logged = { run, count: 0 };
  }
  nodes.log.append(...run.steps.slice(logged.count, played).map(row));
  logged.count = played;
  nodes.log.scrollTop = nodes.log.scrollHeight;
}

function show() {
  network.isRunning = player.isPlaying;
  showButtons();
  showStep();
  nodes.scenario.textContent = scenarioNow();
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
  const now = changes;
  nodes.record.disabled = true;
  nodes.dataset.textContent = "Recording the run.";
  try {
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
    nodes.record.disabled = false;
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
nodes.back.onclick = () => {
  if (player.isPlaying) player.pause();
  player.goTo(player.played - 1);
};
nodes.step.onclick = () => {
  if (player.isPlaying) player.pause();
  player.goTo(player.played + 1);
};
nodes.position.oninput = () => {
  if (player.isPlaying) player.pause();
  player.goTo(Number(nodes.position.value));
};
nodes.speed.onchange = () => (player.speed = nodes.speed.value);
nodes.lose.onclick = () => add((run, played) => losing(run, played, chosen.line));
nodes.restart.onclick = () => add((run, played) => restarting(run, played, chosen.node));
nodes.repair.onclick = () => change([], 0);
nodes.record.onclick = record;
nodes.save.onclick = () => offer(nodes.save, new Blob([scenarioNow()], { type: "application/yaml" }), "network.yaml");

const narrow = matchMedia("(max-width: 700px)");
const layOut = () => {
  network.layOut(narrow.matches ? "narrow" : "wide");
  if (player.run && !player.isPlaying) player.goTo(player.played);
};
narrow.onchange = layOut;
network.select({ line: chosen.line });
network.select({ node: chosen.node });
layOut();
show();
