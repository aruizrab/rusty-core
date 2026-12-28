import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, test } from "node:test";
import { load, open } from "../run/load.ts";
import { MOST_SITES, type Radio } from "../run/radio.ts";
import { NONE, type Run } from "../run/run.ts";
import { linesNow, linksOfPhones } from "./lines.ts";
import { network, plan } from "./network.ts";
import { changesOf, Past, placeOfFault, statusOfNode } from "./past.ts";
import { Play } from "./play.ts";
import { phonesOnMap, plotOf, scaleOf, Where } from "./where.ts";

const parquet = new File([await readFile(new URL("../../example/events.parquet", import.meta.url))], "events.parquet");
const { source } = await open({ name: "example", parquet });
const { run } = await load(source, {}, () => {});
const radio = run.radio as Radio;
const node = (name: string, of = run) => of.nodes.indexOf(name);
const [bus, west, east] = [node("bus-1"), node("west"), node("east")];
const first = radio.handovers.find(({ phone }) => phone === bus) as Radio["handovers"][number];

/** The example with other parts of what it says about the radio. */
const other = (change: Partial<Radio>): Run => ({ ...run, radio: { ...radio, ...change } });

describe("the map", () => {
  test("has the gNBs 600 m apart, with a scale and north above", () => {
    const plot = plotOf(run);
    assert.ok(plot);
    const [a, b] = [west, east].map((gnb) =>
      plot.at(plot.sites.find((site) => site.node === gnb) as Radio["sites"][0]),
    );
    assert.ok(a && b);
    assert.ok(Math.abs(b[0] - a[0] - 60_000 * plot.scale) < 1e-6);
    assert.equal(a[1], b[1]);
    assert.ok(plot.at({ x: 0, y: 3000 })[1] < a[1]);
    assert.ok(plot.right <= 335 && plot.left >= 335 - 700, "it ends before the core");
    const none = new Int32Array();
    const measured = { row: none, node: none, x: none, y: none, gnb: none, rsrp: none, sinr: none };
    const early = plotOf(other({ measured }));
    assert.ok(early);
    const room = 0.2 * 60_000 * early.scale - 1e-6;
    const [x, y] = early.at(early.sites.find(({ node }) => node === west) as Radio["sites"][0]);
    assert.ok(x - early.left >= room && y - early.top >= room, "there is room before phones say where they are");
  });

  test("is there only if the place of every gNB is known, and not for too many", () => {
    assert.equal(plotOf({ ...run, radio: undefined } as unknown as Run), undefined);
    assert.equal(plotOf(other({ sites: radio.sites.slice(1) })), undefined);
    const many = Array.from({ length: MOST_SITES + 1 }, () => radio.sites[0] as Radio["sites"][0]);
    const roles = [...run.roles.filter((role) => role !== "gnb"), ...many.map(() => "gnb" as const)];
    assert.equal(plotOf({ ...other({ sites: many }), roles }), undefined);
    assert.ok(plotOf({ ...other({ sites: many.slice(1) }), roles: roles.slice(0, -1) }));
  });

  test("shows every gNB, also those at the same place", () => {
    const [site] = radio.sites as [Radio["sites"][0]];
    const same = other({ sites: radio.sites.map(({ node: one }) => ({ ...site, node: one })) });
    const [a, b] = network(same, plan(same), new Set()).marks.filter(({ role }) => role === "gnb");
    assert.ok(a && b);
    assert.ok(Math.hypot(a.x - b.x, a.y - b.y) > 54, "they do not touch");
  });

  test("draws a gNB beside its place only if it would touch another, and says so", () => {
    const [site] = radio.sites as [Radio["sites"][0]];
    const none = new Int32Array();
    const measured = { row: none, node: none, x: none, y: none, gnb: none, rsrp: none, sinr: none };
    const drawn = (across: number[]) => {
      const many = {
        ...other({ sites: across.map((x, at) => ({ ...site, node: at, x: x * 100, y: 0 })), measured }),
        nodes: across.map((_, at) => `gnb-${at}`),
        roles: across.map(() => "gnb" as const),
        gnbs: across.map((_, at) => at),
        phones: [],
      };
      const plot = plotOf(many);
      const { marks } = network({ ...many, count: 0 }, plan({ ...many, count: 0 }), new Set());
      for (const [at, one] of marks.entries()) {
        const place = plot?.at({ x: (across[at] as number) * 100, y: 0 });
        assert.deepEqual(one.site ?? [one.x, one.y], place, "its place is there in any case");
        for (const two of marks.slice(at + 1)) {
          assert.ok(Math.hypot(one.x - two.x, one.y - two.y) >= 54, `${one.name} and ${two.name} touch`);
        }
      }
      return marks.map((mark) => mark.site !== undefined);
    };
    assert.deepEqual(drawn([0, 30, 60, 1200]), [false, true, true, false]);
    assert.deepEqual(drawn([0, 600, 1200]), [false, false, false]);
    assert.equal(drawn(Array.from({ length: 40 }, () => 0)).filter((isAway) => !isAway).length, 1);
    drawn(Array.from({ length: 40 }, (_, at) => at * 30));
  });

  test("has nobody on it whose place is not known", () => {
    const net = network(run, plan(run), new Set());
    const unknown = net.marks.filter(({ role, isPlaced }) => role === "phone" && !isPlaced);
    assert.deepEqual(
      unknown.map(({ name }) => name),
      ["phone-1"],
    );
    const left = plotOf(run)?.left ?? 0;
    assert.ok(unknown.every(({ x }) => x < left - 100));
  });

  test("has room when all are at the same place", () => {
    const [site] = radio.sites;
    const none = new Int32Array();
    const measured = { row: none, node: none, x: none, y: none, gnb: none, rsrp: none, sinr: none };
    const alone = { ...other({ sites: [site as Radio["sites"][0]], measured }), roles: ["gnb" as const] };
    const plot = plotOf(alone);
    assert.deepEqual(plot?.at(site as Radio["sites"][0]), [335, 215]);
    assert.ok(Number.isFinite(plot?.scale));
  });

  test("has a scale with a round length that fits", () => {
    assert.deepEqual(scaleOf(0.5), { meters: 200, pixels: 100 });
    assert.deepEqual(scaleOf(1), { meters: 100, pixels: 100 });
    assert.deepEqual(scaleOf(0.021), { meters: 5000, pixels: 105 });
  });
});

describe("where a phone is", () => {
  const where = new Where(run);
  const { row, node: nodes, x } = radio.measured;
  const own = Array.from(row.keys()).filter((at) => nodes[at] === bus);
  const time = (at: number) => run.time[row[own[at] as number] as number] as number;

  test("is what it reported, and between two reports it is on the way", () => {
    for (const at of [0, 5, 100]) assert.equal(where.at(bus, time(at))?.x, x[own[at] as number]);
    const middle = where.at(bus, (time(5) + time(6)) / 2);
    assert.equal(middle?.x, ((x[own[5] as number] as number) + (x[own[6] as number] as number)) / 2);
    assert.equal(where.at(bus, 1e15)?.x, x[own.at(-1) as number], "it stays at the end");
  });

  test("is not known before its first report, except where that will be", () => {
    assert.equal(where.isThere(bus, time(0) - 1), false);
    assert.equal(where.isThere(bus, time(0)), true);
    assert.equal(where.at(bus, 0)?.x, x[own[0] as number]);
    assert.equal(where.has(node("phone-1")), false);
    const there = run.nodes.filter((_, one) => where.isThere(one, 1e15));
    assert.deepEqual(there.sort(), ["bus-1", "bus-2"]);
    assert.equal(where.at(node("phone-1"), 0), undefined);
  });

  test("comes with the last signal", () => {
    const at = own[7] as number;
    const expected = { gnb: west, rsrp: radio.measured.rsrp[at], sinr: radio.measured.sinr[at] };
    assert.deepEqual(where.signal(bus, row[at] as number), expected);
    assert.deepEqual(where.signal(bus, (row[own[8] as number] as number) - 1), expected);
    assert.equal(where.signal(bus, (row[own[0] as number] as number) - 1), undefined);
  });
});

describe("a handover", () => {
  const net = network(run, plan(run), new Set());
  const past = new Past(run, changesOf(run), net, undefined);

  test("goes on from what the phone says to its arrival, and only then moves its line", () => {
    past.seek(first.reason - 1);
    assert.equal(past.handoverOf(bus), undefined);
    past.seek(first.reason);
    assert.equal(past.handoverOf(bus)?.to, east);
    assert.equal(past.cell[bus], west);
    assert.deepEqual(statusOfNode(past, bus, "phone"), { is: "busy", words: "… goes to east over Xn" });
    past.seek(first.end - 1);
    assert.equal(past.cell[bus], east, "its first message there comes before its report");
    assert.equal(past.handoverOf(bus), undefined);
    past.seek(first.end);
    assert.equal(past.cell[bus], east);
    assert.equal(past.handoverOf(bus), undefined);
    assert.deepEqual(past.where.handover(bus, first.end), { handover: first, is: "done" });
  });

  test("that ends without the phone at the new gNB leaves the line where it is", () => {
    const failed = { ...first, end: first.row + 1, isDone: false };
    const where = new Where(other({ handovers: [failed] }));
    assert.equal(where.handover(bus, first.row)?.is, "going on");
    assert.equal(where.handover(bus, first.row + 1)?.is, "failed");
  });

  test("is done until the phone says that the new gNB did not answer", () => {
    const where = new Where(other({ handovers: [{ ...first, lost: first.end + 5 }] }));
    assert.equal(where.handover(bus, first.end + 4)?.is, "done");
    assert.equal(where.handover(bus, first.end + 5)?.is, "failed");
  });

  test("is something to run until", () => {
    const all = Int32Array.from({ length: run.count }, (_, row) => row);
    const play = new Play(run, { value: all } as never);
    play.runUntil("handover");
    assert.equal(play.moving.value?.row, first.reason);
  });
});

test("a phone without a connection changes its gNB when it reports another one", () => {
  const at = radio.measured.node.indexOf(bus);
  const gnb = radio.measured.gnb.slice();
  const later = Array.from(gnb.keys()).filter((one) => radio.measured.node[one] === bus)[3] as number;
  gnb[later] = east;
  const changes = changesOf(other({ measured: { ...radio.measured, gnb } }));
  assert.equal(changes.first[bus], radio.measured.gnb[at]);
  const row = radio.measured.row[later] as number;
  assert.ok(
    changes.row.some((one, change) => one === row && changes.node[change] === bus && changes.value[change] === east),
  );
});

describe("a group on the map", () => {
  // As if the example had more phones than get marks of their own.
  const plans = plan(run);
  const nodes = [bus, node("bus-2")];
  const bundles = [
    ...plans.bundles.filter(({ role }) => role !== "phone"),
    { key: "group bus", role: "phone" as const, name: "bus", nodes },
  ];
  const end = run.time[run.count - 1] as number;

  test("has its phones at their places from when they are there, without a line of the group", () => {
    const net = network(run, { ...plans, bundles }, new Set());
    assert.deepEqual(phonesOnMap(net, 0), []);
    assert.deepEqual(
      phonesOnMap(net, end).map(({ node: one }) => one),
      nodes,
    );
    const past = new Past(run, changesOf(run), net, undefined);
    past.seek(run.count - 1);
    assert.deepEqual(linksOfPhones(net, past.cell), []);
    const mark = net.marks.findIndex(({ key }) => key === "group bus");
    for (const [from, to] of [
      [bus, west],
      [west, bus],
    ]) {
      const sent = run.node.findIndex((one, row) => one === from && run.peer[row] === to && run.message[row] !== NONE);
      const message = new Int32Array(run.count).fill(sent);
      assert.equal(placeOfFault(net, { ...run, message }, sent), String(mark), "a fault is at the group");
    }
  });

  test("leaves out the phone that has a mark of its own, which has a line", () => {
    const net = network(run, { ...plans, bundles }, new Set([bus]));
    assert.deepEqual(
      phonesOnMap(net, end).map(({ node: one }) => one),
      [node("bus-2")],
    );
    const mark = net.marks[net.markOf[bus] as number];
    assert.deepEqual([mark?.isPlaced, mark?.isGroup], [true, false]);
    const past = new Past(run, changesOf(run), net, undefined);
    past.seek(run.count - 1);
    const links = linksOfPhones(net, past.cell);
    assert.equal(links.length, 1);
    assert.ok(linesNow(net, links, undefined, undefined).lines.length > links.length);
  });
});

test("a run without places looks as before", () => {
  const { radio: _, ...plain } = run;
  const net = network(plain, plan(plain), new Set());
  assert.equal(net.plot, undefined);
  assert.ok(net.marks.every(({ isPlaced }) => !isPlaced));
  assert.deepEqual(phonesOnMap(net, 1e12), []);
});
