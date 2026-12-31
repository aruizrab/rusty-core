import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, mock, test } from "node:test";
import { derive } from "../run/derive.ts";
import { load, open } from "../run/load.ts";
import { NONE, TableBuilder } from "../run/run.ts";
import { MOST_STRIKES } from "./lines.ts";
import { type Link, network, plan } from "./network.ts";
import { changesOf, Past, stateOf, statusOf, statusOfNode } from "./past.ts";

const parquet = new File([await readFile(new URL("../../example/events.parquet", import.meta.url))], "events.parquet");
const { source } = await open({ name: "example", parquet });
const { run } = await load(source, {}, () => {});
const node = (name: string) => run.nodes.indexOf(name);

/** A run in which each phone sends a message to a gNB, and each gNB to the AMF and all others. */
function large(phones: string[], gnbs: number) {
  const table = new TableBuilder();
  let id = 0;
  const send = (from: string, peer: string, on: string, name: string) =>
    table.add({ id: id++, time: 0, node: from, peer, kind: "sent", interface: on, name, place: 0 });
  for (let gnb = 1; gnb <= gnbs; gnb++) {
    send(`gnb-${gnb}`, "amf", "n2", "NgSetupRequest");
    for (let other = 1; other < gnb; other++) send(`gnb-${gnb}`, `gnb-${other}`, "xn", "XnSetupRequest");
  }
  for (const [at, phone] of phones.entries()) send(phone, `gnb-${(at % gnbs) + 1}`, "n1", "RegistrationRequest");
  return derive(table.finish());
}
const named = (prefix: string, count: number) => Array.from({ length: count }, (_, at) => `${prefix}-${at + 1}`);

describe("the network", () => {
  test("has a mark for each node of a small run, but not for the timeline", () => {
    const { marks, markOf, links } = network(run, plan(run), new Set());
    assert.deepEqual(marks.map(({ name }) => name).sort(), [
      "amf",
      "ausf",
      "bus-1",
      "bus-2",
      "east",
      "internet",
      "phone-1",
      "smf",
      "udm",
      "upf",
      "west",
    ]);
    assert.equal(markOf[node("timeline")], NONE);
    const name = ({ a, b, on }: Link) => [...[marks[a]?.name, marks[b]?.name].sort(), ...on].join(" ");
    const lines = links.map(name);
    assert.ok(lines.includes("amf west N2"));
    assert.ok(lines.includes("smf upf N4"));
    assert.equal(lines.at(-1), "east west Xn");
  });

  test("has the gNBs in the order in which people count, also in one mark, without sorting them here", () => {
    const names = named("gnb", 30);
    // In the table, gnb-10 can be before gnb-2.
    const table = new TableBuilder();
    for (const [id, node] of [...names].sort().entries()) {
      table.add({ id, time: 0, node, peer: "amf", kind: "sent", interface: "n2", name: "NgSetupRequest", place: id });
    }
    const many = derive(table.finish());
    const compare = mock.method(Intl, "Collator");
    const [gnbs] = plan(many).bundles.filter(({ role }) => role === "gnb");
    // A million long names would stop the page for a minute.
    assert.equal(compare.mock.callCount(), 0);
    compare.mock.restore();
    assert.deepEqual(
      gnbs?.nodes.map((node) => many.nodes[node]),
      names,
    );
  });

  test("makes one mark of phones with the same name, and puts the followed one next to it", () => {
    const many = large([...named("meters", 900), ...named("cameras", 3), "visitor"], 2);
    const plans = plan(many);
    const phones = network(many, plans, new Set()).marks.filter(({ role }) => role === "phone");
    assert.deepEqual(
      phones.map(({ name, nodes, isGroup }) => [name, nodes.length, isGroup]),
      [
        ["visitor", 1, false],
        ["cameras", 3, true],
        ["meters", 900, true],
      ],
    );
    const followed = many.nodes.indexOf("meters-17");
    const { marks, markOf } = network(many, plans, new Set([followed]));
    const own = marks[markOf[followed] as number];
    assert.deepEqual([own?.name, own?.nodes, own?.isGroup], ["meters-17", [followed], false]);
    const group = marks.find(({ name }) => name === "meters");
    assert.equal(group?.nodes.length, 899);
    assert.deepEqual([group?.x, group?.y], [phones[2]?.x, phones[2]?.y], "the group stays where it is");
  });

  test("does not take phones that never do anything for functions of the core", () => {
    const table = new TableBuilder();
    for (const [id, node] of ["nssf", ...named("idle", 30)].entries()) {
      table.add({ id, time: 0, node, kind: "started", place: 0 });
    }
    const many = derive(table.finish());
    const { marks } = network(many, plan(many), new Set());
    assert.deepEqual(
      marks.map(({ name, role, nodes }) => [name, role, nodes.length]),
      [
        ["idle", "phone", 30],
        ["nssf", "function", 1],
      ],
    );
  });

  test("puts more UPFs and servers below the first ones", () => {
    const table = new TableBuilder();
    const at = { time: 0, kind: "sent", name: "Data", place: 0 };
    for (const [id, [node, peer, on]] of [
      ["smf", "edge", "n4"],
      ["smf", "central", "n4"],
      ["west", "edge", "n3"],
      ["edge", "cache", "n6"],
      ["edge", "internet", "n6"],
      ["amf", "west", "n2"],
      ["west", "amf", "n2"],
    ].entries()) {
      table.add({ ...at, id, node: node as string, peer: peer as string, interface: on as string });
    }
    table.add({ ...at, id: 7, node: "west", peer: "amf", interface: "n2", name: "NgSetupRequest" });
    const several = derive(table.finish());
    const { marks } = network(several, plan(several), new Set());
    const of = (name: string) => marks.find((mark) => mark.name === name);
    assert.ok(marks.every(({ role, name }) => role === (name === "west" ? "gnb" : "function")));
    assert.deepEqual([of("edge")?.x, of("edge")?.y, of("central")?.x, of("central")?.y], [480, 365, 480, 483]);
    assert.deepEqual([of("cache")?.x, of("cache")?.y, of("internet")?.x, of("internet")?.y], [670, 365, 670, 483]);
    assert.deepEqual(several.nodes.map((name, node) => [name, several.parts[node]]).slice(0, 5), [
      ["smf", "smf"],
      ["edge", "upf"],
      ["central", "upf"],
      ["west", "upf"],
      ["cache", "internet"],
    ]);
  });

  test("puts a UPF that others pass packets to beside them", () => {
    const table = new TableBuilder();
    const at = { time: 0, kind: "sent", name: "Data", place: 0 };
    for (const [id, [node, peer, on]] of [
      ["phone", "west", "n1"],
      ["west", "amf", "n2"],
      ["smf", "central", "n4"],
      ["smf", "near", "n4"],
      ["west", "near", "n3"],
      ["near", "central", "n9"],
      ["central", "internet", "n6"],
    ].entries()) {
      table.add({ ...at, id, node: node as string, peer: peer as string, interface: on as string });
    }
    table.add({ ...at, id: 7, node: "west", peer: "amf", interface: "n2", name: "NgSetupRequest" });
    const chain = derive(table.finish());
    const { marks } = network(chain, plan(chain), new Set());
    const across = (name: string) => marks.find((mark) => mark.name === name)?.x ?? Number.NaN;
    assert.equal(across("near"), 480);
    assert.ok(across("near") < across("central") && across("central") < across("internet"));
  });

  test("draws functions of any name", () => {
    for (const name of ["constructor", "toString", "__proto__", "hasOwnProperty", ""]) {
      const table = new TableBuilder();
      const at = { time: 0, kind: "sent", interface: "nudm", name, place: 0 };
      table.add({ ...at, id: 0, node: name, peer: "ausf" });
      table.add({ ...at, id: 1, node: "ausf", peer: name });
      const strange = derive(table.finish());
      const { marks } = network(strange, plan(strange), new Set());
      assert.equal(marks.length, 2);
      assert.ok(marks.every(({ x, y }) => Number.isFinite(x) && Number.isFinite(y)));
      changesOf(strange);
    }
  });

  test("does not draw a timeline that did nothing", () => {
    const table = new TableBuilder();
    table.add({ id: 0, time: 0, node: "timeline", kind: "started", place: 0 });
    const empty = derive(table.finish());
    assert.deepEqual(network(empty, plan(empty), new Set()).marks, []);
  });

  test("calls phones other phones only next to a group", () => {
    const names = (more: string[]) => {
      const table = new TableBuilder();
      const alone = Array.from({ length: 30 }, (_, at) => `phone-${String.fromCharCode(97 + at)}`);
      for (const [id, node] of [...alone, ...more].entries())
        table.add({ id, time: 0, node, kind: "started", place: 0 });
      return plan(derive(table.finish())).bundles.map(({ name }) => name);
    };
    assert.deepEqual(names([]), ["phones"]);
    assert.deepEqual(names(["bus-1", "bus-2"]), ["bus", "other phones"]);
  });

  test("never has more marks and lines than can be drawn one by one", () => {
    const names = Array.from({ length: 40 }, (_, at) => named(`family${String.fromCharCode(97 + (at % 26))}${at}x`, 3));
    for (const gnbs of [1, 24, 25, 60]) {
      const { marks } = network(large(names.flat(), gnbs), plan(large(names.flat(), gnbs)), new Set([0]));
      assert.ok(marks.length < MOST_STRIKES, `${marks.length} marks`);
      assert.equal(
        marks.filter(({ role }) => role === "gnb").length,
        gnbs > 24 ? 2 : gnbs,
        "all in one mark, and one apart",
      );
    }
  });

  test("puts no two marks at the same place", () => {
    for (const [phones, gnbs] of [
      [named("phone", 6), 1],
      [["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"], 24],
      [["a", "a-1", "a-2", "b", "b-1", "b-2", "c-1", "c-2"], 9],
    ] as const) {
      const many = large([...phones], gnbs);
      const { marks } = network(many, plan(many), new Set([many.phones[1]?.node as number]));
      for (const one of marks) {
        for (const other of marks) {
          const apart = Math.hypot(one.x - other.x, one.y - other.y);
          assert.ok(one === other || apart > 50, `${one.name} and ${other.name} are ${apart} apart`);
        }
      }
    }
  });
});

describe("what nodes are doing", () => {
  const net = network(run, plan(run), new Set());
  const changes = changesOf(run);
  const rowAt = (seconds: number) => run.time.findLastIndex((time) => time <= seconds * 1e9);

  test("follows from what they said until then, forwards and backwards", () => {
    const past = new Past(run, changes, net, undefined);
    const phone1 = node("phone-1");
    const at = (seconds: number) => {
      past.seek(rowAt(seconds));
      return `${stateOf(past, phone1)} ${past.sessions[phone1]}`;
    };
    past.seek(NONE);
    assert.equal(stateOf(past, phone1), "unknown");
    assert.equal(at(1.5), "registering 0");
    assert.equal(at(18), "registered 0");
    assert.equal(at(20.5), "registered 1");
    assert.equal(at(46), "deregistered 0");
    assert.equal(at(1.5), "registering 0");
    assert.equal(stateOf(past, node("west")), "connected");
  });

  test("includes the gNB of a phone, also after a handover", () => {
    const past = new Past(run, changes, net, undefined);
    past.seek(NONE);
    assert.equal(run.nodes[past.cell[node("bus-1")] as number], "west");
    past.seek(rowAt(30));
    assert.equal(run.nodes[past.cell[node("bus-1")] as number], "east");
    assert.equal(run.nodes[past.cell[node("phone-1")] as number], "west");
  });

  test("knows that a gNB restarted, also if it was planned", () => {
    for (const kind of ["fault", "step"]) {
      const table = new TableBuilder();
      const at = { time: 0, node: "gnb-1", place: 0 };
      table.add({ ...at, id: 0, peer: "amf", kind: "sent", interface: "n2", name: "NgSetupRequest" });
      table.add({ ...at, id: 1, kind: "reported", name: "SetupComplete" });
      table.add({ ...at, id: 2, kind, name: "Restarted" });
      const planned = derive(table.finish());
      const past = new Past(planned, changesOf(planned), network(planned, plan(planned), new Set()), undefined);
      past.seek(1);
      assert.equal(stateOf(past, planned.nodes.indexOf("gnb-1")), "connected");
      past.seek(2);
      assert.equal(stateOf(past, planned.nodes.indexOf("gnb-1")), "disconnected", kind);
    }
  });

  test("includes where faults struck, for one phone or for all", () => {
    const struck = (phone: number | undefined, seconds: number) => {
      const past = new Past(run, changes, net, phone);
      past.seek(rowAt(seconds));
      return Array.from(past.strikes, ([key, { count }]) => [
        key
          .split(" ")
          .map((at) => net.marks[Number(at)]?.name)
          .sort()
          .join(" "),
        count,
      ]);
    };
    assert.deepEqual(struck(undefined, 0.5), []);
    assert.deepEqual(struck(node("phone-1"), 2), [["amf west", 1]]);
    assert.deepEqual(struck(node("bus-1"), 2), []);
    assert.ok(
      struck(node("bus-1"), 48).some(([place]) => place === "upf"),
      "a restart strikes everybody",
    );
  });

  test("does not claim to know what was before a part of a run", async () => {
    const { run: part } = await load(source, { span: { from: 30e9, to: 48e9 } }, () => {});
    const marks = network(part, plan(part), new Set());
    const past = new Past(part, changesOf(part), marks, undefined);
    past.seek(NONE);
    assert.equal(stateOf(past, part.nodes.indexOf("bus-1")), "unknown");
    const group = { key: "", role: "phone", name: "all", nodes: run.phones.map(({ node: at }) => at), isGroup: true };
    assert.equal(
      statusOf(past, { ...group, role: "phone", isPlaced: false, x: 0, y: 0 }).words,
      "0 or more registered",
    );
    const whole = new Past(run, changes, net, undefined);
    whole.seek(rowAt(30));
    assert.equal(statusOf(whole, { ...group, role: "phone", isPlaced: false, x: 0, y: 0 }).words, "3 registered");
  });

  describe("in a run made for it", () => {
    /** What `phone-1` and `phone-2` say, one event after the other. */
    const say = (events: [node: string, name: string][], cause?: number) => {
      const table = new TableBuilder();
      const at = { time: 0, place: 0 };
      table.add({
        ...at,
        id: 10,
        node: "gnb-1",
        peer: "amf",
        kind: "sent",
        interface: "n2",
        name: "NgSetupRequest",
        cause,
      });
      for (const [nth, [from, name]] of events.entries()) {
        const id = 11 + nth;
        if (name === "RegistrationRequest")
          table.add({ ...at, id, node: from, peer: "gnb-1", kind: "sent", interface: "n1", name });
        else table.add({ ...at, id, node: from, kind: "reported", name });
      }
      // Without a message, nothing tells that these are phones.
      for (const [nth, from] of ["phone-1", "phone-2"].entries())
        table.add({ ...at, id: 100 + nth, node: from, peer: "gnb-1", kind: "sent", interface: "n1", name: "Other" });
      const made = derive(table.finish());
      const past = new Past(made, changesOf(made), network(made, plan(made), new Set()), undefined);
      past.seek(made.count - 1);
      return { past, nodes: ["phone-1", "phone-2"].map((name) => made.nodes.indexOf(name)) };
    };
    const one = (events: string[], cause?: number) => {
      const { past, nodes } = say(
        events.map((name) => ["phone-1", name]),
        cause,
      );
      return statusOfNode(past, nodes[0] as number, "phone").words;
    };

    test("a gNB that failed is disconnected until it is set up again", () => {
      const table = new TableBuilder();
      const at = { time: 0, place: 0, node: "gnb-1" };
      table.add({ ...at, id: 10, peer: "amf", kind: "sent", interface: "n2", name: "NgSetupRequest" });
      for (const [nth, [kind, name]] of [
        ["reported", "SetupComplete"],
        ["fault", "Failed"],
        ["fault", "Started"],
        ["reported", "SetupComplete"],
      ].entries())
        table.add({ ...at, id: 11 + nth, kind: kind as string, name: name as string });
      const made = derive(table.finish());
      const past = new Past(made, changesOf(made), network(made, plan(made), new Set()), undefined);
      const states = [1, 2, 3, 4].map((row) => {
        past.seek(row);
        return stateOf(past, made.nodes.indexOf("gnb-1"));
      });
      assert.deepEqual(states, ["connected", "disconnected", "disconnected", "connected"]);
    });

    test("a registered phone stays registered when it asks again", () => {
      assert.equal(one(["RegistrationRequest"]), "… registering");
      assert.equal(one(["RegistrationRequest", "Registered", "RegistrationRequest"]), "✓ registered");
    });

    test("leaving the network ends the sessions", () => {
      assert.equal(one(["Registered", "SessionOpened"]), "✓ in a session");
      assert.equal(one(["Registered", "SessionOpened", "Deregistered", "Registered"]), "✓ registered");
    });

    test("in a part of a run, a request alone does not say that a phone is new", () => {
      assert.equal(one(["RegistrationRequest"], 3), "");
      assert.equal(one(["Deregistered", "RegistrationRequest"], 3), "… registering");
    });

    test("a group says first how many were refused", () => {
      const { past, nodes } = say([
        ["phone-1", "Registered"],
        ["phone-2", "RegistrationFailed"],
      ]);
      const group = {
        key: "",
        role: "phone",
        name: "phone",
        nodes,
        isGroup: true,
        isPlaced: false,
        x: 0,
        y: 0,
      } as const;
      assert.deepEqual(statusOf(past, group), { is: "bad", words: "✕ 1 refused" });
    });
  });
});
