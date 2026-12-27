// Runs the scenario of a built page with its own core, breaks it, and checks what the page would
// show. scripts/check-site.sh gives the directory of the page in SITE.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { openCore } from "../build/core.mjs";
import { readEvents, readHello, readRun, runToEnd, write } from "../control.js";
import { isBetween, losing, restarting, withFaults } from "../faults.js";
import { Run } from "../run.js";

const site = process.env.SITE;
const scenario = await readFile(join(site, "network.yaml"), "utf8");
const core = await openCore(site);
const run = async (faults = []) => new Run((await runToEnd(core, withFaults(scenario, faults))).flatMap(readEvents));
const whole = await run();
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

test("a lost message is marked, and nothing before it changes", async () => {
  const played = whole.steps.findIndex(({ on }) => on === "n2");
  const fault = losing(whole, played, ["gnb-1", "amf"]);
  const broken = await run([fault]);
  const lost = broken.steps.filter((step) => step.lost);
  assert.equal(lost.length, 1);
  assert.ok(isBetween(lost[0], ["gnb-1", "amf"]));
  const early = ({ steps }) => steps.filter(({ time }) => time < fault.at * 1e6).map(({ time, name }) => [time, name]);
  assert.deepEqual(early(broken), early(whole));
});

test("every line in use can lose a message", async () => {
  const lines = new Map();
  for (const { kind, from, to } of whole.steps) if (kind === "message") lines.set([from, to].sort().join(), [from, to]);
  assert.ok(lines.size > 5);
  for (const line of lines.values()) {
    const broken = await run([losing(whole, 0, line)]);
    assert.ok(broken.steps.some((step) => step.lost && isBetween(step, line)), `nothing was lost on ${line}`);
  }
});

test("a line that nothing uses has nothing to lose", () => {
  assert.equal(losing(whole, 0, ["udm", "upf"]), undefined);
});

test("every node can restart, during the run and after it", async () => {
  for (const node of ["amf", "ausf", "udm", "smf", "upf", "gnb-1", "gnb-2"]) {
    for (const played of [Math.floor(whole.steps.length / 2), whole.steps.length]) {
      const broken = await run([restarting(whole, played, node)]);
      assert.ok(broken.steps.some((step) => step.kind === "fault" && step.node === node), node);
    }
  }
});

test("the end says when the phone could not send anything", async () => {
  const broken = await run([losing(whole, 0, ["smf", "udm"])]);
  assert.equal(broken.ending, "The run is over. The phone is registered, but without a data session, and it sent no packet.");
});

test("two faults fit into one scenario", async () => {
  const faults = [losing(whole, 0, ["gnb-1", "amf"]), restarting(whole, whole.steps.length, "upf")];
  const broken = await run(faults);
  assert.ok(broken.steps.some(({ lost }) => lost) && broken.steps.some(({ kind }) => kind === "fault"));
});

test("a scenario that the core refuses gives an error", async () => {
  await assert.rejects(runToEnd(core, "format: 1\nnonsense: 2"));
});
