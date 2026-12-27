import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { derive } from "../run/derive.ts";
import { TableBuilder } from "../run/run.ts";
import { linesNow, linksOfPhones, MOST_STRIKES, strikesNow } from "./lines.ts";
import { linkKey, MOST, network, plan } from "./network.ts";
import { changesOf, Past, type Strike } from "./past.ts";

/** Each phone of ten groups is on another gNB, and all gNBs talk to each other. */
function large(gnbs: number) {
  const table = new TableBuilder();
  let id = 0;
  const send = (node: string, peer: string, on: string) =>
    table.add({ id: id++, time: 0, node, peer, kind: "sent", interface: on, name: "Something", place: 0 });
  send("amf", "smf", "nsmf");
  send("smf", "upf", "n4");
  for (let gnb = 1; gnb <= gnbs; gnb++) {
    send(`gnb-${gnb}`, "amf", "n2");
    send(`gnb-${gnb}`, "upf", "n3");
    for (let other = 1; other < gnb; other++) send(`gnb-${gnb}`, `gnb-${other}`, "xn");
    for (const group of "abcdefghij") send(`${group}-${gnb}`, `gnb-${gnb}`, "n1");
    // Most phones of this group are at the last gNB.
    send(`a-${gnb + gnbs}`, `gnb-${gnbs}`, "n1");
  }
  const run = derive(table.finish());
  const net = network(run, plan(run), new Set([run.nodes.indexOf("a-1")]));
  const cells = new Past(run, changesOf(run), net, undefined).cell;
  const mark = (name: string) => net.marks.findIndex((other) => other.name === name);
  return { net, ofPhones: linksOfPhones(net, cells), mark };
}

describe("the lines of a network", () => {
  test("are all there if they fit", () => {
    const { net, ofPhones } = large(3);
    const { lines, left } = linesNow(net, ofPhones, undefined, undefined);
    assert.equal(left, 0);
    assert.equal(lines.length, 2 + 3 * 2 + 3 + 10 * 3 + 1 - 1);
  });

  test("of the core stay when not all fit, and it is known how many do not", () => {
    const { net, ofPhones, mark } = large(24);
    const { lines, left } = linesNow(net, ofPhones, undefined, undefined);
    const count = (on: string) => lines.filter((link) => link.on.some((group) => group === on)).length;
    assert.deepEqual([count("N2"), count("N3"), count("N4"), count("SBI"), count("Xn")], [24, 24, 1, 1, 0]);
    assert.ok(count("N1") > 0);
    assert.ok(left > 0);
    assert.equal(lines.length + net.marks.length + MOST_STRIKES, MOST);
    const most = linkKey(mark("a"), mark("gnb-24"));
    assert.equal(ofPhones[0]?.key, most, "first the line of the most phones");
  });

  test("always include what moves and what is lit", () => {
    const { net, ofPhones, mark } = large(24);
    const live = linkKey(mark("gnb-1"), mark("gnb-2"));
    const old = linkKey(mark("a-1"), mark("gnb-9"));
    const { lines } = linesNow(net, ofPhones, live, new Set([old]));
    assert.deepEqual(
      lines.slice(0, 2).map(({ key, on }) => [key, on]),
      [
        [live, ["Xn"]],
        [old, ["N1"]],
      ],
      "also the line to a gNB that the phone has left",
    );
  });
});

describe("the places of faults", () => {
  test("are marked one by one while they fit", () => {
    const { net, mark } = large(3);
    const strikes = new Map<string, Strike>([[linkKey(mark("gnb-1"), mark("amf")), { count: 2, row: 7 }]]);
    assert.deepEqual(strikesNow(net.marks, strikes), strikes);
  });

  test("move to the gNBs when there are too many, and none is lost", () => {
    const { net, mark } = large(24);
    const strikes = new Map<string, Strike>();
    for (const [at, { key }] of net.links.entries()) strikes.set(key, { count: 2, row: at });
    strikes.set(String(mark("upf")), { count: 1, row: 5000 });
    const last = linkKey(mark("j"), mark("gnb-24"));
    strikes.set(last, { count: 1, row: 9000 });
    assert.ok(strikes.size > MOST_STRIKES);
    const merged = strikesNow(net.marks, strikes);
    assert.ok(merged.size <= MOST_STRIKES);
    const sum = (all: Iterable<Strike>) => Array.from(all).reduce((total, { count }) => total + count, 0);
    assert.equal(sum(merged.values()), sum(strikes.values()));
    assert.equal(merged.get(String(mark("gnb-24")))?.row, 9000);
    assert.equal(merged.get(String(mark("upf")))?.row, 5000);
  });
});
