// What of a run is on the canvas, and where: the marks of nodes and groups of them, and the lines between them.

import { MOST_SITES } from "../run/radio.ts";
import { kindNumber as kinds, NONE, type Role, type Run } from "../run/run.ts";
import { GROUPS, type Group, groupOf } from "../run/view.ts";
import { spread } from "./chain.ts";
import { type Plot, plotOf, Where } from "./where.ts";

/** At most this many elements are drawn one by one, because more are neither quick nor readable (#58). */
export const MOST = 300;
/** So many phones are drawn one by one. In a larger run, those with the same name before their number are one mark. */
const FEW_PHONES = 6;
const MOST_PHONES = 10;
const MOST_GNBS = 24;
const MOST_FUNCTIONS = 24;

export interface Mark {
  /** Stays the same when another phone is followed. */
  key: string;
  role: Role;
  name: string;
  /** The nodes that it stands for. */
  nodes: number[];
  isGroup: boolean;
  /** How many there are, if that is not how many nodes it stands for. */
  amount?: number;
  /** If the run says where it is, so that nobody can move it. */
  isPlaced: boolean;
  /** Where it really is, if others are too close to draw it there. */
  site?: Place;
  x: number;
  y: number;
}

/** A line between two marks that talk to each other. */
export interface Link {
  key: string;
  a: number;
  b: number;
  on: Group[];
}

export interface Network {
  marks: Mark[];
  /** The mark of each node, or `NONE` for the timeline, which is not a part of the network. */
  markOf: Int32Array;
  /** The lines that are always there. Those of phones depend on where they are. */
  links: Link[];
  /** If the run says where the gNBs are. Then phones that say it too are not at the mark of their group. */
  plot: Plot | undefined;
  where: Where;
}

interface Bundle {
  key: string;
  role: Role;
  name: string;
  nodes: number[];
}

/** What stays the same for the whole run. */
export interface Plan {
  bundles: Bundle[];
  /** Where each of `bundles` is. */
  places: Place[];
  pairs: Map<number, number>;
  plot: Plot | undefined;
  where: Where;
}

export function plan(run: Run): Plan {
  const of = (role: Role) => run.roles.flatMap((is, node) => (is === role ? [node] : []));
  const single = (node: number): Bundle => {
    const name = run.nodes[node] as string;
    return { key: `node ${name}`, role: run.roles[node] as Role, name, nodes: [node] };
  };
  const all = (nodes: number[], most: number, name: string): Bundle[] => {
    if (nodes.length <= most) return nodes.map(single);
    return [{ key: `all ${name}`, role: run.roles[nodes[0] as number] as Role, name, nodes }];
  };
  const plot = plotOf(run);
  const bundles = [
    ...phoneBundles(run, single),
    ...all(run.gnbs, plot ? MOST_SITES : MOST_GNBS, "gNBs"),
    ...all(of("function"), MOST_FUNCTIONS, "core"),
  ];
  const pairs = pairsOf(run);
  const places = placesOf(bundles, plot, ({ name, nodes }) =>
    nodes.length === 1 ? (run.parts[nodes[0] as number] as string) : name,
  );
  return { plot, where: new Where(run), bundles, places: untangled(run, bundles, places, pairs), pairs };
}

/** The table does not name the groups of a scenario, but their phones have the name of the group and a number. */
function phoneBundles(run: Run, single: (node: number) => Bundle): Bundle[] {
  if (run.phones.length <= FEW_PHONES) return run.phones.map(({ node }) => single(node));
  const families = new Map<string, number[]>();
  for (const { node } of run.phones) {
    const name = (run.nodes[node] as string).replace(/-\d+$/, "");
    const family = families.get(name);
    if (family) family.push(node);
    else families.set(name, [node]);
  }
  const groups: Bundle[] = [];
  const alone: number[] = [];
  for (const [name, nodes] of families) {
    if (nodes.length > 1) groups.push({ key: `group ${name}`, role: "phone", name, nodes });
    else alone.push(...nodes);
  }
  if (groups.length > MOST_PHONES) {
    return [{ key: "all phones", role: "phone", name: "phones", nodes: run.phones.map(({ node }) => node) }];
  }
  if (groups.length + alone.length <= MOST_PHONES) return [...alone.map(single), ...groups];
  return [
    ...groups,
    { key: "other phones", role: "phone", name: groups.length > 0 ? "other phones" : "phones", nodes: alone },
  ];
}

/**
 * Which nodes other than phones sent messages to each other: a bit for each of `GROUPS`, by the numbers of both nodes
 * in one. There can be millions of them, and an object for each would stop the page.
 */
function pairsOf({ count, kind, node, peer, roles, nodes, interface: on, interfaces }: Run): Map<number, number> {
  const isFixed = roles.map((role) => role === "gnb" || role === "function");
  const bits = interfaces.map(bitOf);
  const found = new Map<number, number>();
  for (let row = 0; row < count; row++) {
    if (kind[row] !== kinds.sent) continue;
    const from = node[row] as number;
    const to = peer[row] as number;
    if (to < 0 || !isFixed[from] || !isFixed[to]) continue;
    const pair = Math.min(from, to) * nodes.length + Math.max(from, to);
    const known = found.get(pair) ?? 0;
    const all = known | (bits[on[row] as number] ?? bitOf(undefined));
    if (all !== known) found.set(pair, all);
  }
  return found;
}

const bitOf = (name: string | undefined) => 1 << GROUPS.indexOf(groupOf(name));

/** The nodes in `apart`, such as the phone that is followed, get a mark of their own next to their group. */
export function network(run: Run, { bundles, places, pairs, plot, where }: Plan, apart: ReadonlySet<number>): Network {
  const marks: Mark[] = [];
  const markOf = new Int32Array(run.nodes.length).fill(NONE);
  const add = (bundle: Bundle, isGroup: boolean, [x, y]: Place) => {
    for (const node of bundle.nodes) markOf[node] = marks.length;
    const [first] = bundle.nodes;
    const isPhone = bundle.role === "phone" && !isGroup && first !== undefined;
    const isPlaced = plot !== undefined && (bundle.role === "gnb" || (isPhone && where.has(first)));
    const site = isPlaced && bundle.role === "gnb" && first !== undefined ? sites.get(first) : undefined;
    const isAway = site !== undefined && (site[0] !== x || site[1] !== y);
    marks.push({ ...bundle, isGroup, isPlaced, x, y, ...(isAway ? { site } : {}) });
  };
  const sites = new Map(plot?.sites.map((site) => [site.node, plot.at(site)]));
  const ownColumn =
    Math.min(...bundles.flatMap(({ role }, at) => (role === "gnb" ? [(places[at] as Place)[0]] : [])), GNBS) - 125;
  for (const [at, bundle] of bundles.entries()) {
    const place = places[at] as Place;
    const isGroup = bundle.nodes.length > 1;
    const own = isGroup ? bundle.nodes.filter((node) => apart.has(node)) : [];
    // With its last phone apart, the group stays as an empty mark, so that nothing jumps.
    add(
      own.length > 0 ? { ...bundle, nodes: bundle.nodes.filter((node) => !apart.has(node)) } : bundle,
      isGroup,
      place,
    );
    for (const [nth, node] of own.entries()) {
      const name = run.nodes[node] as string;
      add({ key: `node ${name}`, role: bundle.role, name, nodes: [node] }, false, [
        // On a map, one without a place stays with its group.
        bundle.role === "gnb" ? place[0] + 92 : plot ? place[0] + 85 : ownColumn,
        // Between the rows of the others, so that their names have room.
        place[1] - 88 - nth * 74,
      ]);
    }
  }
  return { marks, markOf, links: linksOf(marks, markOf, pairs), plot, where };
}

function linksOf(marks: Mark[], markOf: Int32Array, pairs: Plan["pairs"]): Link[] {
  const found = new Map<number, number>();
  for (const [pair, on] of pairs) {
    const [a, b] = [markOf[Math.floor(pair / markOf.length)] as number, markOf[pair % markOf.length] as number];
    if (a === b) continue;
    const ends = Math.min(a, b) * marks.length + Math.max(a, b);
    found.set(ends, (found.get(ends) ?? 0) | on);
  }
  const links = Array.from(found, ([ends, on]): Link => {
    const [a, b] = [Math.floor(ends / marks.length), ends % marks.length];
    return { key: linkKey(a, b), a, b, on: GROUPS.filter((_, nth) => on & (1 << nth)) };
  });
  // Between many gNBs, these are the most lines and say the least.
  const rank = ({ a, b }: Link) => (marks[a]?.role === "gnb" && marks[b]?.role === "gnb" ? 1 : 0);
  return links.sort((one, other) => rank(one) - rank(other));
}

/** The line between two marks, in whatever direction. */
export function linkKey(a: number, b: number): string {
  return a < b ? `${a} ${b}` : `${b} ${a}`;
}

export type Place = [x: number, y: number];

const MIDDLE = 215;
const GNBS = 260;
/** Signaling is above, and packets of phones go to the right below it. The AMF and the UPF are above each other, so that no line of a gNB passes behind one of them. */
const HOME = new Map<string, Place>([
  ["ausf", [480, 65]],
  ["udm", [670, 65]],
  ["pcf", [860, 65]],
  ["amf", [480, MIDDLE]],
  ["smf", [670, MIDDLE]],
  ["nssf", [860, MIDDLE]],
  ["nsacf", [575, -30]],
  ["eir", [860, 365]],
  ["upf", [480, 365]],
  ["internet", [670, 365]],
]);

/** Next to a map, the lines of gNBs come from all heights, so the AMF and the UPF have room above and below the others. */
const HOME_BY_MAP = new Map<string, Place>([
  ["ausf", [620, -30]],
  ["udm", [830, -30]],
  ["amf", [480, 90]],
  ["nssf", [860, 110]],
  ["nsacf", [1050, 180]],
  ["eir", [670, 90]],
  ["smf", [670, MIDDLE]],
  ["pcf", [860, 250]],
  ["upf", [480, 340]],
  ["internet", [670, 340]],
]);

/** `partOf` says which function one of the core is, because UPFs can have any name. */
export function placesOf<One extends Pick<Bundle, "role" | "name" | "nodes">>(
  bundles: One[],
  plot: Plot | undefined,
  partOf: (one: One) => string,
): Place[] {
  const gnbs = bundles.filter(({ role }) => role === "gnb");
  const phones = bundles.filter(({ role }) => role === "phone");
  const ofGnbs = columns(gnbs.length, GNBS, 110);
  const sites = plot && apart(plot);
  const left = plot
    ? Math.min(plot.left, ...Array.from(sites?.values() ?? [], ([x]) => x)) - 210
    : Math.min(GNBS, ...ofGnbs.map(([x]) => x)) - 265;
  const ofPhones = columns(phones.length, left, 150);
  const taken = new Map<string, number>();
  let extra = 0;
  return bundles.map((one) => {
    const { role, nodes } = one;
    const site = role === "gnb" ? sites?.get(nodes[0] as number) : undefined;
    if (site) return site;
    if (role === "gnb") return ofGnbs.shift() as Place;
    if (role === "phone") return ofPhones.shift() as Place;
    const part = partOf(one);
    const home = (plot ? HOME_BY_MAP : HOME).get(part);
    const others = taken.get(part) ?? 0;
    // Nothing is below UPFs and servers, so there is room for more of them.
    if (home && (others === 0 || part === "upf" || part === "internet")) {
      taken.set(part, others + 1);
      return [home[0], home[1] + others * 118];
    }
    extra += 1;
    return [1050 + 170 * Math.floor((extra - 1) / 4), 65 + 118 * ((extra - 1) % 4)];
  });
}

/** With lines between UPFs, one column of them would hide which ones are connected. */
function untangled({ parts, nodes }: Run, bundles: Bundle[], places: Place[], pairs: Plan["pairs"]): Place[] {
  const isChain = bitOf("n9");
  if (![...pairs.values()].some((on) => on & isChain)) return places;
  const bundleOf = new Int32Array(nodes.length).fill(NONE);
  for (const [at, bundle] of bundles.entries()) for (const node of bundle.nodes) bundleOf[node] = at;
  const found = new Map<number, number>();
  for (const [pair, on] of pairs) {
    const [a, b] = [bundleOf[Math.floor(pair / nodes.length)] as number, bundleOf[pair % nodes.length] as number];
    const ends = Math.min(a, b) * bundles.length + Math.max(a, b);
    if (a !== b) found.set(ends, (found.get(ends) ?? 0) | on);
  }
  const lines = Array.from(found, ([ends, on]) => ({
    a: Math.floor(ends / bundles.length),
    b: ends % bundles.length,
    isChain: (on & isChain) !== 0,
  }));
  const of = (part: string) =>
    bundles.flatMap((bundle, at) =>
      bundle.role === "function" && bundle.nodes.length === 1 && parts[bundle.nodes[0] as number] === part ? [at] : [],
    );
  const gnbs = new Set(bundles.flatMap(({ role }, at) => (role === "gnb" ? [at] : [])));
  return spread(places, { gnbs, upfs: of("upf"), servers: of("internet") }, lines);
}

/** Marks of gNBs do not touch at this distance. */
const TOUCH = 54;
/** So much room do a mark and its name need. */
const ROOM: Place = [100, 92];

/** Where each gNB is drawn: at its place, or at the nearest free one if its mark would touch another. */
function apart(plot: Plot): Map<number, Place> {
  const shown = new Map<number, Place>();
  const crowded: Plot["sites"] = [];
  for (const site of plot.sites) {
    const [x, y] = plot.at(site);
    if ([...shown.values()].some(([otherX, otherY]) => Math.hypot(otherX - x, otherY - y) < TOUCH)) crowded.push(site);
    else shown.set(site.node, [x, y]);
  }
  if (crowded.length === 0) return shown;
  const steps = Array.from({ length: 21 }, (_, at) => at - 10);
  const offsets = steps
    .flatMap((across) => steps.map((down): Place => [across * ROOM[0], down * ROOM[1]]))
    .sort((a, b) => Math.hypot(...a) - Math.hypot(...b));
  for (const site of crowded) {
    const [x, y] = plot.at(site);
    const taken = [...shown.values()];
    const isFree = ([right, down]: Place) =>
      // The core functions are to the right of the map.
      x + right < plot.right + ROOM[0] / 2 &&
      taken.every(
        ([otherX, otherY]) =>
          Math.abs(otherX - x - right) > ROOM[0] * 0.95 || Math.abs(otherY - y - down) > ROOM[1] * 0.95,
      );
    const [right, down] = offsets.find(isFree) ?? [0, 0];
    shown.set(site.node, [x + right, y + down]);
  }
  return shown;
}

export interface Box {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

/** Around the phones and groups without a place, which stand next to the map. `words` is the size of the text in it. */
export function besideOf(marks: Mark[], words: number): Box | undefined {
  const all = marks.filter(({ role, isPlaced }) => role === "phone" && !isPlaced);
  if (all.length === 0) return undefined;
  const half = Math.max(62, words * 4.2);
  const [across, down] = [all.map(({ x }) => x), all.map(({ y }) => y)];
  return {
    left: Math.min(...across) - half,
    right: Math.max(...across) + half,
    top: Math.min(...down) - 50 - words * 1.4,
    bottom: Math.max(...down) + Math.max(78, 40 + words * 1.4),
  };
}

/** Up to five below each other around the middle, and more in columns to the left. */
function columns(count: number, right: number, across: number): Place[] {
  const wide = Math.ceil(count / 5);
  const high = Math.ceil(count / Math.max(wide, 1));
  const down = high < 4 ? 150 : 118;
  return Array.from({ length: count }, (_, at) => {
    const column = Math.floor(at / high);
    const inColumn = Math.min(high, count - column * high);
    // Every second column is shifted, so that lines to the right pass between the marks.
    const shift = wide > 1 && column % 2 === 1 ? down / 2 : 0;
    return [right - column * across, MIDDLE + ((at % high) - (inColumn - 1) / 2) * down + shift];
  });
}
