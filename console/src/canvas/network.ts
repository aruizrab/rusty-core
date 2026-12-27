// What of a run is on the canvas, and where: the marks of nodes and groups of them, and the lines between them.
import { kindNumber as kinds, NONE, type Role, type Run } from "../run/run.ts";
import { type Group, groupOf } from "../run/view.ts";
import { MOST_SITES, type Plot, plotOf, Where } from "./where.ts";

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
  /** If the run says where it is, so that nobody can move it. */
  isPlaced: boolean;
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
  pairs: { node: number; peer: number; on: Group[] }[];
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
  const { compare } = new Intl.Collator("en", { numeric: true });
  const gnbs = of("gnb").sort((a, b) => compare(run.nodes[a] as string, run.nodes[b] as string));
  const plot = plotOf(run);
  return {
    plot,
    where: new Where(run),
    bundles: [
      ...phoneBundles(run, single),
      ...all(gnbs, plot ? MOST_SITES : MOST_GNBS, "gNBs"),
      ...all(of("function"), MOST_FUNCTIONS, "core"),
    ],
    pairs: pairsOf(run),
  };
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

/** Which nodes other than phones sent messages to each other. */
function pairsOf(run: Run): Plan["pairs"] {
  const { count, kind, node, peer, roles, nodes } = run;
  const isFixed = roles.map((role) => role === "gnb" || role === "function");
  const found = new Map<number, Set<number>>();
  for (let row = 0; row < count; row++) {
    if (kind[row] !== kinds.sent) continue;
    const from = node[row] as number;
    const to = peer[row] as number;
    if (to < 0 || !isFixed[from] || !isFixed[to]) continue;
    const pair = Math.min(from, to) * nodes.length + Math.max(from, to);
    const on = found.get(pair);
    if (on) on.add(run.interface[row] as number);
    else found.set(pair, new Set([run.interface[row] as number]));
  }
  return Array.from(found, ([pair, on]) => ({
    node: Math.floor(pair / nodes.length),
    peer: pair % nodes.length,
    on: [...new Set([...on].map((number) => groupOf(run.interfaces[number])))],
  }));
}

/** The nodes in `apart`, such as the phone that is followed, get a mark of their own next to their group. */
export function network(run: Run, { bundles, pairs, plot, where }: Plan, apart: ReadonlySet<number>): Network {
  const marks: Mark[] = [];
  const markOf = new Int32Array(run.nodes.length).fill(NONE);
  const add = (bundle: Bundle, isGroup: boolean, [x, y]: Place) => {
    for (const node of bundle.nodes) markOf[node] = marks.length;
    const [first] = bundle.nodes;
    const isPhone = bundle.role === "phone" && !isGroup && first !== undefined;
    const isPlaced = plot !== undefined && (bundle.role === "gnb" || (isPhone && where.has(first)));
    marks.push({ ...bundle, isGroup, isPlaced, x, y });
  };
  const places = placesOf(bundles, plot);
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
  const links = new Map<string, Link>();
  for (const { node, peer, on } of pairs) {
    const a = markOf[node] as number;
    const b = markOf[peer] as number;
    if (a === b) continue;
    const key = linkKey(a, b);
    const known = links.get(key);
    if (known) known.on = [...new Set([...known.on, ...on])];
    else links.set(key, { key, a, b, on });
  }
  // Between many gNBs, these are the most lines and say the least.
  const rank = ({ a, b }: Link) => (marks[a]?.role === "gnb" && marks[b]?.role === "gnb" ? 1 : 0);
  return [...links.values()].sort((one, other) => rank(one) - rank(other));
}

/** The line between two marks, in whatever direction. */
export function linkKey(a: number, b: number): string {
  return a < b ? `${a} ${b}` : `${b} ${a}`;
}

type Place = [x: number, y: number];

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
  ["upf", [480, 365]],
  ["internet", [670, 365]],
]);

/** Next to a map, the lines of gNBs come from all heights, so the AMF and the UPF have room above and below the others. */
const HOME_BY_MAP = new Map<string, Place>([
  ["ausf", [620, -30]],
  ["udm", [830, -30]],
  ["amf", [480, 90]],
  ["nssf", [860, 110]],
  ["smf", [670, MIDDLE]],
  ["pcf", [860, 250]],
  ["upf", [480, 340]],
  ["internet", [670, 340]],
]);

function placesOf(bundles: Bundle[], plot: Plot | undefined): Place[] {
  const gnbs = bundles.filter(({ role }) => role === "gnb");
  const phones = bundles.filter(({ role }) => role === "phone");
  const ofGnbs = columns(gnbs.length, GNBS, 110);
  const left = plot ? plot.left - 210 : Math.min(GNBS, ...ofGnbs.map(([x]) => x)) - 265;
  const ofPhones = columns(phones.length, left, 150);
  const taken = new Set<string>();
  let extra = 0;
  const shown: Place[] = [];
  return bundles.map(({ role, name, nodes }) => {
    const site = plot && role === "gnb" ? plot.sites.find(({ node }) => node === nodes[0]) : undefined;
    if (plot && site) {
      const [x, y] = plot.at(site);
      // Those at the same place stand next to each other, because one mark would hide the others.
      const isSame = ([otherX, otherY]: Place) => Math.hypot(otherX - x, otherY - y) < 20;
      const before = shown.filter(isSame).length;
      shown.push([x, y]);
      return [x - before * 100, y];
    }
    if (role === "gnb") return ofGnbs.shift() as Place;
    if (role === "phone") return ofPhones.shift() as Place;
    const home = (plot ? HOME_BY_MAP : HOME).get(name);
    if (home && !taken.has(name)) {
      taken.add(name);
      return home;
    }
    extra += 1;
    return [1050 + 170 * Math.floor((extra - 1) / 4), 65 + 118 * ((extra - 1) % 4)];
  });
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
