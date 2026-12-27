// Runs the scenario of a built page with its own core, breaks it, and checks what the page would
// show. scripts/check-site.sh gives the directory of the page in SITE.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { openCore } from "../build/core.mjs";
import { readEvents, readHello, readRun, runToEnd, write } from "../control.js";
import { isBetween, losing, nextOn, restarting, struckBy, withFaults } from "../faults.js";
import { Run } from "../run.js";

const site = process.env.SITE;
const scenario = await readFile(join(site, "network.yaml"), "utf8");
const core = await openCore(site);
const run = async (faults = []) => new Run((await runToEnd(core, withFaults(scenario, faults))).flatMap(readEvents));
const whole = await run();
const lose = (from, played, line) => losing(from, nextOn(from, played, line));
const last = (played) => played.stateAfter(played.steps.length);

test("reads numbers, texts and lists, and skips what it does not know", () => {
  assert.deepEqual(readRun(write({ 1: "a", 5: 300, 13: "ü" })), { run: "a", problem: "ü" });
  // Two events: one without fields, and one with an ID above 2^32.
  assert.deepEqual(readEvents(Uint8Array.of(10, 0, 10, 6, 8, 128, 128, 128, 128, 32)), [
    { id: 0, time: 0 },
    { id: 2 ** 33, time: 0 },
  ]);
  assert.throws(() => readRun(Uint8Array.of(8, 128)), /ends too early/);
});

test("the core tells its version", async () => {
  assert.match(readHello(await core.call("Hello")).version, /^\d+\.\d+\.\d+/);
});

test("the phone registers, gets its session, changes the gNB twice and gets every answer", () => {
  const { phone, sessions } = last(whole);
  assert.equal(phone.state, "registered");
  assert.ok(phone.address);
  const visited = whole.steps.map((_, played) => whole.stateAfter(played + 1).phone.gnb);
  assert.deepEqual(visited.filter((gnb, index) => gnb !== visited[index - 1]), ["gnb-1", "gnb-2", "gnb-1"]);
  assert.equal(sessions.size, 1);
  assert.equal(whole.ending, "The run is over. The phone is registered, with a data session, and 4 of 4 packets were answered.");
  assert.ok(whole.steps.every(({ trouble }) => !trouble));
  assert.equal(whole.stateAfter(0).phone.state, "off");
});

test("every message has a name and two ends", () => {
  for (const step of whole.steps.filter(({ kind }) => kind === "message")) {
    assert.ok(step.name && step.from && step.to, JSON.stringify(step));
    assert.notEqual(step.name, "Protected message", `at ${step.time}`);
  }
});

/** What was sent before a step. */
const upTo = ({ steps }, count) => steps.slice(0, count).map(({ time, from, to, name }) => [time, from, to, name]);

test("wherever a visitor is, the next message on a line is lost, and nothing before it changes", async () => {
  const lines = new Map();
  for (const { kind, from, to } of whole.steps) if (kind === "message") lines.set([from, to].sort().join(), [from, to]);
  assert.ok(lines.size > 10);
  for (const line of lines.values()) {
    // Many of these messages have the same time.
    const messages = new Set(whole.steps.map((_, played) => nextOn(whole, played, line)).filter(Boolean));
    for (const next of messages) {
      const at = whole.steps.indexOf(next);
      const broken = await run([losing(whole, next)]);
      assert.deepEqual(upTo(broken, at + 1), upTo(whole, at + 1));
      assert.deepEqual(broken.steps.filter(({ lost }) => lost), [broken.steps[at]], `${line} at step ${at}`);
    }
  }
});

test("messages can be lost one after the other", async () => {
  const faults = [];
  let broken = whole;
  for (const count of [1, 2, 3]) {
    faults.push(lose(broken, 0, ["gnb-1", "amf"]));
    broken = await run(faults);
    assert.equal(broken.steps.filter(({ lost }) => lost).length, count);
    for (const index of faults.keys()) assert.ok(struckBy(broken, index).lost);
  }
});

test("a fault whose message is gone does not wait for another one", async () => {
  // Without a data session at 12 s, the packet of that time does not come.
  const packet = lose(whole, 10, ["gnb-1", "upf"]);
  const broken = await run([packet, lose(whole, 10, ["amf", "smf"])]);
  assert.equal(struckBy(broken, 0), undefined);
  assert.equal(struckBy(broken, 1).name, "Create SM context");
  assert.equal(broken.steps.filter(({ lost }) => lost).length, 1);
});

test("a line without a message to come has nothing to lose, and after the end it starts over", () => {
  assert.equal(nextOn(whole, 0, ["udm", "upf"]), undefined);
  const line = ["amf", "ausf"];
  const final = whole.steps.findLastIndex((step) => isBetween(step, line));
  assert.equal(nextOn(whole, final + 1, line), undefined);
  assert.equal(nextOn(whole, whole.steps.length, line), whole.steps.find((step) => isBetween(step, line)));
});

test("every node can restart, during the run and after it", async () => {
  for (const node of ["amf", "ausf", "udm", "smf", "upf", "gnb-1", "gnb-2"]) {
    for (const played of [Math.floor(whole.steps.length / 2), whole.steps.length]) {
      const broken = await run([restarting(whole, played, node)]);
      assert.ok(broken.steps.some((step) => step.kind === "fault" && step.node === node), node);
    }
  }
});

test("a node sends something again only if it does, and not when it gives up", async () => {
  const says = async (line, isWanted) => {
    const next = whole.steps.find((step) => isBetween(step, line) && isWanted(step));
    const broken = await run([losing(whole, next)]);
    return broken.steps.filter(({ says }) => says.some((text) => text.includes("sends this again"))).map(({ name }) => name);
  };
  const named = (name) => (step) => step.name === name;
  assert.deepEqual(await says(["gnb-1", "phone-1"], named("Authentication request")), ["Downlink NAS transport"]);
  assert.deepEqual(await says(["gnb-1", "amf"], named("NG setup request")), [
    "NG setup request",
    // The gNB had turned the phone away meanwhile.
    "Registration request",
  ]);
  assert.deepEqual(await says(["smf", "upf"], named("Session establishment request")), ["Session establishment request"]);
  // The AMF turns the phone away, and ends the switch to the other gNB.
  assert.deepEqual(await says(["amf", "ausf"], named("Confirm")), []);
  const { time } = whole.steps.find(named("Path switch request"));
  const late = (step) => step.name === "Session modification request" && step.time >= time;
  assert.ok(!(await says(["smf", "upf"], late)).includes("Update SM context"));
});

test("a phone keeps its data session in a handover only if the core says so", async () => {
  const keeps = ({ steps }) => steps.filter(({ says }) => says.some((text) => text.includes("keeps its data session"))).length;
  assert.equal(keeps(whole), 2);
  const answer = whole.steps.find(({ name }) => name === "DL NAS transport");
  // It has none in the first handover, and a new one in the second.
  assert.equal(keeps(await run([losing(whole, answer)])), 1);
  // The UPF has forgotten the session, so the SMF ends it during the handover.
  assert.equal(keeps(await run([restarting(whole, 0, "upf")])), 0);
});

test("the end says when the phone could not send anything", async () => {
  const broken = await run([lose(whole, 0, ["smf", "udm"])]);
  assert.equal(broken.ending, "The run is over. The phone is registered, but without a data session, and it sent no packet.");
});

test("two faults fit into one scenario", async () => {
  const faults = [lose(whole, 0, ["gnb-1", "amf"]), restarting(whole, whole.steps.length, "upf")];
  const broken = await run(faults);
  assert.ok(broken.steps.some(({ lost }) => lost) && broken.steps.some(({ kind }) => kind === "fault"));
});

test("a scenario that the core refuses gives an error", async () => {
  await assert.rejects(runToEnd(core, "format: 1\nnonsense: 2"));
});
