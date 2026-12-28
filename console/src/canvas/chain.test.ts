import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { isBehind, isOnName, type Line, spread } from "./chain.ts";

type Place = [number, number];

/** UPFs in one column with an SMF above, a server and two gNBs, as the console draws them without lines between UPFs. */
function network(upfs: number, chain: [number, number][], atGnbs: [gnb: number, upf: number][], atServer: number[]) {
  const places: Place[] = [
    [260, 140],
    [260, 290],
    [670, 215],
    [670, 365],
    ...Array.from({ length: upfs }, (_, at): Place => [480, 365 + at * 118]),
  ];
  const upf = (at: number) => 4 + at;
  const lines: Line[] = [
    ...chain.map(([a, b]) => ({ a: upf(a), b: upf(b), isChain: true })),
    ...atGnbs.map(([gnb, at]) => ({ a: gnb, b: upf(at), isChain: false })),
    ...atServer.map((at) => ({ a: upf(at), b: 3, isChain: false })),
    ...Array.from({ length: upfs }, (_, at) => ({ a: 2, b: upf(at), isChain: false })),
  ];
  const own = { gnbs: new Set([0, 1]), upfs: Array.from({ length: upfs }, (_, at) => upf(at)), servers: [3] };
  return { before: places, after: spread(places, own, lines), lines };
}

/** The lines that run behind a mark or have their name on that of one, and the marks that cover each other. */
function faults(places: Place[], lines: Line[]): string[] {
  const hidden = lines.flatMap(({ a, b }) =>
    places.flatMap((place, at) =>
      isBehind(place, places[a] as Place, places[b] as Place) ? [`${a}-${b} behind ${at}`] : [],
    ),
  );
  const covered = places.flatMap(([x, y], a) =>
    places.flatMap(([otherX, otherY], b) =>
      a < b && Math.abs(x - otherX) < 60 && Math.abs(y - otherY) < 90 ? [`${a} on ${b}`] : [],
    ),
  );
  const names = lines.flatMap(({ a, b, isChain }) => {
    const [from, to] = [places[a] as Place, places[b] as Place];
    const middle: Place = [(from[0] + to[0]) / 2, (from[1] + to[1]) / 2];
    return isChain && [from, to].some((end) => isOnName(middle, end)) ? [`name of ${a}-${b}`] : [];
  });
  return [...hidden, ...covered, ...names];
}

describe("connected UPFs", () => {
  test("stand further to the right with each UPF between them and the gNBs", () => {
    // As in scenarios/chained-upfs.yaml: central, near-east, near-west, regional.
    const chain: [number, number][] = [
      [0, 1],
      [2, 3],
      [3, 0],
    ];
    const { before, after, lines } = network(
      4,
      chain,
      [
        [0, 2],
        [1, 1],
      ],
      [0],
    );
    assert.ok(faults(before, lines).length > 0);
    assert.deepEqual(faults(after, lines), []);
    const [server, central, east, west, regional] = after.slice(3).map(([x]) => x);
    assert.deepEqual([east, west], [480, 480]);
    assert.ok(Math.min(regional as number, central as number) > 480);
    assert.ok((server as number) > Math.max(regional as number, central as number));
    assert.deepEqual(after.slice(0, 3), before.slice(0, 3), "the others stay");
  });

  test("hide no line of a ring, of a star, or of UPFs that are all connected", () => {
    const ring = (count: number) => Array.from({ length: count }, (_, at): [number, number] => [at, (at + 1) % count]);
    const star = (count: number) => Array.from({ length: count - 1 }, (_, at): [number, number] => [0, at + 1]);
    const all = (count: number) =>
      Array.from({ length: count }, (_, at) =>
        star(count - at).map(([, to]): [number, number] => [at, at + to]),
      ).flat();
    for (const [count, chain] of [
      [3, ring(3)],
      [6, ring(6)],
      [6, star(6)],
      [4, all(4)],
    ] as const) {
      const { after, lines } = network(
        count,
        chain,
        [
          [0, 0],
          [1, 1],
        ],
        [count - 1],
      );
      assert.deepEqual(faults(after, lines), [], `${count} with ${chain.length} lines`);
    }
  });

  test("make room for one that comes later", () => {
    const star: [number, number][] = [1, 2, 3, 4, 5].map((at) => [at, 0]);
    const { after, lines } = network(
      6,
      star,
      [
        [0, 2],
        [1, 0],
      ],
      [0],
    );
    assert.deepEqual(faults(after, lines), []);
  });

  test("are not closer to the gNBs because an SMF or a server knows them all", () => {
    const row: [number, number][] = [0, 1, 2, 3].map((at) => [at, at + 1]);
    const { after } = network(
      5,
      row,
      [
        [0, 0],
        [1, 0],
      ],
      [0, 4],
    );
    const across = after.slice(4).map(([x]) => x);
    assert.ok((across[4] as number) >= 480 + 4 * 150, `${across}`);
  });

  test("get a place also if no gNB reaches them, or too many are connected to hide nothing", () => {
    const chain = Array.from({ length: 300 }, (_, at): [number, number] => [at % 24, (at * 7 + 5) % 24]);
    for (const atGnbs of [[], [[0, 3]] as [number, number][]]) {
      const { after } = network(24, chain, atGnbs, [1, 2]);
      assert.equal(new Set(after.map(String)).size, after.length);
      assert.ok(after.flat().every(Number.isFinite));
    }
  });
});
