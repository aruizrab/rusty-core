import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { create, fromBinary, toBinary } from "@bufbuild/protobuf";
import {
  ChangeRunResponseSchema,
  ControlService,
  type Run as CoreRun,
  type Event,
  EventSchema,
  RunSchema,
  RunState,
  StreamEventsResponseSchema,
} from "../generated/rusty_core/control/v1alpha1/control_pb.js";
import { LiveSource } from "../run/live.ts";
import { load } from "../run/load.ts";
import type { Transport } from "./client.ts";
import { actionsOf, did, hasTaken, nothingDone, rowOf } from "./history.ts";
import { Live, type Origin, type Plan } from "./live.ts";

const { method } = ControlService;
/** One step in each second, with two events. */
const STEPS = 12_000;

/** A core in which each event says what was changed before it, so another history gives other events. */
class Telling implements Transport {
  readonly place = "in a test";
  /** The runs that there are, with what was changed in them and all events. */
  readonly runs = new Map<string, { run: CoreRun; changes: string[]; events: Event[] }>();
  #number = 0;
  /** How many steps are made at once. The rest comes when somebody asks. */
  readonly #atOnce: number;
  readonly #until = new Map<string, number>();

  constructor(atOnce = Number.POSITIVE_INFINITY) {
    this.#atOnce = atOnce;
  }

  async call(name: string, request: Uint8Array) {
    if (name === "Hello") return toBinary(method.hello.output, create(method.hello.output, { version: "1" }));
    if (name === "CreateRun") {
      const run = create(RunSchema, {
        run: `run-${++this.#number}`,
        state: RunState.PAUSED,
        endNs: BigInt(STEPS * 1e9),
      });
      this.runs.set(run.run, { run, changes: [], events: [] });
      return toBinary(RunSchema, run);
    }
    if (name === "RestoreRun") {
      const { changes, count } = JSON.parse(fromBinary(method.restoreRun.input, request).snapshot);
      const run = create(RunSchema, { run: `run-${++this.#number}`, endNs: BigInt(STEPS * 1e9) });
      run.state = RunState.RESTORING;
      this.runs.set(run.run, { run, changes, events: [] });
      this.#until.set(run.run, count);
      return toBinary(RunSchema, run);
    }
    const { run: key } = fromBinary(method.getRun.input, request);
    const own = this.runs.get(key);
    if (!own) throw new Error(`there is no ${key}`);
    const { run, changes, events } = own;
    if (name === "SaveRun") {
      const snapshot = JSON.stringify({ changes, count: Number(run.steps) });
      return toBinary(method.saveRun.output, create(method.saveRun.output, { snapshot }));
    }
    if (name === "DeleteRun") {
      this.runs.delete(key);
      return new Uint8Array();
    }
    if (name === "ChangeRun") {
      const { change } = fromBinary(method.changeRun.input, request);
      if (change === "nonsense") throw new Error("this cannot be added");
      changes.push(change);
      const event = this.#add(own, "timeline", "Changed");
      return toBinary(ChangeRunResponseSchema, create(ChangeRunResponseSchema, { run, event }));
    }
    if (name === "Step") {
      const { to } = fromBinary(method.step.input, request);
      assert.equal(to.case, "event");
      const wanted = Number(to.value);
      // As the real one, it cannot go back.
      if (wanted < events.length) throw Object.assign(new Error("it does not come"), { code: 11 });
      this.#until.set(key, Number(run.steps) + Math.floor((wanted - events.length) / 2) + 1);
    }
    if (name === "Play") this.#until.set(key, Number(fromBinary(method.play.input, request).untilNs) / 1e9);
    const until = this.#until.get(key) ?? 0;
    for (let made = 0; made < this.#atOnce && Number(run.steps) < until; made++) {
      run.steps += 1n;
      run.timeNs = run.steps * 1_000_000_000n;
      this.#add(own, "amf", changes.join());
      this.#add(own, "smf", changes.join());
    }
    run.state = Number(run.steps) < until ? RunState.PLAYING : RunState.PAUSED;
    if (Number(run.steps) === STEPS) run.state = RunState.ENDED;
    return toBinary(RunSchema, run);
  }

  #add({ run, events }: { run: CoreRun; events: Event[] }, node: string, name: string): bigint {
    const id = BigInt(events.length);
    events.push(create(EventSchema, { id, timeNs: run.timeNs, node, kind: "reported", name }));
    run.events += 1n;
    return id;
  }

  async *stream(_: string, request: Uint8Array, { signal }: { signal: AbortSignal }) {
    const { run: key, after } = fromBinary(method.streamEvents.input, request);
    for (let cursor = Number(after); !signal.aborted; ) {
      const some = this.runs.get(key)?.events.slice(cursor, cursor + 700) ?? [];
      cursor += some.length;
      const answer = { events: some, cursor: BigInt(cursor) };
      if (some.length > 0) yield toBinary(StreamEventsResponseSchema, create(StreamEventsResponseSchema, answer));
      else await new Promise((resolve) => setTimeout(resolve, 1));
    }
  }

  close() {}
}

const plan = (change: string): Plan => ({ title: change, node: "amf", change });

async function begin(core = new Telling(), origin: Origin = { scenario: "" }) {
  const source = new LiveSource();
  const sink = {
    append: async (answer: Uint8Array) => source.append(answer),
    cut: (events: number) => source.cut(events),
  };
  const live = await Live.start(core, origin, sink);
  /** What the page has of the run: the name of each event, without repeating the last one. */
  const told = async () => {
    const { run } = await load(source, {}, () => {});
    assert.deepEqual([...run.id], [...run.id.keys()], "each event is there once");
    const names = Array.from(run.name, (name) => run.names[name]);
    return names.flatMap((name, at) => (at === 0 || name !== names[at - 1] ? [[at, name]] : []));
  };
  return { core, source, live, told };
}

describe("an action in a live run", () => {
  for (const atOnce of [Number.POSITIVE_INFINITY, 300]) {
    test(`happens after an event, and can be undone, with ${atOnce} steps at once`, async (t) => {
      const { core, source, live, told } = await begin(new Telling(atOnce));
      t.after(() => live.close());
      await live.goOn();
      assert.ok(source.events > 200);
      await live.act(plan("a"), 101);
      await live.goOn();
      assert.deepEqual(await told(), [
        [0, ""],
        [102, "Changed"],
        [103, "a"],
      ]);
      // The first of two events of a step, so it happens after the second.
      await live.act(plan("b"), 203);
      await live.goOn();
      const both = await told();
      assert.deepEqual(both, [
        [0, ""],
        [102, "Changed"],
        [103, "a"],
        [205, "Changed"],
        [206, "a,b"],
      ]);
      assert.equal(live.firstOther, 205);
      const actions = live.actions;

      await live.repeat(actions.slice(0, 1));
      assert.equal(source.events, 205, "what came before the other action is still there");
      await live.goOn();
      assert.deepEqual(await told(), both.slice(0, 3));
      await live.repeat([]);
      assert.equal(live.firstOther, 102);
      await live.goOn();
      assert.deepEqual(await told(), [[0, ""]]);
      await live.repeat(actions);
      await live.goOn();
      assert.deepEqual([await told(), live.actions], [both, actions]);
      assert.equal(core.runs.size, 1, "the core keeps only the run that is shown");
    });
  }

  test("in the past takes away what was done later, and undoing it brings that back", async (t) => {
    const { source, live, told } = await begin();
    t.after(() => live.close());
    await live.goOn();
    await live.act(plan("late"), 13_999);
    const before = live.actions;
    await live.act(plan("early"), undefined);
    assert.equal(live.firstOther, 0);
    await live.goOn();
    assert.deepEqual(await told(), [
      [0, "Changed"],
      [1, "early"],
    ]);
    await live.repeat(before);
    await live.goOn();
    assert.deepEqual(await told(), [
      [0, ""],
      [14_000, "Changed"],
      [14_001, "late"],
    ]);
    assert.ok(source.events > 14_001);
  });

  test("right after another one happens after it", async (t) => {
    const { live, told } = await begin();
    t.after(() => live.close());
    await live.goOn();
    await live.act(plan("a"), 101);
    await live.act(plan("b"), live.actions[0]?.event);
    await live.goOn();
    assert.deepEqual(await told(), [
      [0, ""],
      [102, "Changed"],
      [104, "a,b"],
    ]);
  });

  for (const atOnce of [Number.POSITIVE_INFINITY, 300]) {
    test(`can come after a run that was saved, with ${atOnce} steps at once`, async (t) => {
      const first = await begin(new Telling(atOnce));
      t.after(() => first.live.close());
      await first.live.goOn();
      assert.equal(first.live.saved, undefined);
      await first.live.act(plan("a"), undefined);
      await first.live.goOn();
      const snapshot = await first.live.save();
      const { count } = JSON.parse(snapshot);

      const { live, source, told, core } = await begin(new Telling(atOnce), { snapshot });
      t.after(() => live.close());
      assert.deepEqual([source.events, live.since, live.saved], [2 * count, 2 * count, count * 1e9]);
      await live.goOn();
      assert.ok(source.events > live.since, "it goes on from there");
      await live.act(plan("b"), live.since + 1);
      await live.goOn();
      const at = live.since + 2;
      assert.deepEqual(await told(), [
        [0, "a"],
        [at, "Changed"],
        [at + 1, "a,b"],
      ]);
      await live.repeat([]);
      await live.goOn();
      assert.deepEqual([await told(), core.runs.size], [[[0, "a"]], 1]);
    });
  }

  test("that the core refuses changes nothing", async (t) => {
    const { core, live, source, told } = await begin();
    t.after(() => live.close());
    await live.goOn();
    await live.act(plan("a"), 101);
    await live.goOn();
    const [before, events] = [await told(), source.events];
    await assert.rejects(live.act(plan("nonsense"), 50), /cannot be added/);
    assert.deepEqual([await told(), source.events, live.actions.length, core.runs.size], [before, events, 1, 1]);
    await live.goOn();
    assert.ok(source.events > events, "it can still go on");
  });
});

describe("the history of actions", () => {
  const [a, b, c] = ["a", "b", "c"].map((change, at) => ({ ...plan(change), after: at, events: at, event: at })) as [
    never,
    never,
    never,
  ];

  test("forgets what was undone once something else is done", () => {
    const two = did(did(nothingDone, [a]), [a, b]);
    assert.deepEqual([actionsOf(two), hasTaken(two), two.at], [[a, b], false, 2]);
    const other = did({ ...two, at: 1 }, [a, c]);
    assert.deepEqual([other.lists, hasTaken(other)], [[[], [a], [a, c]], false]);
    assert.ok(hasTaken(did(other, [b])));
    assert.ok(!hasTaken({ ...other, at: 0 }));
  });

  test("shows where an action strikes, and not another fault", async () => {
    const source = new LiveSource();
    const rows: [string, string, number | undefined][] = [
      ["amf", "started", undefined],
      ["timeline", "reported", undefined],
      ["amf", "fault", 0],
      ["timeline", "step", 1],
      ["gnb", "fault", 3],
      ["amf", "fault", 3],
    ];
    const events = rows.map(([node, kind, cause], at) =>
      create(EventSchema, { id: BigInt(at), node, kind, ...(cause !== undefined && { cause: BigInt(cause) }) }),
    );
    source.append(toBinary(StreamEventsResponseSchema, create(StreamEventsResponseSchema, { events })));
    const { run } = await load(source, {}, () => {});
    assert.equal(rowOf(run, { node: "amf", events: 1 }), 5);
    assert.equal(rowOf(run, { node: "gnb", events: 1 }), 4);
    assert.equal(rowOf(run, { node: "smf", events: 1 }), 1);
    assert.equal(rowOf(run, { events: 1 }), 1, "a fault on a line strikes no node");
  });
});
