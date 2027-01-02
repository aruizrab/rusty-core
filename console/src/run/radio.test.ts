import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, test } from "node:test";
import { load, open, type Part } from "./load.ts";
import { betterAt, MOST_SITES, siteOf } from "./radio.ts";
import type { Run } from "./run.ts";

const parquet = new File([await readFile(new URL("../../example/events.parquet", import.meta.url))], "events.parquet");
const { source } = await open({ name: "example", parquet });
const read = async (part: Part = {}) => (await load(source, part, () => {})).run;
const run = await read();
const radioOf = (of: Run) => {
  assert.ok(of.radio);
  return of.radio;
};

/** Reads events that are written here. Numbers of nodes are text, because JavaScript would round them. */
const written = async (...events: object[]) => {
  const lines = events.map(
    (event, id) => `${JSON.stringify({ id, time_ns: id, ...event }).replace(/"#(\d+)"/g, "$1")}\n`,
  );
  const jsonl = new File(lines, "e.jsonl");
  const { source: own } = await open({ name: "written", jsonl });
  return (await load(own, {}, () => {})).run;
};
const antenna = { position: { x: 100, y: -200 }, height: 25, coverage: [{ rsrp: -7000, distance: 5000 }] };
const [ONE, TWO, PHONE] = ["#18446744073709551615", "#18446744073709551614", "#18446744073709551613"];
const start = [
  { node: "one", kind: "started", data: { number: ONE, antenna } },
  { node: "two", kind: "started", data: { number: TWO } },
  { node: "phone", kind: "started", data: { number: PHONE } },
  { node: "one", kind: "sent", peer: "amf", interface: "n2", name: "NgSetupRequest" },
  { node: "two", kind: "sent", peer: "amf", interface: "n2", name: "NgSetupRequest" },
  { node: "phone", kind: "sent", peer: "one", interface: "radio", name: "HearsBetter", data: TWO },
  { node: "one", kind: "received", cause: 5, peer: "phone", interface: "radio", name: "HearsBetter" },
];
const asks = { node: "one", kind: "reported", cause: 6, name: "HandoverRequested" };
const request = { ...asks, data: { phone: PHONE, to: TWO, path: "N2" } };

describe("the radio side of a run", () => {
  test("has the gNBs, every measurement and every handover", () => {
    const { sites, measured, handovers } = radioOf(run);
    const names = sites.map(({ node, x, y }) => [run.nodes[node], x, y]).sort();
    assert.deepEqual(names, [
      ["east", 60_000, 0],
      ["west", 0, 0],
    ]);
    const levels = sites[0]?.coverage.map(({ rsrp }) => rsrp);
    assert.deepEqual(levels, [-7000, -8000, -9000, -10_000, -11_000, -12_000]);
    const rows = Array.from({ length: run.count }, (_, row) => row);
    assert.equal(measured.row.length, rows.filter((row) => run.names[run.name[row] as number] === "Measured").length);
    const done = rows.filter((row) => run.names[run.name[row] as number] === "HandedOver");
    assert.deepEqual(
      handovers.map(({ end }) => end),
      done,
    );
    for (const { phone, from, to, path, row, reason, end, isDone } of handovers) {
      assert.equal(path, "Xn");
      assert.equal(isDone, true);
      assert.notEqual(from, to);
      assert.ok(reason < row && row < end);
      assert.equal(run.names[run.name[reason] as number], "HearsBetter");
      assert.equal(run.node[reason], phone);
    }
  });

  test("says how strong both gNBs were when a phone wanted the other one", async () => {
    const measured = (time_ns: number, gnb: string, rsrp: number, node = "phone") => ({
      ...{ node, kind: "reported", name: "Measured", time_ns },
      data: { position: { x: 0, y: 0 }, gnb, rsrp, sinr: 0 },
    });
    const [phone, better, received] = start.slice(4);
    const events = (...later: object[]) => [
      ...start.slice(0, 5).map((event) => ({ ...event, time_ns: 0 })),
      ...[
        { ...better, time_ns: 10 },
        { ...received, time_ns: 10 },
        { ...request, time_ns: 10 },
      ],
      ...later,
    ];
    assert.ok(phone);
    const done = { node: "phone", kind: "reported", name: "HandedOver", data: { to: TWO }, time_ns: 25 };
    const reason = 5;
    const whole = events(
      measured(10, ONE, -11_000),
      measured(20, ONE, -12_000),
      done,
      measured(30, TWO, -8000),
      measured(40, TWO, -7000),
    );
    const [one, two] = [0, 1];
    const run = await written(...whole);
    assert.deepEqual([run.nodes[one], run.nodes[two]], ["one", "two"]);
    const why = { from: one, to: two };
    assert.deepEqual(betterAt(run, reason), { ...why, before: -11_000, after: { rsrp: -8000, time: 30 } });
    assert.equal(betterAt(run, reason + 1), undefined);
    // What another phone hears says nothing, and neither does what this one heard somewhere else.
    const other = await written(
      ...events(
        measured(10, ONE, -1, "other"),
        measured(10, "#7", -1),
        done,
        measured(26, "#7", -9000),
        measured(30, TWO, -8000),
      ),
    );
    assert.deepEqual(betterAt(other, reason), why);
    // After a handover that failed, the phone can get there much later by another one.
    const failed = await written(
      ...events(
        measured(10, ONE, -11_000),
        measured(5000, TWO, -8000),
        { ...request, time_ns: 6000 },
        { ...done, time_ns: 7000 },
        measured(8000, TWO, -7000),
      ),
    );
    assert.deepEqual(betterAt(failed, reason), { ...why, before: -11_000 });
  });

  test("leaves out the places of more gNBs than a map can show", async () => {
    const gnbs = (count: number) =>
      Array.from({ length: count }, (_, at) => [
        { node: `gnb-${at}`, kind: "started", data: { number: `#${at}`, antenna } },
        { node: `gnb-${at}`, kind: "sent", peer: "amf", interface: "n2", name: "NgSetupRequest" },
      ]).flat();
    assert.equal(radioOf(await written(...gnbs(MOST_SITES))).sites.length, MOST_SITES);
    assert.equal(radioOf(await written(...gnbs(MOST_SITES + 1))).sites.length, 0);
  });

  test("is the same in a part of the run, with its own rows", async () => {
    const [handover] = radioOf(run).handovers;
    assert.ok(handover);
    const from = run.time[handover.reason] as number;
    for (const part of [{ span: { from, to: from + 1e9 } }, { phones: ["bus-1"] }]) {
      const cut = await read(part);
      const radio = radioOf(cut);
      assert.equal(radio.sites.length, 2, "the gNBs started before");
      assert.ok(radio.measured.row.length > 0 && radio.measured.row.length < radioOf(run).measured.row.length);
      for (const row of radio.measured.row) assert.equal(cut.names[cut.name[row] as number], "Measured");
      const [same] = radio.handovers;
      assert.ok(same);
      assert.equal(cut.id[same.end], run.id[handover.end]);
      assert.equal(cut.id[same.reason], run.id[handover.reason]);
    }
  });

  test("tells nodes apart whose numbers need 64 bits", async () => {
    const measured = { position: { x: 1, y: 2 }, gnb: TWO, rsrp: -9000, sinr: 100 };
    const found = await written(
      ...start,
      { node: "phone", kind: "reported", name: "Measured", data: measured },
      request,
      { node: "phone", kind: "reported", name: "HandedOver", data: { to: TWO } },
    );
    const { measured: columns, handovers } = radioOf(found);
    const node = (name: string) => found.nodes.indexOf(name);
    assert.deepEqual([...columns.gnb], [node("two")]);
    const expected = { phone: node("phone"), from: node("one"), to: node("two"), path: "N2" };
    assert.deepEqual(handovers, [{ ...expected, row: 8, reason: 5, end: 9, isDone: true, lost: -1 }]);
  });

  test("knows that a handover ended without success", async () => {
    const ends = [
      { node: "one", kind: "reported", cause: 7, name: "HandoverFailed", data: { phone: PHONE } },
      { node: "one", kind: "reported", cause: 7, name: "PhoneReleased", data: { phone: PHONE } },
      { node: "one", kind: "fault", name: "Restarted" },
      { node: "one", kind: "fault", name: "Failed" },
      { node: "one", kind: "step", name: "SwitchedOff" },
      request,
    ];
    for (const end of ends) {
      const { handovers } = radioOf(await written(...start, request, end));
      assert.deepEqual([handovers[0]?.end, handovers[0]?.isDone], [8, false], JSON.stringify(end));
    }
    const elsewhere = [
      { node: "two", kind: "reported", cause: 7, name: "PhoneReleased", data: { phone: PHONE } },
      { node: "two", kind: "fault", name: "Restarted" },
    ];
    const { handovers } = radioOf(await written(...start, request, ...elsewhere));
    assert.equal(handovers[0]?.end, -1);
  });

  test("knows why the old gNB gave up, if somebody told it", async () => {
    const fails = (cause: unknown) => ({
      node: "one",
      kind: "reported",
      cause: 7,
      name: "HandoverFailed",
      data: { phone: PHONE, cause },
    });
    const why = async (cause: unknown) => radioOf(await written(...start, request, fails(cause))).handovers[0]?.why;
    assert.equal(await why({ Xn: { RadioNetwork: "TxnRelocPrepExpiry" } }), "TxnRelocPrepExpiry");
    for (const none of [null, 7, {}, []]) assert.equal(await why(none), undefined);
  });

  test("knows that a phone got no answer where it went", async () => {
    const [done, lost] = ["HandedOver", "NotArrived"].map((name) => ({ node: "phone", kind: "reported", name }));
    const { handovers } = radioOf(await written(...start, request, done as object, lost as object));
    assert.deepEqual([handovers[0]?.end, handovers[0]?.isDone, handovers[0]?.lost], [8, true, 9]);
    const other = radioOf(await written(...start, lost as object, request, done as object));
    assert.equal(other.handovers[0]?.lost, -1, "that was before it");
  });

  test("leaves out what cannot be drawn", async () => {
    const good = { position: { x: 1, y: 2 }, gnb: ONE, rsrp: -9000, sinr: 100 };
    const bad = [
      { ...good, position: null },
      { ...good, position: { x: 1e12, y: 0 } },
      { ...good, rsrp: 0.5 },
      7,
      null,
    ];
    const rows = [good, ...bad, good].map((data) => ({ node: "phone", kind: "reported", name: "Measured", data }));
    const { measured } = radioOf(await written(...start, ...rows));
    assert.deepEqual([...measured.row], [start.length, start.length + rows.length - 1]);

    assert.equal(siteOf(0, "{"), undefined);
    assert.equal(siteOf(0, "null"), undefined);
    assert.equal(siteOf(0, '{"antenna":{"position":{"x":1}}}'), undefined);
    const coverage = [{ rsrp: -7000, distance: 5 }, { rsrp: -8000, distance: 5 }, null, { rsrp: -9000, distance: 9 }];
    assert.deepEqual(siteOf(0, JSON.stringify({ antenna: { ...antenna, coverage } }))?.coverage, [
      { rsrp: -7000, distance: 5 },
      { rsrp: -9000, distance: 9 },
    ]);
  });
});
