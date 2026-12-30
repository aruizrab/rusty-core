// Runs the scenario of a built page with its own core, breaks it, and checks what the page would
// show. scripts/check-site.sh gives the directory of the page in SITE.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { openCore } from "../build/core.mjs";
import { readEvents, readHello, readRun, runToEnd, write } from "../control.js";
import { isAt, losing, nextOn, restarting, struckBy, withFaults } from "../faults.js";
import { Player } from "../player.js";
import { Run } from "../run.js";
import { Scene } from "../scene.js";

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
  // The phone asks again only after 16 s, and the AMF would after 2 s.
  const asked = whole.steps.findIndex(({ name }) => name === "Create SM context");
  const wish = whole.steps.slice(0, asked).findLast((step) => isAt(step, ["gnb-1", "amf"]));
  const broken = await run([packet, losing(whole, wish)]);
  assert.equal(struckBy(broken, 0), undefined);
  assert.equal(struckBy(broken, 1).name, wish.name);
  assert.equal(broken.steps.filter(({ lost }) => lost).length, 1);
});

test("at a node, the next message is lost whichever way it goes", async () => {
  for (const node of ["amf", "ausf", "udm", "smf", "upf", "gnb-1", "gnb-2"]) {
    const next = nextOn(whole, 20, [node]);
    assert.ok(next.from === node || next.to === node);
    assert.ok(!whole.steps.slice(20, whole.steps.indexOf(next)).some((step) => isAt(step, [node])));
    const broken = await run([losing(whole, next)]);
    assert.equal(broken.steps.findIndex(({ lost }) => lost), whole.steps.indexOf(next));
  }
});

test("a line without a message to come has nothing to lose, and after the end it starts over", () => {
  assert.equal(nextOn(whole, 0, ["udm", "upf"]), undefined);
  const line = ["amf", "ausf"];
  const final = whole.steps.findLastIndex((step) => isAt(step, line));
  assert.equal(nextOn(whole, final + 1, line), undefined);
  assert.equal(nextOn(whole, whole.steps.length, line), whole.steps.find((step) => isAt(step, line)));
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
    const next = whole.steps.find((step) => isAt(step, line) && isWanted(step));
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
  // The UPF has forgotten the session, so the SMF ends it during the handover. The phone has another one in the second.
  const answered = whole.steps.findIndex(({ says }) => says.some((text) => text.includes("back at the phone")));
  const forgotten = await run([restarting(whole, answered + 1, "upf")]);
  assert.equal(keeps(forgotten), 1);
  assert.ok(forgotten.steps.some(({ says }) => says.some((text) => text.includes("will ask for a data session again"))));
});

test("the end says when the phone could not send anything", async () => {
  const silent = scenario.replace("timeline:\n", "timeline:\n  silence: {at: 0s, who: {interface: n4}, do: drop}\n");
  const broken = new Run((await runToEnd(core, silent)).flatMap(readEvents));
  assert.equal(broken.ending, "The run is over. The phone is registered, but without a data session, and it sent no packet.");
});

test("two faults fit into one scenario", async () => {
  const faults = [lose(whole, 0, ["gnb-1", "amf"]), restarting(whole, whole.steps.length, "upf")];
  const broken = await run(faults);
  assert.ok(broken.steps.some(({ lost }) => lost) && broken.steps.some(({ kind }) => kind === "fault"));
});

test("a scenario that the core refuses gives an error", async () => {
  await assert.rejects(runToEnd(core, "format: 2\nnonsense: 2"));
});

/** A player whose stage writes down what it is told to draw. */
function watched(isStill = false) {
  const drawn = [];
  const stage = { place: 0, rest() {}, show() {}, placePhone() {}, showStep: (step, part) => drawn.push([step, part]) };
  const player = new Player(stage, () => {}, isStill);
  player.open(whole);
  return { player, drawn };
}

test("a single step moves its message all the way, and stops after it", () => {
  const { player, drawn } = watched();
  player.next();
  for (let i = 0; i < 100; i++) player.advance(0.05);
  assert.equal(player.played, 1);
  assert.ok(drawn.every(([step]) => step === whole.steps[0]));
  const parts = drawn.map(([, part]) => part);
  assert.ok(parts.filter((part) => part > 0 && part < 1).length > 5, "it jumps");
  assert.equal(parts.at(-1), 1);
});

test("a message that is held stays on its way, and goes on from there", () => {
  const { player, drawn } = watched();
  player.play();
  for (let i = 0; i < 6; i++) player.advance(0.05);
  player.pause();
  const [, held] = drawn.at(-1);
  assert.ok(held > 0 && held < 1);
  const count = drawn.length;
  player.advance(1);
  assert.equal(drawn.length, count);
  player.play();
  player.advance(0.05);
  assert.equal(drawn.at(-1)[0], whole.steps[0]);
  assert.ok(drawn.at(-1)[1] > held && drawn.at(-1)[1] < 1);
});

test("the speed says how many messages pass in a time", () => {
  const passed = (speed) => {
    const { player } = watched();
    player.speed = speed;
    player.play();
    // The first eight messages come without a break between them.
    for (let i = 0; i < 80; i++) player.advance(0.02);
    return player.played;
  };
  assert.deepEqual([0.1, 1, 5].map(passed), [1, 2, 8]);
});

test("few pictures per second do not make it slower", () => {
  const passed = (pictures) => {
    const { player } = watched();
    player.play();
    for (let i = 0; i < 30 * pictures; i++) player.advance(1 / pictures);
    return player.played;
  };
  assert.ok(passed(60) > 15);
  assert.equal(passed(2), passed(60));
});

test("without motion, a message is at its end at once", () => {
  const { player, drawn } = watched(true);
  player.next();
  player.advance(0.01);
  assert.deepEqual(drawn, [[whole.steps[0], 1]]);
});

test("a run plays to its end, and starts over", () => {
  const { player } = watched();
  player.speed = 5;
  player.play();
  for (let i = 0; i < 1000 && player.isPlaying; i++) player.advance(0.1);
  assert.ok(player.isOver);
  player.play();
  assert.equal(player.played, 1);
});

/** A scene without a graphics card. It returns how to draw a picture: the number of its points, and where each thing is. */
function drawn(isStill) {
  let points;
  let places;
  const calls = {
    getProgramParameter: (_, what) => (what === "ACTIVE_UNIFORMS" ? 0 : true),
    getInternalformatParameter: () => [4],
    isContextLost: () => false,
    checkFramebufferStatus: () => "FRAMEBUFFER_COMPLETE",
    drawArrays: (kind, _, count) => kind === "POINTS" && (points = count),
    vertexAttrib4f: (index, ...place) => index === 3 && places.push(place),
  };
  const gl = new Proxy(calls, { get: (_, name) => calls[name] ?? (/^[A-Z]/.test(name) ? name : () => ({})) });
  const scene = new Scene({ getContext: () => gl, addEventListener() {} }, 1);
  scene.isStill = isStill;
  scene.resize(400, 800, { name: [0, 0, 400, 400], network: [0, 0, 400, 400], end: [0, 0, 400, 400] });
  scene.morph = 1;
  const draw = () => {
    [points, places] = [0, []];
    scene.frame(0.03);
    return { points, places };
  };
  return { scene, draw };
}

test("without motion, nothing flies or shakes when something breaks", async () => {
  const restart = (await run([restarting(whole, 20, "amf")])).steps.find(({ kind }) => kind === "fault");
  const lost = (await run([losing(whole, nextOn(whole, 20, ["amf"]))])).steps.find((step) => step.lost);
  for (const step of [restart, lost]) {
    for (const isStill of [false, true]) {
      const { scene, draw } = drawn(isStill);
      draw();
      scene.ignite();
      scene.showStep(step, 1);
      const [one, two] = [draw(), draw()];
      // One point is the light of the core.
      if (isStill) assert.equal(two.points, 1);
      else assert.ok(two.points > 40);
      assert.equal(JSON.stringify(one.places) === JSON.stringify(two.places), isStill);
    }
  }
});
