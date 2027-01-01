import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { describe, it } from "node:test";
import {
  addGnb,
  addGroup,
  addPhone,
  addPlaced,
  addStep,
  addUpf,
  begin,
  changed,
  connect,
  disconnect,
  EMPTY,
  endAt,
  move,
  Refusal,
  read,
  redone,
  remove,
  removeStep,
  rename,
  resize,
  retime,
  textOf,
  undone,
} from "./scenario.ts";

const SCENARIOS = new URL("../../../scenarios/", import.meta.url);
const example = (name: string) => readFileSync(new URL(name, SCENARIOS), "utf8");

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
    assert.deepEqual(read(SMALL).pieces, [
      { kind: "gnbs", name: "west", gnbs: [], count: 1 },
      { kind: "gnbs", name: "east", gnbs: [], count: 1 },
      { kind: "phones", name: "anna", gnbs: ["west"], count: 1 },
      { kind: "groups", name: "bus", gnbs: ["west", "east"], count: 3 },
      { kind: "upfs", name: "upf", gnbs: ["west", "east"], count: 1 },
    ]);
    const moving = example("moving-phones.yaml");
    assert.deepEqual(read(moving).pieces[1]?.position, { x: 500, y: 0 });
    assert.deepEqual([read(moving).hasRadio, read(SMALL).hasRadio], [true, false]);
  });

  it("changes no other line of the files that come with the core", () => {
    for (const name of readdirSync(SCENARIOS).filter((one) => one.endsWith(".yaml"))) {
      const text = example(name);
      const { text: more, name: gnb } = addGnb(text);
      assert.ok(
        // On a map, groups that could use all gNBs can use the new one too.
        changes(text, more).every((line) => line.startsWith("+") || /^- {4}gnbs: /.test(line)),
        name,
      );
      assert.equal(remove(more, gnb), text, name);
    }
  });

  it("keeps comments where they are", () => {
    const text = EMPTY.replace("network:\n", "network: # Of the lab.\n  # Its identity\n").replace(
      "slices: ",
      "slices: # One\n    ",
    );
    assert.deepEqual(changes(text, addGnb(text).text)[0], "-gnbs: {}");
  });

  it("follows the gNBs of a UPF, and leaves the names of UPFs and servers to them", () => {
    const text = example("several-upfs.yaml");
    const reached = (one: string) => read(one).core.upfs.map(({ gnbs }) => gnbs);
    assert.deepEqual(reached(text), [undefined, ["west"]]);
    assert.deepEqual(reached(rename(text, "west", "harbor")), [undefined, ["harbor"]]);
    assert.deepEqual(reached(remove(text.replace("gnbs: [west]\n", "gnbs: [west, east]\n"), "west")), [
      undefined,
      ["east"],
    ]);
    for (const name of ["edge", "cache"]) assert.throws(() => rename(text, "west", name), /is called .* already/);
  });

  it("adds, connects, renames and removes UPFs", () => {
    const reached = (one: string) =>
      Object.fromEntries(read(one).pieces.flatMap(({ kind, name, gnbs }) => (kind === "upfs" ? [[name, gnbs]] : [])));
    const both = ["west", "east"];
    assert.deepEqual(reached(SMALL), { upf: both });
    const { text: two, name } = addUpf(SMALL);
    assert.equal(name, "upf-1");
    // What the file only implied is there now, or the network would lose it.
    assert.deepEqual(changes(SMALL, two), ["+  upfs:", "+    upf: {}", "+    upf-1: {}"]);
    assert.equal(addUpf(two).name, "upf-2");
    const near = disconnect(two, name, "east");
    assert.deepEqual(reached(near), { upf: both, "upf-1": ["west"] });
    assert.throws(() => disconnect(near, name, "west"), /needs a gNB/);
    // One that reaches everything also reaches what comes later.
    assert.equal(connect(near, name, "east"), two);
    assert.equal(connect(two, name, "east"), two);
    assert.throws(() => connect(near, name, "north"), /No gNB/);
    assert.deepEqual(reached(rename(SMALL, "upf", "center")), { center: both });
    assert.deepEqual(reached(rename(remove(two, "upf"), name, "upf")), { upf: both });
    assert.throws(() => rename(two, name, "upf"), /is called upf already/);
    assert.throws(() => rename(SMALL, "anna", "upf"), /is called upf already/);
    assert.throws(() => rename(two, name, "anna"), /is called anna already/);
    assert.throws(() => remove(SMALL, "upf"), /needs a UPF/);
    assert.throws(() => remove(remove(two, "upf"), name), /needs a UPF/);
    assert.throws(() => addStep(two, name, "ping"), Refusal);
    assert.throws(() => addUpf("gnbs: {}\n"), /no network/);
    // Other UPFs and steps name them too.
    const more = SMALL.replace("network:\n", "network:\n  upfs: {center: {upfs: [edge]}, edge: {}}\n").replace(
      "timeline:\n",
      "timeline:\n  crash: {at: 5s, who: edge, do: restart}\n",
    );
    const renamed = rename(more, "edge", "harbor");
    assert.match(renamed, /center: \{upfs: \[harbor\]\}, harbor: \{\}/);
    assert.match(renamed, /who: harbor/);
    const left = remove(more, "edge");
    assert.match(left, /upfs: \{center: \{upfs: \[\]\}\}/);
    assert.doesNotMatch(left, /crash/);
  });

  it("follows the limits of a UPF", () => {
    const text = example("busy-core.yaml");
    const renamed = rename(text, "upf", "edge");
    assert.match(renamed, /^ {4}edge: \{time: 1ms, user_plane: /m);
    assert.match(renamed, /^ {4}who: edge$/m);
    assert.doesNotMatch(renamed, /^ +upf:|who: upf/m);
    const { text: two } = addUpf(text);
    const left = remove(two, "upf");
    assert.doesNotMatch(left, /^ +upf:|who: upf/m);
    assert.match(left, /^ {4}udm: \{at_once: none, time: 1ms\}$/m);
    const only = SMALL.replace("gnbs:\n", "limits:\n  functions:\n    upf: {time: 1ms}\ngnbs:\n");
    assert.match(remove(addUpf(only).text, "upf"), /limits:\n {2}functions:\n? *\{\}/);
  });

  it("follows the gNB that a phone is handed over to", () => {
    const text = example("on-the-move.yaml");
    const targets = (one: string) => [...one.matchAll(/do: hand_over, to: ([a-z-]+)/g)].map(([, name]) => name);
    const [gnb = ""] = targets(text);
    assert.notEqual(gnb, "");
    assert.deepEqual(new Set(targets(rename(text, gnb, "harbor"))), new Set(["harbor"]));
    // Without the gNB there is no such step, but those that move phones stay.
    const left = remove(text, gnb);
    assert.deepEqual(targets(left), []);
    const moves = (one: string) => read(one).steps.filter(({ does }) => does === "move").length;
    assert.ok(moves(text) > 0);
    assert.equal(moves(left), moves(text));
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
      "+groups:",
      "+  group-1:",
      "+    count: 20",
      "+    first_supi: imsi-999700000000002",
      "+    gnbs: [gnb-1]",
      "+timeline:",
      "+  phone-1-registers: {at: 1s, who: phone-1, do: register}",
      "+  group-1-registers: {at: 1s, who: group-1, do: register, over: 5s}",
      // Before "groups:".
      "+",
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
    assert.equal(read(addGroup(full, ["east"], 1).text).pieces.length, 6);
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
    const moving = example("moving-phones.yaml");
    const moved = move(moving, "middle", { x: 480.4, y: -20 });
    assert.deepEqual(changes(moving, moved), ["-    position: {x: 500, y: 0}", "+    position: {x: 480, y: -20}"]);
    assert.match(addGnb(moving, { x: 7, y: 8 }).text, /gnb-1:\n.*\n.*\n {4}position: {x: 7, y: 8}\n/);
    assert.throws(() => move(SMALL, "west", { x: 1, y: 1 }), Refusal);
    for (const x of [Number.NaN, 100_001, -1e99])
      assert.throws(() => move(moving, "middle", { x, y: 1 }), /two numbers/);
    const far = moving.replace("position: {x: 500,", "position: {x: 1e99,");
    assert.equal(read(far).pieces.find(({ name }) => name === "middle")?.position, undefined);
    assert.throws(() => move(SMALL, "anna", { x: 1, y: 1 }), Refusal, "without a map there are no places");
  });

  it("places groups where the file says where their phones are", () => {
    const moving = example("moving-phones.yaml");
    const piece = (name: string) => read(moving).pieces.find((one) => one.name === name);
    assert.deepEqual(piece("walkers")?.position, { x: 500, y: 0 });
    assert.deepEqual(changes(moving, move(moving, "walkers", { x: 510, y: -20.4 })), [
      "-    area: {from: {x: -200, y: -200}, to: {x: 1200, y: 200}}",
      "+    area: {from: {x: -190, y: -220}, to: {x: 1210, y: 180}}",
    ]);
    const bus = piece("bus");
    const [first, last] = [bus?.ground?.places[0], bus?.ground?.places.at(-1)];
    assert.equal(bus?.ground?.is, "points");
    const further = move(moving, "bus", { x: (bus?.position?.x ?? 0) + 5, y: bus?.position?.y ?? 0 });
    const now = read(further).pieces.find((one) => one.name === "bus")?.ground?.places;
    assert.deepEqual([now?.[0]?.x, now?.at(-1)?.x], [(first?.x ?? 0) + 5, (last?.x ?? 0) + 5]);

    const { text, name } = addGroup(moving, ["west", "middle"], 4, { x: 40, y: 1000 });
    assert.match(text, /gnbs: \[west, middle\]\n {4}area: {from: {x: -60, y: 900}, to: {x: 140, y: 1100}}\n/);
    // That group could not use all gNBs, and the walkers could.
    const more = addGnb(text, { x: 0, y: 900 }).text;
    const users = read(more).pieces.filter(({ gnbs, kind }) => kind === "groups" && gnbs.includes("gnb-1"));
    assert.ok(users.some((one) => one.name === "walkers") && !users.some((one) => one.name === name));
  });

  it("gives a single phone a place where the radio decides", () => {
    const moving = example("moving-phones.yaml");
    const { text, name } = addPlaced(moving, ["west", "middle"], { x: 40.4, y: 10 });
    assert.match(text, /phone-1:\n {4}supi: .*\n {4}gnbs: \[west, middle\]\n {4}position: {x: 40, y: 10}\n/);
    const find = (now: string, who = name) => read(now).pieces.find((one) => one.name === who);
    assert.deepEqual([find(text)?.kind, find(text)?.position], ["phones", { x: 40, y: 10 }]);
    assert.deepEqual(find(move(text, name, { x: -5, y: 7 }))?.position, { x: -5, y: 7 });
    assert.throws(() => addPlaced(moving, [], { x: 1, y: 1 }), /needs a gNB/);
    // It can use several gNBs, also one that comes later.
    assert.deepEqual(find(connect(text, name, "east"))?.gnbs, ["west", "middle", "east"]);
    assert.deepEqual(find(disconnect(text, name, "west"))?.gnbs, ["middle"]);
    assert.deepEqual(find(remove(text, "west"))?.gnbs, ["middle"]);
    assert.equal(find(addGnb(connect(text, name, "east"), { x: 9, y: 9 }).text)?.gnbs.length, 4);
    assert.equal(find(addGnb(text, { x: 9, y: 9 }).text)?.gnbs.length, 2);
    assert.equal(addPlaced(text, ["west"], { x: 0, y: 0 }).name, "phone-2");
  });

  it("lets nothing go further than the core allows, and brings back what is", () => {
    const moving = example("moving-phones.yaml");
    const { text, name } = addGroup(moving, ["west"], 4, { x: 0, y: 0 });
    const single = example("single-phones.yaml");
    for (const [from, who] of [
      [text, name],
      [moving, "walkers"],
      [moving, "bus"],
      [single, "bus"],
      [single, "anna"],
    ] as const) {
      if (who !== "anna")
        assert.throws(() => move(from, who, { x: 99_990, y: 0 }), /at most 100,000/, "its middle is not too far");
      assert.throws(() => move(from, who, { x: 0, y: -100_001 }), /at most 100,000/);
      // Somebody wrote places that are too far, and brings them back with one field after the other.
      const at = (now: string) => read(now).pieces.find((one) => one.name === who)?.position;
      const own = from.indexOf(`  ${who}:\n`);
      const far =
        from.slice(0, own) +
        from
          .slice(own)
          .replace(/^ {4}(area|points|position): .*/m, (line) =>
            line.replace(/([xy]: )(-?\d+)/g, (_, key, at) => `${key}${Number(at) + 200_000}`),
          );
      assert.notDeepEqual(at(far), at(from));
      const y = at(far)?.y as number;
      const half = move(far, who, { x: 5, y });
      assert.deepEqual(at(half), { x: 5, y });
      assert.deepEqual(at(move(half, who, { x: 5, y: 6 })), { x: 5, y: 6 });
    }
    for (const far of [
      { x: 100_001, y: 0 },
      { x: 0, y: Number.NaN },
    ]) {
      assert.throws(() => addGnb(moving, far), Refusal);
      assert.throws(() => addPlaced(moving, ["west"], far), Refusal);
      assert.throws(() => addGroup(moving, ["west"], 2, far), Refusal);
    }
  });

  it("changes phones that have a place in the file", () => {
    const text = example("single-phones.yaml").replace("gnb: west", "gnb: west # At home.");
    const find = (now: string, who: string) => read(now).pieces.find((one) => one.name === who);
    assert.deepEqual(find(text, "anna")?.position, { x: 60, y: 30 });
    assert.deepEqual([find(text, "bus")?.position, find(text, "bus")?.ground?.is], [{ x: 250, y: 10 }, "points"]);
    assert.deepEqual(changes(text, move(text, "bus", { x: 251, y: 12 })), [
      "-    points: [{x: 0, y: 10}, {x: 500, y: 10}]",
      "+    points: [{x: 1, y: 12}, {x: 501, y: 12}]",
    ]);
    // Without a place, it has one gNB, and with one any number.
    assert.equal(find(text, "spare")?.position, undefined);
    assert.deepEqual(changes(text, connect(text, "spare", "east")), [
      "-    gnb: west # At home.",
      "+    gnb: east # At home.",
    ]);
    const placed = move(text, "spare", { x: 5, y: 6 });
    assert.deepEqual(changes(text, placed), ["+    position: {x: 5, y: 6}"]);
    assert.equal(connect(placed, "spare", "west"), placed);
    assert.deepEqual(changes(placed, connect(placed, "spare", "east")), [
      "-    gnb: west # At home.",
      "+    gnbs: [west, east] # At home.",
    ]);
    const one = text.replace("gnb: west #", "gnbs: [west] #");
    assert.deepEqual(find(connect(one, "spare", "east"), "spare")?.gnbs, ["east"]);
    const both = text.replace("gnb: west #", "gnbs: [west, east] #");
    assert.equal(find(addGnb(both).text, "spare")?.gnbs.length, 2, "without a place, it can't use more");
    const broken = text.replace("points: [{x: 0, y: 10}", "points: [here");
    assert.throws(() => move(broken, "bus", { x: 1, y: 1 }), Refusal, "what somebody wrote stays");
  });

  it("gives a group a place that has none yet", () => {
    const { text, name } = addGroup(example("moving-phones.yaml"), ["west"], 4);
    const placed = move(text, name, { x: 0, y: 50 });
    assert.deepEqual(changes(text, placed), ["+    area: {from: {x: -100, y: -50}, to: {x: 100, y: 150}}"]);
    const broken = placed.replace("{x: -100, y: -50}", "{x: here}");
    assert.throws(() => move(broken, name, { x: 1, y: 1 }), Refusal, "what somebody wrote stays");
    const way = text.replace(/( {2}group-1:\n)/, "$1    points: [here]\n");
    assert.throws(() => move(way, name, { x: 1, y: 1 }), Refusal);
    assert.throws(() => move(SMALL, "bus", { x: 1, y: 1 }), Refusal, "without a map there are no places");
  });

  it("writes names that YAML would take for something else with quotes", () => {
    for (const name of ["123", "true", "null", "1e5", "0x1f", "2026-12-30", "no", "-", "-a"]) {
      const text = rename(rename(SMALL, "west", name), "bus", `${name.slice(0, 5)}-x`);
      assert.match(text, new RegExp(`^  "${name}": {id`, "m"));
      assert.match(text, new RegExp(`gnb: "${name}" # For now`), "with its comment");
      assert.match(text, new RegExp(`gnbs: \\["${name}", east\\]`));
      const phone = rename(SMALL, "anna", name);
      assert.match(addStep(phone, name, "ping"), new RegExp(`who: "${name}", do: ping`));
      assert.match(connect(rename(SMALL, "east", name), "anna", name), new RegExp(`gnb: "${name}"`));
      assert.equal(rename(phone, name, "anna").replaceAll('"anna"', "anna"), SMALL);
    }
    assert.ok(!rename(SMALL, "west", "1st").includes('"1st"'));
  });

  it("says that nothing was changed if another part repeats what goes away", () => {
    const text = SMALL.replace(
      "groups:\n",
      "groups:\n  first: &same {count: 1, first_supi: imsi-999700000000900, gnbs: [west]}\n  second: *same\n",
    );
    assert.throws(
      () => remove(text, "first"),
      /Nothing was changed, because another part of the file repeats this one/,
    );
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

  it("follows what other steps say about something", () => {
    const text = `${SMALL.replace("  plmn: 999-70\n", "  plmn: 999-70\n  eir: {prohibited: [bus-2, anna]}\n")}\
  leave: {after: board, who: {of: [bus, anna], at_gnb: west, except: third}, do: deregister}
  both: {with: start, who: [anna, bus-1], do: vanish, for: 1s}
  seen: {when: {kind: sent, node: west, peer: bus}, who: anna, do: ping}
  same: {at: 9s, who: {of: anna, step: both}, do: register}
`;
    assert.deepEqual(
      read(`${text}  some: {at: {from: 1s, to: 2s}, who: anna, do: ping}\n`).steps.map(({ name, start }) => [
        name,
        start,
      ]),
      [
        ["start", undefined],
        ["board", undefined],
        ["third", undefined],
        ["seen", "when something happens"],
        ["some", "1s to 2s"],
      ],
    );
    const renamed = rename(rename(rename(text, "bus", "tram"), "west", "north"), "anna", "ben");
    for (const line of [
      "eir: {prohibited: [tram-2, ben]}",
      "leave: {after: board, who: {of: [tram, ben], at_gnb: north, except: third}, do: deregister}",
      "both: {with: start, who: [ben, tram-1], do: vanish, for: 1s}",
      "when: {kind: sent, node: north, peer: tram}, who: ben",
      "who: {of: ben, step: both}",
    ]) {
      assert.ok(renamed.includes(line), line);
    }
    // The step "both" begins with one that only anna did, and "same" is about who did "both".
    const annaless = remove(text, "anna");
    assert.doesNotMatch(annaless, /anna|both|seen|same/);
    assert.match(annaless, /prohibited: \[bus-2\]/);
    assert.match(annaless, /leave: {after: board, who: {of: \[bus\], at_gnb: west, except: third}/);
    assert.match(remove(text, "bus"), /eir: {prohibited: \[anna\]}[\s\S]*both: {with: start, who: \[anna\]/);
    assert.doesNotMatch(remove(text, "bus"), /leave|seen/);
    assert.doesNotMatch(remove(text, "west"), /leave|seen/);
    assert.match(removeStep(text, "third"), /at_gnb: west}, do: deregister/);
    assert.throws(() => removeStep(text, "board"), /The step leave begins with or after this one/);
  });

  it("finds what an error of the core is about", () => {
    const { pieceAt } = read(SMALL);
    const lineOf = (text: string) => SMALL.split("\n").findIndex((line) => line.includes(text)) + 1;
    assert.deepEqual(pieceAt(lineOf("west: {"))?.name, "west");
    assert.deepEqual(pieceAt(lineOf("id: 000001/24"))?.name, "east");
    assert.deepEqual(pieceAt(lineOf("gnb: west"))?.name, "anna");
    assert.deepEqual(pieceAt(lineOf("bus:"))?.name, "bus");
    assert.deepEqual(pieceAt(lineOf("start:"))?.name, "anna");
    assert.deepEqual(pieceAt(lineOf("third:"))?.name, "bus");
    for (const other of ["plmn", "gnbs:", "# The one", "phones:", "groups:", "timeline:", "other:"]) {
      assert.equal(pieceAt(lineOf(other)), undefined, other);
    }
  });

  it("refuses what is no scenario file", () => {
    for (const text of ["", "- a\n- b\n", "gnbs: [\n", "gnbs: {}\ngnbs: {}\n"]) {
      assert.throws(() => addGnb(text), Refusal, text);
    }
    // The core refuses these, but people can still go on from here.
    assert.deepEqual(read("gnbs: 3\nphones:\n  anna:\ngroups: [a]\n").pieces, [
      { kind: "phones", name: "anna", gnbs: [], count: 1 },
      { kind: "upfs", name: "upf", gnbs: [], count: 1 },
    ]);
    assert.match(addGnb("gnbs:\n").text, /gnb-1:/);
  });

  it("changes how many phones a group has", () => {
    assert.deepEqual(changes(SMALL, resize(SMALL, "bus", 7)), ["-    count: 3", "+    count: 7"]);
    // The phone behind the third one has the identity of the fourth.
    const close = SMALL.replace("imsi-999700000000007", "imsi-999700000000103");
    assert.deepEqual(changes(close, resize(close, "bus", 2)), ["-    count: 3", "+    count: 2"]);
    assert.match(resize(close, "bus", 4), /count: 4\n {4}first_supi: imsi-999700000000104\n/);
    assert.throws(() => resize(SMALL, "bus", 0), Refusal);
    assert.throws(() => resize(SMALL, "bus", 1.5), Refusal);
    assert.throws(() => resize(SMALL, "anna", 2), Refusal);
    const near = rename(SMALL, "anna", "bus-4");
    assert.equal(read(resize(near, "bus", 2)).pieces.length, 5);
    assert.throws(() => resize(near, "bus", 4), Refusal);
    assert.match(rename(SMALL, "bus", "bus-1"), /who: bus-1-3/);
  });

  it("says what phones do, and when", () => {
    const { steps, end } = read(SMALL);
    assert.deepEqual(
      steps.map(({ name }) => name),
      ["start", "board", "third"],
    );
    assert.equal(end, "");
    const more = addStep(SMALL, "anna", "open_session");
    assert.deepEqual(changes(SMALL, more), ["+  anna-connects: {at: 2s, who: anna, do: open_session}"]);
    assert.match(addStep(more, "anna", "open_session"), /anna-connects-2: {at: 3s, /);
    // The phones of this one register from the first second to the sixth.
    const { text, name } = addGroup(EMPTY.replace("gnbs: {}", "gnbs: {east: {}}"), ["east"], 3);
    assert.match(addStep(text, name, "ping"), /group-1-pings: {at: 7s, who: group-1, do: ping}/);
    assert.throws(() => addStep(SMALL, "west", "ping"), Refusal);
  });

  it("lets a gNB or UPF crash in the middle of the run", () => {
    const long = endAt(SMALL, "41s");
    const crashed = addStep(long, "upf", "restart");
    assert.deepEqual(changes(long, crashed), ["+  upf-restarts: {at: 20s, who: upf, do: restart}"]);
    assert.match(addStep(crashed, "upf", "restart"), /upf-restarts-2: {at: 21s, /);
    const { text, name } = addUpf(long);
    assert.match(addStep(text, name, "restart"), /upf-1-restarts: {at: 20s, who: upf-1, do: restart}/);
    assert.match(addStep(long, "west", "restart"), /who: west, do: restart/);
    assert.throws(() => addStep(long, "anna", "restart"), Refusal);

    const at = (typed: string) => read(retime(SMALL, "start", typed)).steps.find((one) => one.name === "start")?.at;
    assert.deepEqual(["7", "1500ms", "2 min"].map(at), ["7s", "1500ms", "2min"]);
    for (const typed of ["", "1.5s", "-1s", "soon"]) assert.throws(() => at(typed), Refusal, typed);
    assert.deepEqual(read(retime(SMALL, "start", "1min")).steps.at(-1)?.name, "start");
    assert.deepEqual(changes(SMALL, removeStep(SMALL, "board")), ["-  board: {at: 1s, who: bus, do: register}"]);
    assert.throws(() => removeStep(SMALL, "none"), Refusal);
    assert.deepEqual(changes(EMPTY, endAt(EMPTY, "2min")), ["-  at: 30s", "+  at: 2min"]);
    assert.equal(read(endAt(SMALL, "9")).end, "9s");
  });

  it("knows the functions of the core", () => {
    assert.deepEqual(read(SMALL).core, {
      functions: ["ausf", "udm", "amf", "smf"],
      upfs: [{ name: "upf" }],
      servers: ["internet"],
    });
    assert.ok(read(example("slice-outages.yaml")).core.functions.includes("nssf"));
    assert.ok(read(example("full-slice.yaml")).core.functions.includes("nsacf"));
    assert.ok(read(example("policy-changes.yaml")).core.functions.includes("pcf"));
    assert.ok(read(SMALL.replace("999-70", "999-70\n  eir: {}")).core.functions.includes("eir"));
  });

  it("goes back and forth between its texts", () => {
    const start = begin("a");
    assert.deepEqual([undone(start), redone(start)], [start, start]);
    const all = changed(changed(changed(start, "b"), "b"), "c");
    assert.deepEqual(all.texts, ["a", "b", "c"]);
    const back = undone(all);
    assert.deepEqual([textOf(back), textOf(redone(back)), textOf(undone(back))], ["b", "c", "a"]);
    assert.deepEqual(changed(back, "d"), { texts: ["a", "b", "d"], at: 2 });
    let many = start;
    for (let number = 0; number < 200; number++) many = changed(many, String(number));
    assert.deepEqual([many.texts.length, many.at, many.texts[0]], [100, 99, "100"]);
  });
});
