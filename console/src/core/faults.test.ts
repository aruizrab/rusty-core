import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { create, toBinary } from "@bufbuild/protobuf";
import { parse } from "yaml";
import { EventSchema, StreamEventsResponseSchema } from "../generated/rusty_core/control/v1alpha1/control_pb.js";
import { LiveSource } from "../run/live.ts";
import { load } from "../run/load.ts";
import { armedIn, breakLine, deedsOf, doesOn, type Line, lineBetween, newStep, sayWish, type Wish } from "./faults.ts";
import type { Action } from "./live.ts";

type Row = { at?: number; node: string; peer?: string; kind?: string; on?: string; cause?: number; name?: string };

async function runOf(rows: Row[]) {
  const source = new LiveSource();
  const events = rows.map(({ at = 0, node, peer, kind = "sent", on, cause, name }, id) =>
    create(EventSchema, {
      ...{ id: BigInt(id), timeNs: BigInt(at * 1e9), node, kind },
      ...(peer !== undefined && { peer }),
      ...(on !== undefined && { interface: on }),
      ...(name !== undefined && { name }),
      ...(cause !== undefined && { cause: BigInt(cause) }),
    }),
  );
  source.append(toBinary(StreamEventsResponseSchema, create(StreamEventsResponseSchema, { events })));
  return (await load(source, {}, () => {})).run;
}

const network = await runOf([
  { node: "timeline", peer: "car-1", on: "command" },
  { node: "timeline", peer: "car-2", on: "command" },
  { node: "car-1", peer: "gnb-1", on: "n1" },
  { node: "car-2", peer: "gnb-1", on: "radio" },
  { node: "gnb-1", peer: "amf", on: "n2" },
  { node: "gnb-1", peer: "gnb-2", on: "xn" },
  { node: "gnb-2", peer: "amf", on: "n2" },
  { node: "amf", peer: "smf", on: "nsmf" },
  { node: "upf", peer: "smf", on: "n4" },
  { node: "gnb-1", peer: "upf", on: "n3" },
  { node: "upf", peer: "internet", on: "n6" },
  { node: "upf", peer: "far", on: "n9" },
]);
const nodes = (...names: string[]) => new Set(names.map((name) => network.nodes.indexOf(name)));
const line = (row: number, one: string[], other: string[]) =>
  lineBetween(network, nodes(...one), nodes(...other), row) as Line;
const wish: Wish = { does: "drop", which: "next", way: "both", length: "10", later: "1s" };
const steps = (line: Line, own: Partial<Wish>) =>
  parse(breakLine(line, { ...wish, ...own }, "by-hand-1").change).timeline;

describe("a fault on a line", () => {
  test("is on the interface of its messages, from the radio to the core", () => {
    const lines = [
      line(2, ["gnb-1"], ["car-1"]),
      line(3, ["car-2"], ["gnb-1"]),
      line(4, ["amf"], ["gnb-1"]),
      line(5, ["gnb-1"], ["gnb-2"]),
      line(7, ["amf"], ["smf"]),
      line(8, ["upf"], ["smf"]),
      line(9, ["upf"], ["gnb-1"]),
      line(10, ["upf"], ["internet"]),
    ];
    assert.deepEqual(
      lines.map(({ interface: on, ends: [a, b] }) => [on, a.name, b.name]),
      [
        ["radio", "car-1", "gnb-1"],
        ["radio", "car-2", "gnb-1"],
        ["n2", "gnb-1", "amf"],
        ["xn", "gnb-1", "gnb-2"],
        ["sbi", "amf", "smf"],
        ["n4", "upf", "smf"],
        ["n3", "gnb-1", "upf"],
        ["n6", "upf", "internet"],
      ],
    );
    assert.equal(line(0, ["timeline"], ["car-1"]), undefined, "what the timeline says is not on a network");
    assert.equal(line(11, ["upf"], ["far"]), undefined, "the scenario has no word for N9");
    assert.deepEqual(doesOn(lines[0] as Line), ["drop", "delay", "change", "duplicate"]);
    assert.deepEqual(doesOn(lines[4] as Line), ["drop", "delay", "duplicate"], "without octets, there is no damage");
  });

  test("becomes one step for each direction", () => {
    const n2 = line(4, ["gnb-1"], ["amf"]);
    const [there, back] = [
      { interface: "n2", from: "gnb-1", to: "amf" },
      { interface: "n2", from: "amf", to: "gnb-1" },
    ];
    assert.deepEqual(steps(n2, {}), {
      "by-hand-1": { at: "0s", who: there, do: "drop", count: 1 },
      "by-hand-1-back": { at: "0s", who: back, do: "drop", count: 1 },
    });
    assert.deepEqual(steps(n2, { way: "there", which: "all" }), {
      "by-hand-1": { at: "0s", who: there, do: "drop", for: "10s" },
    });
    assert.deepEqual(steps(n2, { way: "back", which: "half", does: "delay", length: "" }), {
      "by-hand-1": { at: "0s", who: back, do: "delay", chance: "50%", by: "1s" },
    });
    assert.deepEqual(steps(n2, { way: "back", which: "tenth", does: "duplicate", length: "60", later: "100ms" }), {
      "by-hand-1": { at: "0s", who: back, do: "duplicate", for: "60s", chance: "10%", by: "100ms" },
    });
  });

  test("names no node for a group, because a step can name only one", () => {
    const cars = line(2, ["car-1", "car-2"], ["gnb-1"]);
    assert.deepEqual(
      Object.values<{ who: object }>(steps(cars, {})).map(({ who }) => who),
      [
        { interface: "radio", to: "gnb-1" },
        { interface: "radio", from: "gnb-1" },
      ],
    );
    assert.equal(sayWish(cars, { ...wish, way: "back" }), "the next message from gnb-1 to any phone lost");
    const gnbs = line(4, ["gnb-1", "gnb-2"], ["amf"]);
    assert.equal(sayWish(gnbs, { ...wish, which: "all" }), "all messages between any gNB and amf lost for 10 s");
  });

  test("says what it is", () => {
    const n2 = line(4, ["gnb-1"], ["amf"]);
    const say = (own: Partial<Wish>) => sayWish(n2, { ...wish, ...own });
    assert.equal(say({}), "the next message in each direction between gnb-1 and amf lost");
    assert.equal(
      say({ does: "delay", which: "half", way: "there", length: "" }),
      "half of the messages from gnb-1 to amf 1 s late from now on",
    );
    assert.equal(
      say({ does: "duplicate", which: "tenth", way: "back", length: "60", later: "100ms" }),
      "a tenth of the messages from amf to gnb-1 repeated after 0.1 s for 1 min",
    );
  });

  test("waits on its line until its time is over or it has struck", async () => {
    const run = await runOf([
      { node: "gnb-1", peer: "amf", on: "n2" },
      { node: "timeline", kind: "reported", name: "Changed", at: 1 },
      { node: "gnb-1", peer: "amf", on: "n2", at: 2 },
      { node: "gnb-1", peer: "amf", kind: "fault", cause: 2, name: "Dropped", at: 2 },
      { node: "gnb-1", peer: "car-1", on: "radio", at: 3 },
      { node: "gnb-1", peer: "car-1", kind: "fault", cause: 4, name: "Dropped", at: 3 },
      { node: "amf", peer: "gnb-1", on: "n2", at: 11 },
      { node: "amf", peer: "gnb-1", kind: "fault", cause: 6, name: "Dropped", at: 11 },
      { node: "amf", kind: "reported", name: "Late", at: 12 },
    ]);
    const plan = (own: Partial<Wish>): Action => {
      const { change, title, line: on } = breakLine(line(4, ["gnb-1"], ["amf"]), { ...wish, ...own }, "x");
      return { change, title, ...(on && { line: on }), after: 0, events: 1, event: 1 };
    };
    const until = (own: Partial<Wish>) => armedIn(run, [plan(own)]).map((armed) => [armed.from, armed.until]);
    assert.deepEqual(until({ way: "there" }), [[1, 4]], "its message was struck");
    assert.deepEqual(until({}), [[1, 8]], "one in each direction, and none on another line");
    assert.deepEqual(until({ which: "all" }), [[1, 6]], "10 seconds are over");
    assert.deepEqual(until({ which: "all", length: "60" }), [[1, Number.POSITIVE_INFINITY]]);
    assert.deepEqual(until({ which: "all", length: "" }), [[1, Number.POSITIVE_INFINITY]]);
    const { ends } = armedIn(run, [plan({})])[0] as { ends: readonly number[] };
    assert.deepEqual(
      ends.map((node) => run.nodes[node]),
      ["gnb-1", "amf"],
    );
    const restarted = { title: "amf restarted", node: "amf", change: "", after: 0, events: 1, event: 1 };
    assert.deepEqual(armedIn(run, [restarted]), []);
  });
});

describe("what can be done to a node", () => {
  const deeds = (name: string) => deedsOf(network, network.nodes.indexOf(name)).map((deed) => deed.name);

  test("is what a scenario can do", () => {
    assert.deepEqual(["amf", "smf", "upf"].flatMap(deeds), ["Restart it now", "Restart it now", "Restart it now"]);
    assert.deepEqual(deeds("gnb-1"), ["Restart it now", "Cut its N2 now"]);
    assert.deepEqual(["car-1", "timeline", "internet"].flatMap(deeds), []);
    const [restart, cut] = deedsOf(network, network.nodes.indexOf("gnb-1")).map(({ plan }) => plan("by-hand-1"));
    assert.deepEqual(parse(restart?.change ?? ""), {
      timeline: { "by-hand-1": { at: "0s", who: "gnb-1", do: "restart" } },
    });
    assert.deepEqual(
      [parse(cut?.change ?? "").timeline["by-hand-1"].do, cut?.title, cut?.node],
      ["disconnect", "gnb-1 cut off from the core", "gnb-1"],
    );
  });

  test("has a step with a name of its own", () => {
    const action = { title: "", node: "amf", change: "timeline:\n  by-hand-1: {}\n", after: 1, events: 2, event: 2 };
    assert.equal(newStep("", []), "by-hand-1");
    assert.equal(newStep("", [action]), "by-hand-2");
    assert.equal(newStep("timeline: {by-hand-2: {}}", [action]), "by-hand-3");
  });
});
