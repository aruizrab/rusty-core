import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { derive } from "../run/derive.ts";
import { TableBuilder } from "../run/run.ts";
import {
  type Between,
  countUntil,
  endsNow,
  inside,
  MOST_WINDOWS,
  messagesBetween,
  namesOf,
  type Open,
  opened,
  sharesWith,
} from "./between.ts";
import type { Mark } from "./network.ts";

const table = new TableBuilder();
let id = 0;
const add = (node: string, kind: string, peer: string, on: string | null, cause?: number) =>
  table.add({ id: id++, time: id, node, peer, kind, interface: on, name: "Something", place: 0, cause });
add("one", "sent", "gnb", "n1");
add("gnb", "received", "one", "n1", 0);
add("gnb", "sent", "amf", "n2", 1);
add("amf", "received", "gnb", "n2", 2);
add("amf", "sent", "gnb", "n2", 3);
add("two", "sent", "gnb", "n1");
add("gnb", "fault", "two", "n1", 5);
add("gnb", "sent", "amf", "n2", 5);
add("gnb", "received", "outside", "n2");
const run = derive(table.finish());
const node = (name: string) => run.nodes.indexOf(name);
const ends = (a: string[], b: string[]): Between => ({
  key: "",
  names: ["", ""],
  ends: ["", ""],
  a: new Set(a.map(node)),
  b: new Set(b.map(node)),
});
const mark = (name: string, role: Mark["role"] = "gnb"): Mark => ({
  key: `node ${name}`,
  role,
  name,
  nodes: [node(name)],
  isGroup: false,
  isPlaced: false,
  x: 0,
  y: 0,
});

describe("the messages of a line", () => {
  test("are those in both directions, each once", () => {
    assert.deepEqual([...messagesBetween(run, ends(["gnb"], ["amf"]))], [2, 4, 7]);
    assert.deepEqual([...messagesBetween(run, ends(["amf"], ["gnb"]))], [2, 4, 7]);
  });

  test("are those of all that a mark stands for", () => {
    assert.deepEqual([...messagesBetween(run, ends(["one", "two"], ["gnb"]))], [0, 5]);
  });

  test("can be those of one phone, also inside of the core", () => {
    assert.deepEqual([...messagesBetween(run, ends(["gnb"], ["amf"]), node("two"))], [7]);
  });

  test("have what arrives from a node outside, which never says that it sent something", () => {
    assert.deepEqual([...messagesBetween(run, ends(["gnb"], ["outside"]))], [8]);
  });

  test("can be limited to a phone where others have some too, also before there are any", () => {
    const [one, two] = [node("one"), node("two")];
    assert.ok(sharesWith(run, ends(["gnb"], ["amf"]), one));
    assert.ok(sharesWith(run, ends(["one", "two"], ["gnb"]), one));
    assert.ok(!sharesWith(run, ends(["one"], ["gnb"]), one));
    assert.ok(!sharesWith(run, ends(["one"], ["gnb"]), two));
  });

  test("are counted up to a row, and with it", () => {
    const rows = Int32Array.of(2, 4, 7);
    assert.deepEqual(
      [-1, 1, 2, 3, 4, 7, 9].map((row) => countUntil(rows, row)),
      [0, 0, 1, 1, 2, 3, 3],
    );
  });
});

describe("the windows", () => {
  test("have what their marks stand for now, when a group changes", () => {
    const group = { ...mark("phones", "phone"), nodes: [node("one")] };
    const window = opened([], mark("gnb"), group)[0] as Open;
    const messages = (marks: Mark[]) => [...messagesBetween(run, endsNow(window, marks))];
    assert.deepEqual(messages([mark("gnb"), group]), [0]);
    assert.deepEqual(messages([{ ...group, nodes: [node("two")] }, mark("gnb")]), [5]);
    assert.equal(endsNow(window, [mark("gnb"), group]), window, "the same one, so that nothing is read again");
    assert.equal(endsNow(window, [mark("gnb")]), window, "a phone that is not followed any more has no mark");
  });

  test("come to the front when their line is chosen again, whichever end is first", () => {
    const [a, b, c] = [mark("one", "phone"), mark("gnb"), mark("amf", "function")];
    const two = opened(opened([], a, b), b, c);
    assert.equal(two.length, 2);
    const again = opened(two, b, a);
    assert.deepEqual(again, [two[1], two[0]]);
  });

  test("do not cover each other, and take a place that is free again", () => {
    const names = ["one", "two", "gnb", "amf"];
    let open: Open[] = [];
    for (const name of names) open = opened(open, mark(name), mark("outside"));
    assert.equal(new Set(open.map(({ x, y }) => `${x} ${y}`)).size, 4);
    const [first, ...rest] = open as [Open, ...Open[]];
    const next = opened(rest, mark("one"), mark("two")).at(-1) as Open;
    assert.deepEqual([next.x, next.y], [first.x, first.y]);
  });

  test("are not more than somebody can read", () => {
    let open: Open[] = [];
    for (let nth = 0; nth <= MOST_WINDOWS; nth++) open = opened(open, { ...mark("one"), key: `${nth}` }, mark("gnb"));
    assert.equal(open.length, MOST_WINDOWS);
    assert.ok(!open.some(({ key }) => key.startsWith("0")));
  });

  test("name their ends from the radio to the core", () => {
    assert.deepEqual(namesOf(mark("amf", "function"), mark("gnb")), ["gnb", "amf"]);
    assert.deepEqual(namesOf(mark("gnb"), mark("one", "phone")), ["one", "gnb"]);
    assert.deepEqual(namesOf(mark("gnb-10"), mark("gnb-2")), ["gnb-2", "gnb-10"]);
  });

  test("stay inside of the canvas, or at its start if they are larger", () => {
    assert.deepEqual(
      [inside(-5, 400, 120), inside(50, 400, 120), inside(900, 400, 120), inside(10, 90, 120)],
      [0, 50, 280, 0],
    );
  });
});
