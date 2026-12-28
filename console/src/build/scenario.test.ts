import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { describe, it } from "node:test";
import {
  addGnb,
  addGroup,
  addPhone,
  connect,
  disconnect,
  EMPTY,
  elementAt,
  elementsOf,
  History,
  hasRadio,
  move,
  Refusal,
  remove,
  rename,
} from "./scenario.ts";

const SCENARIOS = new URL("../../../scenarios/", import.meta.url);
const read = (name: string) => readFileSync(new URL(name, SCENARIOS), "utf8");

const SMALL = `format: 2
network:
  plmn: 999-70
gnbs:
  west: {id: 00000A/24, tracking_area: "0000AB"} # Behind the station.
  east:
    id: 000001/24
    tracking_area: "0000AB"

phones:
  # The one that everybody asks about.
  anna:
    supi: imsi-999700000000007
    gnb: west # For now.
groups:
  bus:
    count: 3
    first_supi: imsi-999700000000100
    gnbs: [west, east]
timeline:
  start: {at: 1s, who: anna, do: register}
  board: {at: 1s, who: bus, do: register}
  third: {at: 2s, who: bus-3, do: ping}
  lossy: {at: 2s, who: {interface: radio, from: west, to: anna}, do: drop}
  other: {at: 2s, who: {interface: n2}, do: drop}
`;

/** The lines that are new, with "+", and those that are gone, with "-". */
function changes(before: string, after: string): string[] {
  const [old, now] = [before.split("\n"), after.split("\n")];
  const left = [...now];
  const gone = old.filter((line) => {
    const at = left.indexOf(line);
    if (at >= 0) left.splice(at, 1);
    return at < 0;
  });
  return [...gone.map((line) => `-${line}`), ...left.map((line) => `+${line}`)];
}

describe("a scenario that people build", () => {
  it("lists what is in it", () => {
    assert.deepEqual(elementsOf(SMALL), [
      { kind: "gnbs", name: "west", gnbs: [], count: 1 },
      { kind: "gnbs", name: "east", gnbs: [], count: 1 },
      { kind: "phones", name: "anna", gnbs: ["west"], count: 1 },
      { kind: "groups", name: "bus", gnbs: ["west", "east"], count: 3 },
    ]);
    const moving = read("moving-phones.yaml");
    assert.deepEqual(elementsOf(moving)[1]?.position, { x: 500, y: 0 });
    assert.deepEqual([hasRadio(moving), hasRadio(SMALL)], [true, false]);
  });

  it("changes no other line of the files that come with the core", () => {
    for (const name of readdirSync(SCENARIOS).filter((one) => one.endsWith(".yaml"))) {
      const text = read(name);
      const { text: more, name: gnb } = addGnb(text);
      assert.ok(
        changes(text, more).every((line) => line.startsWith("+")),
        name,
      );
      assert.equal(remove(more, gnb), text, name);
    }
  });

  it("builds a network from nothing", () => {
    const { text: one, name: gnb } = addGnb(EMPTY);
    const { text: two, name: phone } = addPhone(one, gnb);
    const { text: three, name: group } = addGroup(two, [gnb], 20);
    assert.deepEqual([gnb, phone, group], ["gnb-1", "phone-1", "group-1"]);
    assert.deepEqual(changes(EMPTY, three), [
      "-gnbs: {}",
      "-phones: {}",
      "-timeline: {}",
      "+gnbs:",
      "+  gnb-1:",
      "+    id: 000001/24",
      '+    tracking_area: "000001"',
      "+phones:",
      "+  phone-1:",
      "+    supi: imsi-999700000000001",
      "+    gnb: gnb-1",
      "+timeline:",
      "+  phone-1-registers: {at: 1s, who: phone-1, do: register}",
      "+  group-1-registers: {at: 1s, who: group-1, do: register, over: 5s}",
      "+groups:",
      "+  group-1:",
      "+    count: 20",
      "+    first_supi: imsi-999700000000002",
      "+    gnbs: [gnb-1]",
    ]);
    assert.equal(remove(remove(remove(three, group), phone), gnb), EMPTY);
  });

  it("gives what is new a name, an ID and identities that nobody has", () => {
    const { text, name } = addGnb(addGnb(SMALL).text);
    assert.equal(name, "gnb-2");
    assert.match(text, /gnb-1:\n {4}id: 000002\/24\n {4}tracking_area: "0000AB"\n {2}gnb-2:\n {4}id: 000003\/24/);
    // Behind the last phone of the bus, which is 102.
    assert.match(addPhone(SMALL, "east").text, /phone-1:\n {4}supi: imsi-999700000000103\n/);
    assert.match(addGroup(SMALL, ["east"], 1).text, /who: group-1, do: register}/);
    // A group called "phone" has a phone-1 already.
    assert.equal(addPhone(rename(SMALL, "bus", "phone"), "east").name, "phone-4");
    // The core refuses that many, but looking for a free name must end.
    const many = rename(SMALL, "bus", "gnb").replace("count: 3", "count: 99999999999");
    assert.equal(addGnb(many).name, "gnb-100000000000");
    const full = SMALL.replace("imsi-999700000000007", "imsi-999709999999998");
    assert.equal(elementsOf(addGroup(full, ["east"], 1).text).length, 5);
    assert.throws(() => addGroup(full, ["east"], 2), /No identities are left/);
    assert.throws(() => addPhone(SMALL.replace("999-70", "none"), "east"), /PLMN/);
  });

  it("lets phones start before the run is over", () => {
    const short = EMPTY.replace("at: 30s", "at: 900ms");
    const { text, name } = addGnb(short);
    assert.match(addGroup(text, [name], 5).text, /group-1-registers: {at: 0s, who: group-1, do: register}/);
    const long = addGnb(EMPTY.replace("at: 30s", "at: 1min")).text;
    assert.match(addGroup(long, [name], 5).text, /{at: 1s, who: group-1, do: register, over: 5s}/);
  });

  it("connects phones and groups", () => {
    assert.deepEqual(changes(SMALL, connect(SMALL, "anna", "east")), [
      "-    gnb: west # For now.",
      "+    gnb: east # For now.",
    ]);
    const { text, name } = addGnb(SMALL);
    const all = connect(text, "bus", name);
    assert.match(all, /gnbs: \[west, east, gnb-1\]/);
    assert.equal(connect(all, "bus", "west"), all);
    assert.match(disconnect(all, "bus", "west"), /gnbs: \[east, gnb-1\]/);
    const one = disconnect(SMALL, "bus", "west");
    assert.throws(() => disconnect(one, "bus", "east"), Refusal);
    assert.throws(() => disconnect(SMALL, "anna", "west"), Refusal);
    assert.throws(() => connect(SMALL, "anna", "bus"), /No gNB is called bus/);
    assert.throws(() => connect(SMALL, "west", "east"), Refusal);
    assert.throws(() => addPhone(SMALL, "north"), /No gNB is called north/);
    assert.throws(() => addGroup(SMALL, [], 2), Refusal);
    assert.throws(() => addGroup(SMALL, ["west"], 0), Refusal);
  });

  it("places gNBs where the file says where they are", () => {
    const moving = read("moving-phones.yaml");
    const moved = move(moving, "middle", { x: 480.4, y: -20 });
    assert.deepEqual(changes(moving, moved), ["-    position: {x: 500, y: 0}", "+    position: {x: 480, y: -20}"]);
    assert.match(addGnb(moving, { x: 7, y: 8 }).text, /gnb-1:\n.*\n.*\n {4}position: {x: 7, y: 8}\n/);
    assert.throws(() => move(SMALL, "west", { x: 1, y: 1 }), Refusal);
    assert.throws(() => move(moving, "bus", { x: 1, y: 1 }), Refusal);
  });

  it("changes a name everywhere", () => {
    assert.deepEqual(changes(SMALL, rename(SMALL, "west", "north")), [
      '-  west: {id: 00000A/24, tracking_area: "0000AB"} # Behind the station.',
      "-    gnb: west # For now.",
      "-    gnbs: [west, east]",
      "-  lossy: {at: 2s, who: {interface: radio, from: west, to: anna}, do: drop}",
      '+  north: {id: 00000A/24, tracking_area: "0000AB"} # Behind the station.',
      "+    gnb: north # For now.",
      "+    gnbs: [north, east]",
      "+  lossy: {at: 2s, who: {interface: radio, from: north, to: anna}, do: drop}",
    ]);
    assert.match(rename(SMALL, "bus", "tram"), /who: tram, .*\n.*who: tram-3,/);
    assert.equal(rename(SMALL, "bus", "bus"), SMALL);
    for (const taken of ["anna", "bus-2", "amf", "West", ""]) {
      assert.throws(() => rename(SMALL, "east", taken), Refusal, taken);
    }
    // The first phone of this group would have the name of a gNB. A single phone has no such phones.
    assert.throws(() => rename(addGnb(SMALL).text, "bus", "gnb"), Refusal);
    assert.match(rename(addGnb(SMALL).text, "anna", "gnb"), /who: gnb, do: register/);
    assert.match(rename(SMALL, "anna", "bus-4"), /who: bus-4, do: register/);
    assert.throws(() => rename(SMALL, "nobody", "somebody"), /Nothing in the file is called nobody/);
    const near = SMALL.replace("{interface: radio, from: west, to: anna}", "west").replace(
      "west: {",
      "west: {xn: [east], ",
    );
    assert.match(rename(near, "east", "south"), /xn: \[south\]/);
  });

  it("takes something away with the steps about it", () => {
    assert.doesNotMatch(remove(SMALL, "anna"), /anna|start|lossy/);
    assert.match(remove(SMALL, "anna"), /phones:\n.*\n {2}{}\n/);
    const busless = remove(SMALL, "bus");
    assert.doesNotMatch(busless, /bus|groups/);
    assert.match(busless, /start: .*\n {2}lossy: .*\n {2}other: /);
    const west = remove(SMALL, "west");
    assert.match(west, /gnb: west # For now\.\n[\s\S]*gnbs: \[east\]\n/);
    assert.match(west, /first_supi[\s\S]*start[\s\S]*board[\s\S]*third[\s\S]*other/);
    assert.match(remove(west, "east"), /gnbs: {}\n[\s\S]*gnbs: \[east\]\n/);
  });

  it("finds what an error of the core is about", () => {
    const lineOf = (text: string) => SMALL.split("\n").findIndex((line) => line.includes(text)) + 1;
    assert.deepEqual(elementAt(SMALL, lineOf("west: {")), { kind: "gnbs", name: "west" });
    assert.deepEqual(elementAt(SMALL, lineOf("id: 000001/24")), { kind: "gnbs", name: "east" });
    assert.deepEqual(elementAt(SMALL, lineOf("gnb: west")), { kind: "phones", name: "anna" });
    assert.deepEqual(elementAt(SMALL, lineOf("bus:")), { kind: "groups", name: "bus" });
    assert.deepEqual(elementAt(SMALL, lineOf("start:")), { kind: "phones", name: "anna" });
    assert.deepEqual(elementAt(SMALL, lineOf("third:")), { kind: "groups", name: "bus" });
    for (const other of ["plmn", "gnbs:", "# The one", "phones:", "groups:", "timeline:", "other:"]) {
      assert.equal(elementAt(SMALL, lineOf(other)), undefined, other);
    }
  });

  it("refuses what is no scenario file", () => {
    for (const text of ["", "- a\n- b\n", "gnbs: [\n", "gnbs: {}\ngnbs: {}\n"]) {
      assert.throws(() => addGnb(text), Refusal, text);
    }
    // The core refuses these, but people can still go on from here.
    assert.deepEqual(elementsOf("gnbs: 3\nphones:\n  anna:\ngroups: [a]\n"), [
      { kind: "phones", name: "anna", gnbs: [], count: 1 },
    ]);
    assert.match(addGnb("gnbs:\n").text, /gnb-1:/);
  });

  it("goes back and forth between its texts", () => {
    const history = new History("a");
    history.undo();
    history.redo();
    history.change("b");
    history.change("b");
    history.change("c");
    history.undo();
    assert.deepEqual([history.text, history.canUndo, history.canRedo], ["b", true, true]);
    history.redo();
    assert.equal(history.text, "c");
    history.undo();
    history.undo();
    assert.deepEqual([history.text, history.canUndo], ["a", false]);
    history.change("d");
    assert.deepEqual([history.text, history.canRedo], ["d", false]);
    for (let number = 0; number < 200; number++) history.change(String(number));
    let steps = 0;
    for (; history.canUndo; steps++) history.undo();
    assert.deepEqual([steps, history.text], [99, "100"]);
  });
});
