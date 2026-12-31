import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import type { Place } from "../canvas/network.ts";
import { boardOf, gnbAt, keyOf, placeAt, positionAt, problemsIn, reachOf, scaleOf } from "./board.ts";
import { addGnb, addGroup, addPhone, addPlaced, EMPTY, move, type Piece, read } from "./scenario.ts";

const { core: CORE } = read(EMPTY);
const gnb = (name: string, x?: number, y = 0): Piece => ({
  kind: "gnbs",
  name,
  gnbs: [],
  count: 1,
  ...(x !== undefined && { position: { x, y } }),
});
const phone = (name: string, ...gnbs: string[]): Piece => ({ kind: "phones", name, gnbs, count: 1 });

describe("the board of a scenario", () => {
  it("connects what the file connects", () => {
    let text = addGnb(addGnb(EMPTY).text).text;
    text = addGroup(addPhone(text, "gnb-2").text, ["gnb-1"], 1000).text;
    const { marks, links } = boardOf(read(text).pieces, CORE, undefined, new Map());
    const named = links.map(({ a, b, on }) => `${marks[a]?.name} ${marks[b]?.name} ${on}`);
    assert.deepEqual(named.slice(0, 6), [
      "gnb-1 amf N2",
      "gnb-1 upf N3",
      "gnb-2 amf N2",
      "gnb-2 upf N3",
      "phone-1 gnb-2 N1",
      "group-1 gnb-1 N1",
    ]);
    assert.ok(named.includes("smf upf N4"));
    assert.equal(marks.find(({ name }) => name === "group-1")?.amount, 1000);
    // A phone of a gNB that is gone has no line, and nothing of the core that the network lacks.
    const lost = boardOf([phone("anna", "gone")], { functions: ["amf"], upfs: [], servers: [] }, undefined, new Map());
    assert.deepEqual([lost.marks.length, lost.links.length], [2, 0]);
  });

  it("shows which UPF reaches what", () => {
    const upfs =
      "upfs: {central: {servers: [internet]}, edge: {gnbs: [gnb-1], servers: [cache]}}\n  servers: {cache: {}}";
    const text = addGnb(addGnb(EMPTY.replace("slices:", `${upfs}\n  slices:`)).text).text;
    const { marks, links } = boardOf(read(text).pieces, read(text).core, undefined, new Map());
    const named = links.map(({ a, b, on }) => `${marks[a]?.name} ${marks[b]?.name} ${on}`);
    assert.deepEqual(
      named.filter((one) => /N[346]$/.test(one)),
      [
        ...["gnb-1 central N3", "gnb-1 edge N3", "gnb-2 central N3"],
        ...["smf central N4", "central internet N6", "smf edge N4", "edge cache N6"],
      ],
    );
    assert.ok(!marks.some(({ name }) => name === "upf"));
    const at = (name: string) => marks.find((mark) => mark.name === name);
    assert.equal(at("central")?.x, at("edge")?.x);
    assert.equal(at("edge")?.y, at("cache")?.y);
  });

  it("puts nothing on something else", () => {
    for (const isMap of [false, true]) {
      const gnbs = Array.from({ length: 4 }, (_, at) => gnb(`gnb-${at}`, isMap ? at * 700 : undefined));
      const phones = Array.from({ length: 12 }, (_, at) => phone(`phone-${at}`, "gnb-0"));
      const all = [...gnbs, ...phones];
      const { marks } = boardOf(all, CORE, isMap ? scaleOf(all) : undefined, new Map());
      for (const [at, one] of marks.entries()) {
        for (const other of marks.slice(at + 1)) {
          const far = Math.hypot(one.x - other.x, one.y - other.y);
          assert.ok(far > 60, `${one.name} and ${other.name} are ${Math.round(far)} apart`);
        }
      }
    }
  });

  it("shows a single phone at its place, or beside a gNB that stands there", () => {
    const map = EMPTY.replace("gnbs: {}", "radio: {environment: urban_macro}\n\ngnbs: {}");
    let text = addGnb(map, { x: 0, y: 0 }).text;
    text = addPlaced(addPlaced(text, ["gnb-1"], { x: 0, y: 0 }).text, ["gnb-1"], { x: 400, y: 0 }).text;
    const { pieces, core } = read(text);
    const scale = scaleOf(pieces);
    const { marks, links, grounds } = boardOf(pieces, core, scale, new Map());
    const [near, far] = ["phone-1", "phone-2"].map((name) => marks.find((one) => one.name === name));
    assert.deepEqual([near?.isGroup, near?.amount], [false, undefined]);
    assert.deepEqual([far?.x, far?.y], placeAt(scale, { x: 400, y: 0 }));
    const lead = grounds.find(({ key }) => key === near?.key);
    assert.deepEqual(lead?.places, [placeAt(scale, { x: 0, y: 0 }), [near?.x, near?.y]]);
    assert.ok((near?.y ?? 0) > (lead?.places[0]?.[1] ?? 0) + 60);
    assert.ok(!links.some(({ on }) => on.includes("N1")), "the radio decides");
  });

  it("keeps marks apart and in reach, with a line to their places", () => {
    const at = (kind: Piece["kind"], name: string, x: number, y = 0): Piece => ({
      ...{ kind, name, gnbs: ["west"], count: 1, position: { x, y } },
    });
    const all = [gnb("west", 0), gnb("twin", 20), gnb("east", 900), at("phones", "far", 90_000, -90_000)];
    const scale = scaleOf(all);
    const { marks, grounds } = boardOf(all, CORE, scale, new Map());
    const [west, twin, , far] = marks;
    assert.deepEqual([west?.x, west?.y], placeAt(scale, { x: 0, y: 0 }));
    assert.ok((twin?.y ?? 0) >= (west?.y ?? 0) + 40);
    assert.ok(Math.abs(far?.x ?? 1e9) < 1500 && Math.abs(far?.y ?? 1e9) < 1500);
    assert.deepEqual(
      grounds.map(({ key, places }) => [key, places]),
      [
        ["gnbs twin", [placeAt(scale, { x: 20, y: 0 }), [twin?.x, twin?.y]]],
        ["phones far", [placeAt(scale, { x: 90_000, y: -90_000 }), [far?.x, far?.y]]],
      ],
    );
  });

  it("goes from meters to the canvas and back, with north up", () => {
    const scale = scaleOf([gnb("west", -300, 100), gnb("east", 2700, -500)]);
    for (const position of [
      { x: -300, y: 100 },
      { x: 12, y: -34 },
    ]) {
      assert.deepEqual(positionAt(scale, placeAt(scale, position)), position);
    }
    assert.deepEqual(positionAt(scale, [1e7, 1e7]), { x: 100_000, y: -100_000 }, "the core takes nothing further");
    // All of a ground fits, also that of a group which gets one now.
    const far: Place = [1e7, -1e7];
    assert.deepEqual(positionAt(scale, far, reachOf({ kind: "groups" })), { x: 99_900, y: 99_900 });
    const moving = readFileSync(new URL("../../../scenarios/moving-phones.yaml", import.meta.url), "utf8");
    for (const name of ["walkers", "bus"]) {
      const find = (text: string) => read(text).pieces.find((one) => one.name === name) as Piece;
      const at = positionAt(scale, far, reachOf(find(moving)));
      const places = find(move(moving, name, at)).ground?.places ?? [];
      assert.deepEqual(
        [Math.max(...places.map(({ x }) => x)), Math.max(...places.map(({ y }) => y))],
        [1e5, 1e5],
        name,
      );
    }
    const [, south] = placeAt(scale, { x: 0, y: 0 });
    const [, north] = placeAt(scale, { x: 0, y: 100 });
    assert.ok(north < south);
    // One gNB alone has room around it too.
    assert.deepEqual(scaleOf([gnb("only", 50, 60)]).middle, { x: 50, y: 60 });
    assert.ok(scaleOf([gnb("only", 50, 60)]).perMeter < 1);
    assert.deepEqual(scaleOf([]).middle, { x: 0, y: 0 });
  });

  it("keeps what somebody moved, and what the file places", () => {
    const all = [gnb("west", 0), gnb("east", 1000), phone("anna", "west")];
    const moved = new Map([
      [keyOf({ kind: "phones", name: "anna" }), [7, 8] as const],
      ["gnbs west", [1, 1] as const],
    ]) as unknown as ReadonlyMap<string, [number, number]>;
    const free = boardOf(all, CORE, undefined, moved).marks;
    assert.deepEqual([free[0]?.x, free[2]?.x, free[2]?.y], [1, 7, 8]);
    const scale = scaleOf(all);
    assert.deepEqual([boardOf(all, CORE, scale, moved).marks[0]?.x], [placeAt(scale, { x: 0, y: 0 })[0]]);
  });

  it("shows groups where the file says they are, beside a gNB in the same place", () => {
    const group = (name: string, x: number): Piece => ({
      ...{ kind: "groups", name, gnbs: ["west"], count: 5, position: { x, y: 0 } },
      ground: { is: "area", places: [-100, 100].map((by) => ({ x: x + by, y: by })) },
    });
    const all = [gnb("west", 0), gnb("east", 1000), phone("anna", "west"), group("walkers", 0), group("bus", 500)];
    const scale = scaleOf(all);
    const { marks, links, grounds } = boardOf(all, CORE, scale, new Map([["groups bus", [9, 9]]]));
    const [west, , , walkers, bus] = marks;
    assert.deepEqual([bus?.x, bus?.y], placeAt(scale, { x: 500, y: 0 }));
    assert.equal(walkers?.x, west?.x);
    assert.ok((walkers?.y ?? 0) >= (west?.y ?? 0) + 60);
    assert.deepEqual(grounds[0]?.places[0], placeAt(scale, { x: -100, y: -100 }));
    // Only who has no place always hears one gNB.
    const radio = links.filter(({ on }) => on.includes("N1")).map(({ a }) => marks[a]?.name);
    assert.deepEqual(radio, ["anna"]);
    const free = boardOf(all, CORE, undefined, new Map());
    assert.deepEqual([free.grounds.length, free.links.filter(({ on }) => on.includes("N1")).length], [0, 3]);
  });

  it("knows on which gNB something was dropped", () => {
    const board = boardOf(
      [gnb("west", 0), gnb("east", 1000)],
      CORE,
      scaleOf([gnb("west", 0), gnb("east", 1000)]),
      new Map(),
    );
    const [west, east] = board.marks;
    assert.equal(gnbAt(board, [(west?.x ?? 0) + 20, west?.y ?? 0]), "west");
    assert.equal(gnbAt(board, [east?.x ?? 0, (east?.y ?? 0) - 40]), "east");
    assert.equal(gnbAt(board, [((west?.x ?? 0) + (east?.x ?? 0)) / 2, west?.y ?? 0]), undefined);
    assert.equal(gnbAt(boardOf([], CORE, undefined, new Map()), [0, 0]), undefined);
  });

  it("reads what the core says", () => {
    assert.deepEqual(problemsIn("not a valid scenario:\n3:9: no gNB is called x\n12:1: unknown: y\nand 4 more"), [
      { words: "no gNB is called x", line: 3 },
      { words: "unknown: y", line: 12 },
      { words: "and 4 more" },
    ]);
    assert.deepEqual(problemsIn("the scenario has 9 gNBs, and the limit is 3"), [
      { words: "the scenario has 9 gNBs, and the limit is 3" },
    ]);
  });
});
