import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, test } from "node:test";
import { derive } from "../run/derive.ts";
import { load, open } from "../run/load.ts";
import { NONE, TableBuilder } from "../run/run.ts";
import { type Link, MOST, network, plan } from "./network.ts";
import { changesOf, Past, stateOf, statusOf } from "./past.ts";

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
      assert.ok(marks.length < MOST / 4, `${marks.length} marks`);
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
    assert.equal(statusOf(past, { ...group, role: "phone", x: 0, y: 0 }).words, "0 or more registered");
    const whole = new Past(run, changes, net, undefined);
    whole.seek(rowAt(30));
    assert.equal(statusOf(whole, { ...group, role: "phone", x: 0, y: 0 }).words, "3 registered");
  });
});
