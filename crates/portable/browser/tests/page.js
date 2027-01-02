// Uses the core as a page does. run.mjs opens it in a browser and prints what it reports.
import { Core, CoreError } from "/core.js";

// As much of protobuf as this needs. Real pages use code made from control.proto.
const text = new TextEncoder();

function varint(value) {
  const octets = [];
  for (let rest = BigInt(value); ; rest >>= 7n) {
    if (rest < 128n) return [...octets, Number(rest)];
    octets.push(Number(rest & 127n) | 128);
  }
}

/** A message with these fields by number: strings, `[real]` numbers, and integers. */
function message(fields) {
  const octets = Object.entries(fields).flatMap(([number, value]) => {
    const key = (type) => varint(number * 8 + type);
    if (typeof value === "string") {
      const string = text.encode(value);
      return [key(2), varint(string.length), string];
    }
    if (Array.isArray(value)) return [key(1), new Uint8Array(new Float64Array(value).buffer)];
    return [key(0), varint(value)];
  });
  return new Uint8Array(octets.flatMap((part) => [...part]));
}

/** The fields of a message, each with its last value: a BigInt or octets. */
function fields(octets) {
  let at = 0;
  const integer = () => {
    let value = 0n;
    for (let shift = 0n; ; shift += 7n) {
      const octet = octets[at++];
      value |= BigInt(octet & 127) << shift;
      if (octet < 128) return value;
    }
  };
  const found = {};
  while (at < octets.length) {
    const key = Number(integer());
    const value = integer();
    if (key % 8 === 2) found[key >> 3] = octets.subarray(at, (at += Number(value)));
    else found[key >> 3] = value;
  }
  return found;
}

const RUN = { name: 1, state: 2, time: 3, end: 4, events: 5, registered: 11 };
const ENDED = 3n;

/** Phones in the large scenario. */
const COUNT = 2_000;

const string = (octets) => new TextDecoder().decode(octets);
const wait = (milliseconds) => new Promise((resolve) => setTimeout(resolve, milliseconds));
const load = async (path) => (await fetch(path)).text();

function check(is, what) {
  if (!is) throw new Error(`not true: ${what}`);
}

async function fails(promise, code, words) {
  const error = await promise.then(() => undefined, (error) => error);
  check(error instanceof CoreError && error.code === code && error.message.includes(words), `${words}: ${error}`);
}

/**
 * How long the page could do nothing at most, while something else goes on. Also when that began,
 * and how long the longest task of the page itself took meanwhile.
 */
async function longestFreeze(work) {
  let longest = 0;
  let start = 0;
  const tasks = [];
  const observer = new PerformanceObserver((list) => tasks.push(...list.getEntries()));
  observer.observe({ type: "longtask" });
  let last = performance.now();
  const note = (now) => {
    if (now - last > longest) [longest, start] = [now - last, last];
  };
  const timer = setInterval(() => {
    const now = performance.now();
    note(now);
    last = now;
  }, 5);
  try {
    await work();
  } finally {
    clearInterval(timer);
  }
  note(performance.now());
  // A task is reported when it has ended, and this may be in it.
  await wait(0);
  tasks.push(...observer.takeRecords());
  observer.disconnect();
  const meanwhile = tasks.filter((task) => task.startTime < start + longest && task.startTime + task.duration > start);
  const task = Math.max(0, ...meanwhile.map(({ duration }) => duration));
  return { longest, start: performance.timeOrigin + start, task };
}

async function create(core, scenario) {
  const run = fields(await core.call("CreateRun", message({ 1: scenario })));
  return string(run[RUN.name]);
}

/** Lets a run play to its end, and returns the slowest answer to a call meanwhile. */
async function playToTheEnd(core, run) {
  let slowest = 0;
  await core.call("Play", message({ 1: run }));
  while (true) {
    const asked = performance.now();
    const now = fields(await core.call("GetRun", message({ 1: run })));
    slowest = Math.max(slowest, performance.now() - asked);
    if (now[RUN.state] === ENDED) return { slowest, now };
    await wait(10);
  }
}

/** They record both event tables, because lines of JSON make a dataset large. */
function people(count) {
  return `format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001"}
phones: {}
profiles: {person: {preset: simple_phone/1, open_session_after: 500ms}}
groups:
  people:
    count: ${count}
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    slice: "1"
    profile: person
capture: {interfaces: [n1, n2, n3, n4], tables: [parquet, jsonl]}
timeline:
  arrive: {at: 1s, who: people, do: register, over: 30s}
stop: {at: 60s}
`;
}

const tests = {
  async "a core starts"(measurements) {
    const started = performance.now();
    const core = new Core();
    const hello = fields(await core.call("Hello"));
    measurements.start_ms = performance.now() - started;
    await fetch("/loaded/download_octets", { method: "POST" });
    check(string(hello[1]).startsWith("0."), "it says its version");
    core.close();
    await fails(core.call("Hello"), 1, "the core was closed");
  },

  // Before anything else records, because run.mjs counts what this loads.
  async "only the first recording loads the recorder"() {
    const core = new Core();
    await playToTheEnd(core, await create(core, await load("/scenario.yaml")));
    await wait(2000);
    core.close();
    await fetch("/loaded/later_octets", { method: "POST" });
    await Core.record({ scenario: await load("/scenario.yaml") });
    await fetch("/loaded/recorder_octets", { method: "POST" });
  },

  async "without the packed program or what unpacks it, the core still starts"() {
    const scenario = await load("/scenario.yaml");
    for (const path of ["without-packed", "damaged-packed", "cut-packed", "without-unpack", "damaged-unpack"]) {
      const { Core } = await import(`/${path}/core.js`);
      const core = new Core();
      await core.call("Hello");
      core.close();
      await Core.record({ scenario });
    }
  },

  async "a missing or damaged file is an error at the start"() {
    for (const path of ["without-wasm", "damaged-wasm", "without-worker"]) {
      const { Core } = await import(`/${path}/core.js`);
      const error = await new Core().call("Hello").catch((error) => error);
      check(error.code === 14 && error.message.startsWith("the core cannot start: "), `${path}: ${error}`);
    }
  },

  // They are not loaded until then, so the live core does not need them.
  async "a missing or damaged file of the recorder is an error of the recording"() {
    const scenario = await load("/scenario.yaml");
    for (const path of ["without-wasm", "damaged-wasm", "without-recorder"]) {
      const { Core } = await import(`/${path}/core.js`);
      const error = await Core.record({ scenario }).catch((error) => error);
      check(error.code === 14 && error.message.startsWith("the core cannot start: "), `${path}: ${error}`);
    }
    const { Core: WithoutRecorder } = await import("/without-recorder/core.js");
    const core = new WithoutRecorder();
    await core.call("Hello");
    core.close();
  },

  async "an error in the worker after the start stops the core"() {
    const { Core } = await import("/failing-worker/core.js");
    const core = new Core();
    await core.call("Hello");
    await core.call("Hello").catch(() => {}); // Its answer may come before the error.
    let error;
    for (let tries = 0; tries < 100 && !error; tries++) await core.call("Hello").catch((reason) => (error = reason));
    check(error?.code === 13 && error.message.startsWith("the core has stopped: "), `${error}`);
  },

  async "it works in browsers without Promise.withResolvers"() {
    const { withResolvers } = Promise;
    delete Promise.withResolvers;
    try {
      const core = new Core();
      await core.call("Hello");
      core.close();
    } finally {
      Promise.withResolvers = withResolvers;
    }
  },

  async "errors come back, and the core goes on"() {
    const core = new Core();
    await fails(core.call("Fly"), 12, "Fly");
    await fails(core.call("CreateRun", message({ 1: "format: 99" })), 3, "not a valid scenario");
    await fails(core.call("GetRun", message({ 1: "run-7" })), 5, "run-7");
    await fails(core.stream("StreamEvents", message({ 1: "run-7" })).next(), 5, "run-7");
    await fails(Core.record({ scenario: "nonsense" }), 3, "");
    await core.call("Hello");
    core.close();
  },

  async "a wrong argument is an error, and the core goes on"() {
    const core = new Core();
    const run = await create(core, await load("/scenario.yaml"));
    for (const method of [undefined, 5, ["Hello"], () => 1]) await fails(core.call(method), 3, "string");
    for (const request of [null, "run-1", { length: 4e9 }]) {
      await fails(core.call("Hello", request), 3, "Uint8Array");
      await fails(core.stream("StreamEvents", request).next(), 3, "Uint8Array");
    }
    await fails(core.stream("StreamEvents").next(), 5, "");
    const { signal } = new AbortController();
    const sources = [undefined, {}, { scenaro: "" }, { scenario: 5 }, { scenario: "", snapshot: "" }, { scenario: "", signal }];
    for (const source of sources) await fails(Core.record(source), 3, "either");
    await core.call("GetRun", message({ 1: run }));
    core.close();
  },

  async "a stream has every event, and ends with the run"() {
    const core = new Core();
    const run = await create(core, await load("/scenario.yaml"));
    const stream = core.stream("StreamEvents", message({ 1: run }));
    const first = stream.next();
    const playing = playToTheEnd(core, run);
    let cursor = fields((await first).value)[2];
    for await (const answer of stream) {
      const next = fields(answer)[2];
      check(next > cursor, "the cursor grows");
      cursor = next;
    }
    check(cursor === (await playing).now[RUN.events], "it reached the newest event");
    core.close();
  },

  async "a stream that waits can be left, and ends if its run is deleted"() {
    const core = new Core();
    const run = await create(core, await load("/scenario.yaml"));
    await core.call("Play", message({ 1: run, 3: 1_000_000_000n }));
    const read = async (options) => {
      for await (const _ of core.stream("StreamEvents", message({ 1: run }), options));
    };
    const controller = new AbortController();
    const left = read({ signal: controller.signal }).catch((error) => error);
    const deleted = read();
    await wait(300);
    controller.abort();
    check((await left).name === "AbortError", "leaving it ends it");
    await core.call("DeleteRun", message({ 1: run }));
    await fails(deleted, 5, run);
    core.close();
  },

  async "real time is real time, and a pause stops it"() {
    const core = new Core();
    const run = await create(core, await load("/scenario.yaml"));
    await core.call("Play", message({ 1: run, 2: [2] }));
    await wait(1_000);
    const paused = fields(await core.call("Pause", message({ 1: run })))[RUN.time];
    check(paused > 1_000_000_000n && paused < 4_000_000_000n, `two seconds passed, not ${paused} ns`);
    await wait(100);
    check(fields(await core.call("GetRun", message({ 1: run })))[RUN.time] === paused, "it is paused");
    core.close();
  },

  // Nothing happens in the first second of the run, so only the call can move its time.
  async "a pause keeps the time since the last event"() {
    const core = new Core();
    const run = await create(core, await load("/scenario.yaml"));
    await core.call("Play", message({ 1: run, 2: [1] }));
    await wait(400);
    const paused = fields(await core.call("Pause", message({ 1: run })))[RUN.time];
    check(paused > 200_000_000n && paused < 1_000_000_000n, `0.4 seconds passed, not ${paused} ns`);
    core.close();
  },

  async "datasets are those of the program"() {
    const [scenario, snapshot] = await Promise.all([load("/scenario.yaml"), load("/snapshot.json")]);
    const [whole, part] = await Promise.all([Core.record({ scenario }), Core.record({ snapshot })]);
    for (const [name, { checksum, file }] of Object.entries({ whole, part })) {
      await fetch(`/${name}.sum`, { method: "POST", body: checksum });
      await fetch(`/${name}.tar`, { method: "POST", body: file });
    }
  },

  async "the dataset of a run that was changed has the changes"() {
    const core = new Core();
    const run = await create(core, await load("/scenario.yaml"));
    await core.call("Step", message({ 1: run, 2: 1000 }));
    const change = `
phones: {late: {supi: imsi-999700000900001, gnb: gnb-1}}
timeline:
  late-registers: {at: 0s, who: late, do: register}
  second-crash: {at: 0s, do: restart, who: amf}`;
    await core.call("ChangeRun", message({ 1: run, 2: change }));
    await core.call("Step", message({ 1: run, 2: 1000 }));
    const snapshot = new TextDecoder().decode(fields(await core.call("SaveRun", message({ 1: run })))[1]);
    core.close();
    const { checksum, file } = await Core.record({ snapshot });
    await fetch("/changed.json", { method: "POST", body: snapshot });
    await fetch("/changed.sum", { method: "POST", body: checksum });
    await fetch("/changed.tar", { method: "POST", body: file });
  },

  async "a recording can be stopped"() {
    const recording = Core.record({ scenario: people(COUNT) }, { signal: AbortSignal.timeout(500) });
    const error = await recording.catch((error) => error);
    check(error.name === "TimeoutError", `it stopped, not ${error}`);
  },

  async "a large scenario is quick enough, and the page never freezes"(measurements) {
    const scenario = people(COUNT);
    const core = new Core();
    measurements.freeze = await longestFreeze(async () => {
      const run = await create(core, scenario);
      let started = performance.now();
      const { slowest, now } = await playToTheEnd(core, run);
      measurements.large_run_ms = performance.now() - started;
      measurements.slowest_call_ms = slowest;
      check(now[RUN.registered] === BigInt(COUNT), `all phones registered, not ${now[RUN.registered]}`);
      core.close();
      started = performance.now();
      const { file } = await Core.record({ scenario });
      measurements.large_record_ms = performance.now() - started;
      check(file.size > 1_000_000_000, `it is large, not ${file.size}`);
    });
    measurements.longest_freeze_ms = measurements.freeze.longest;
  },
};

const measurements = {};
let error;
for (const [name, test] of Object.entries(tests)) {
  try {
    await test(measurements);
  } catch (reason) {
    error = `${name}: ${reason.stack ?? reason}`;
    break;
  }
}
await fetch("/report", { method: "POST", body: JSON.stringify({ error, measurements }) });
