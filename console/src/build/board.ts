// Where everything of a scenario stands while people build it, in the units of the canvas.
import { type Link, linkKey, type Mark, type Place, placesOf } from "../canvas/network.ts";
import { AROUND, type Core, FURTHEST, type Piece, type Position } from "./scenario.ts";

/** How meters become places on the canvas. North is up. */
export interface Scale {
  /** The position in the middle of the map. */
  readonly middle: Position;
  readonly perMeter: number;
}

/** Where the map is: left of the core, and right of the phones. */
const MIDDLE: Place = [60, 215];
const WIDE = 460;
const HIGH = 340;
/** Where the first column of phones is next to a map. */
const LEFT = -290;
/** Marks that are nearer than this cover each other. */
export const CLOSE = 80;
/** The same for two gNBs, whose names are shorter than what is between them on a small map. */
const CLOSE_GNBS = 40;
export const isClose = (a: Place, b: Place, near = CLOSE) =>
  Math.abs(a[0] - b[0]) < near && Math.abs(a[1] - b[1]) < near;
/** Marks do not go further than this from the middle of the map, or all others would be too small to see. */
const FAR = 1000;
const within = (at: number, middle: number, far = FAR) => Math.min(Math.max(at, middle - far), middle + far);
/** So much is in sight at least, in meters, because the next gNB will not stand next to the first one. */
const LEAST = 1000;

/** A scale with which all gNBs are in sight. It must stay while somebody moves one, or the others would move too. */
export function scaleOf(elements: readonly Piece[]): Scale {
  const places = elements.flatMap(({ kind, position }) => (kind === "gnbs" && position ? [position] : []));
  const range = (axis: "x" | "y"): [number, number] => {
    if (places.length === 0) return [0, 0];
    const all = places.map((place) => place[axis]);
    return [Math.min(...all), Math.max(...all)];
  };
  const [west, east] = range("x");
  const [south, north] = range("y");
  return {
    middle: { x: (west + east) / 2, y: (south + north) / 2 },
    perMeter: Math.min(WIDE / Math.max(east - west, LEAST), HIGH / Math.max(north - south, LEAST)),
  };
}

export const placeAt = ({ middle, perMeter }: Scale, { x, y }: Position): Place => [
  MIDDLE[0] + (x - middle.x) * perMeter,
  MIDDLE[1] - (y - middle.y) * perMeter,
];

/** What reaches further than one point stays so far from the end that all of it fits. */
export const positionAt = ({ middle, perMeter }: Scale, [x, y]: Place, reach: Position = { x: 0, y: 0 }): Position => ({
  x: within(Math.round(middle.x + (x - MIDDLE[0]) / perMeter), 0, FURTHEST - reach.x),
  y: within(Math.round(middle.y - (y - MIDDLE[1]) / perMeter), 0, FURTHEST - reach.y),
});

/** How far the phones of something are from its middle at most. A group without a ground gets one when it gets a place. */
export function reachOf({ kind, ground }: Pick<Piece, "kind" | "ground">): Position {
  if (!ground) return kind === "groups" ? { x: AROUND, y: AROUND } : { x: 0, y: 0 };
  const half = (axis: "x" | "y") => {
    const all = ground.places.map((place) => place[axis]);
    return (Math.max(...all) - Math.min(...all)) / 2;
  };
  return { x: half("x"), y: half("y") };
}

/** How the functions of the core reach each other, as runs show it, but for the UPFs. */
const CORE: readonly (readonly [string, string, Link["on"][number]])[] = [
  ["amf", "ausf", "SBI"],
  ["ausf", "udm", "SBI"],
  ["amf", "udm", "SBI"],
  ["amf", "smf", "SBI"],
  ["smf", "udm", "SBI"],
  ["amf", "eir", "SBI"],
  ["amf", "nssf", "SBI"],
  ["smf", "pcf", "SBI"],
];

export const keyOf = ({ kind, name }: Pick<Piece, "kind" | "name">) => `${kind} ${name}`;

export interface Board {
  /** Where phones are, by the key of the phone or group, and the way from the place of something to its mark beside it. */
  readonly grounds: { readonly key: string; readonly is: "area" | "points"; readonly places: readonly Place[] }[];
  readonly marks: Mark[];
  readonly links: Link[];
}

/** `moved` says where people put marks for which the file has no place. `scale` is there only with `radio`. */
export function boardOf(
  pieces: readonly Piece[],
  core: Core,
  scale: Scale | undefined,
  moved: ReadonlyMap<string, Place>,
): Board {
  const mark = (key: string, role: Mark["role"], name: string): Mark => ({
    key,
    role,
    name,
    nodes: [],
    isGroup: false,
    isPlaced: false,
    x: 0,
    y: 0,
  });
  // The core says where UPFs stand and what they reach.
  const elements = pieces.filter(({ kind }) => kind !== "upfs");
  const marks = [
    ...elements.map((element) => ({
      ...mark(keyOf(element), element.kind === "gnbs" ? "gnb" : "phone", element.name),
      ...(element.kind === "groups" && { isGroup: true, amount: element.count }),
    })),
    ...core.functions.map((name) => mark(`core ${name}`, "function", name)),
    ...core.upfs.map(({ name }) => mark(`upfs ${name}`, "function", name)),
    ...core.servers.map((name) => mark(`core ${name}`, "function", name)),
  ];
  const upfs = new Set(core.upfs.map(({ name }) => name));
  const servers = new Set(core.servers);
  const places = placesOf(marks, undefined, ({ name }) =>
    upfs.has(name) ? "upf" : servers.has(name) ? "internet" : name,
  );
  // Phones stand left of the map, which is wider than a column of gNBs.
  const right = Math.max(...marks.flatMap(({ role }, at) => (role === "phone" ? [(places[at] as Place)[0]] : [])));
  const taken: Place[] = [];
  for (const [at, one] of marks.entries()) {
    const position = scale && elements[at]?.position;
    const tidy = places[at] as Place;
    const own: Place = scale && one.role === "phone" ? [tidy[0] - right + LEFT, tidy[1]] : tidy;
    [one.x, one.y] = position ? placeAt(scale, position) : (moved.get(one.key) ?? own);
    // The gNBs come first. The middle of a group is often where one of them stands, so its mark is below that.
    if (position) {
      [one.x, one.y] = [within(one.x, MIDDLE[0]), within(one.y, MIDDLE[1])];
      const near = one.role === "phone" ? CLOSE : CLOSE_GNBS;
      while (taken.some((other) => isClose(other, [one.x, one.y], near))) one.y += near;
    }
    if (position) taken.push([one.x, one.y]);
  }

  const at = new Map(marks.map(({ key }, number) => [key, number]));
  const links: Link[] = [];
  const link = (from: string, to: string, on: Link["on"]) => {
    const [a, b] = [at.get(from), at.get(to)];
    if (a !== undefined && b !== undefined) links.push({ key: linkKey(a, b), a, b, on });
  };
  for (const element of elements) {
    if (element.kind === "gnbs") {
      link(keyOf(element), "core amf", ["N2"]);
      for (const { name, gnbs } of core.upfs) {
        if (!gnbs || gnbs.includes(element.name)) link(keyOf(element), `upfs ${name}`, ["N3"]);
      }
      // A phone that is somewhere uses the gNB that it hears best, so a line would promise too much.
    } else if (!scale || !element.position) {
      for (const gnb of new Set(element.gnbs)) link(keyOf(element), `gnbs ${gnb}`, ["N1"]);
    }
  }
  for (const [a, b, on] of CORE) link(`core ${a}`, `core ${b}`, [on]);
  for (const { name, servers: reached = core.servers } of core.upfs) {
    link("core smf", `upfs ${name}`, ["N4"]);
    for (const server of reached) link(`upfs ${name}`, `core ${server}`, ["N6"]);
  }
  const grounds = elements.flatMap((element, number): Board["grounds"] => {
    if (!scale || !element.position) return [];
    const key = keyOf(element);
    const { ground } = element;
    if (ground) return [{ key, is: ground.is, places: ground.places.map((one) => placeAt(scale, one)) }];
    const { x, y } = marks[number] as Mark;
    const place = placeAt(scale, element.position);
    return x === place[0] && y === place[1] ? [] : [{ key, is: "points", places: [place, [x, y]] }];
  });
  return { marks, links, grounds };
}

/** The gNB on which something was dropped. */
export function gnbAt({ marks }: Board, [x, y]: Place): string | undefined {
  const far = (mark: Mark) => Math.hypot(mark.x - x, mark.y - y);
  const [nearest] = marks.filter(({ role }) => role === "gnb").sort((a, b) => far(a) - far(b));
  return nearest && far(nearest) <= 48 ? nearest.name : undefined;
}

/** What is wrong with a scenario, by its elements. The rest is about the whole file. */
export interface Problem {
  readonly words: string;
  readonly line?: number;
}

/** Takes the lines and words out of what the core says when it refuses a scenario. */
export function problemsIn(message: string): Problem[] {
  const lines = message.split("\n").filter((line) => line.trim() !== "");
  // The first line only says that there are problems.
  const all = lines.length > 1 && lines[0]?.endsWith(":") ? lines.slice(1) : lines;
  return all.map((line) => {
    const [, number, words] = line.match(/^(\d+):\d+: (.*)$/) ?? [];
    return words === undefined ? { words: line } : { words, line: Number(number) };
  });
}
