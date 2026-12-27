// Where phones and gNBs of a run are at any time, on a map of their own scale, and which phones are being handed over.
import type { Handover, Measurements, Position, Site } from "../run/radio.ts";
import { NONE, type Run } from "../run/run.ts";
import type { Network } from "./network.ts";

/** With more gNBs than this, their marks would cover each other. */
export const MOST_SITES = 40;
/** The room for the map on the canvas, whose right edge is next to the core. */
const RIGHT = 335;
const MIDDLE = 215;
const WIDE = 700;
const HIGH = 460;
/** A map shows at least 100 m, in centimeters. */
const SMALLEST = 10_000;
/** How much of the length of a row of gNBs there is at least on each side of it. */
const BESIDE = 0.2;

/** How places in the run become places on the canvas. North is up. */
export interface Plot {
  sites: Site[];
  /** How long a centimeter is on the canvas. */
  scale: number;
  left: number;
  top: number;
  right: number;
  bottom: number;
  at(position: Position): [x: number, y: number];
}

/** There is a map only if the run says where all gNBs are, because the lines to the others would mean nothing on it. */
export function plotOf(run: Run): Plot | undefined {
  const { radio, roles } = run;
  const gnbs = roles.filter((role) => role === "gnb").length;
  if (!radio || gnbs === 0 || radio.sites.length !== gnbs || gnbs > MOST_SITES) return undefined;
  let [west, east, south, north] = [
    Number.POSITIVE_INFINITY,
    Number.NEGATIVE_INFINITY,
    Number.POSITIVE_INFINITY,
    Number.NEGATIVE_INFINITY,
  ];
  const reach = (x: number, y: number) => {
    west = Math.min(west, x);
    east = Math.max(east, x);
    south = Math.min(south, y);
    north = Math.max(north, y);
  };
  for (const { x, y } of radio.sites) reach(x, y);
  // gNBs along a street have phones on both sides of it. With room for them, a map that grows with its run rarely changes.
  const [length, height] = [east - west, north - south];
  const [middleX, middleY] = [(west + east) / 2, (south + north) / 2];
  reach(middleX - height * BESIDE, middleY - length * BESIDE);
  reach(middleX + height * BESIDE, middleY + length * BESIDE);
  const { x, y } = radio.measured;
  for (let at = 0; at < x.length; at++) reach(x[at] as number, y[at] as number);
  const scale = Math.min(WIDE / Math.max(east - west, SMALLEST), HIGH / Math.max(north - south, SMALLEST));
  const [wide, high] = [(east - west) * scale, (north - south) * scale];
  const [left, top] = [RIGHT - wide, MIDDLE - high / 2];
  return {
    sites: radio.sites,
    scale,
    left,
    top,
    right: RIGHT,
    bottom: top + high,
    at: (position) => [left + (position.x - west) * scale, top + (north - position.y) * scale],
  };
}

/** What a phone said about its signal. */
export interface Signal {
  gnb: number;
  rsrp: number;
  sinr: number;
}

export interface Standing {
  handover: Handover;
  is: "going on" | "done" | "failed";
}

export class Where {
  readonly #columns: Pick<Measurements, "row" | "x" | "y" | "gnb" | "rsrp" | "sinr">;
  /** The measurements of each phone, in order: those of node `n` are from `#start[n]` to `#start[n + 1]`. */
  readonly #start: Int32Array;
  readonly #measured: Int32Array;
  readonly #times: Float64Array;
  readonly #handovers = new Map<number, Handover[]>();

  constructor(run: Run) {
    const none = new Int32Array();
    const nodes = run.radio?.measured.node ?? none;
    this.#columns = run.radio?.measured ?? { row: none, x: none, y: none, gnb: none, rsrp: none, sinr: none };
    const { row: rows } = this.#columns;
    this.#start = new Int32Array(run.nodes.length + 1);
    for (const node of nodes) this.#start[node + 1] = (this.#start[node + 1] as number) + 1;
    for (let at = 1; at < this.#start.length; at++) {
      this.#start[at] = (this.#start[at] as number) + (this.#start[at - 1] as number);
    }
    const next = this.#start.slice();
    this.#measured = new Int32Array(nodes.length);
    for (const [at, node] of nodes.entries()) {
      this.#measured[next[node] as number] = at;
      next[node] = (next[node] as number) + 1;
    }
    this.#times = Float64Array.from(this.#measured, (at) => run.time[rows[at] as number] as number);
    for (const handover of run.radio?.handovers ?? []) {
      const known = this.#handovers.get(handover.phone);
      if (known) known.push(handover);
      else this.#handovers.set(handover.phone, [handover]);
    }
  }

  /** If the run says where this node was. */
  has(node: number): boolean {
    return (this.#start[node] as number) < (this.#start[node + 1] as number);
  }

  /** If it had said that by this time. */
  isThere(node: number, time: number): boolean {
    return this.has(node) && (this.#times[this.#start[node] as number] as number) <= time;
  }

  /** Where a phone is, between two measurements on the straight way. Before the first one, it is where it will start. */
  at(node: number, time: number): Position | undefined {
    if (!this.has(node)) return undefined;
    const [start, end] = [this.#start[node] as number, this.#start[node + 1] as number];
    const after = firstAfter(start, end, (at) => (this.#times[at] as number) > time);
    const before = Math.max(after - 1, start);
    const from = this.#position(before);
    if (after === end || after === start) return from;
    const to = this.#position(after);
    const [earlier, later] = [this.#times[before] as number, this.#times[after] as number];
    const share = (time - earlier) / (later - earlier);
    return { x: from.x + (to.x - from.x) * share, y: from.y + (to.y - from.y) * share };
  }

  /** What a phone reported last until this row. */
  signal(node: number, row: number): Signal | undefined {
    const [start, end] = [this.#start[node] as number, this.#start[node + 1] as number];
    const rowOf = (at: number) => this.#columns.row[this.#measured[at] as number] as number;
    const last = firstAfter(start, end, (at) => rowOf(at) > row) - 1;
    if (last < start) return undefined;
    const at = this.#measured[last] as number;
    const { gnb, rsrp, sinr } = this.#columns;
    return { gnb: gnb[at] as number, rsrp: rsrp[at] as number, sinr: sinr[at] as number };
  }

  /** The last handover of a phone that began until this row, and how it stands there. */
  handover(node: number, row: number): Standing | undefined {
    const handover = this.#handovers.get(node)?.findLast((one) => beginOf(one) <= row);
    if (!handover) return undefined;
    const { end, lost, isDone } = handover;
    const goesOn = end === NONE || end > row;
    const hasFailed = lost === NONE ? !isDone : lost <= row;
    return { handover, is: goesOn ? "going on" : hasFailed ? "failed" : "done" };
  }

  #position(at: number): Position {
    const { x, y } = this.#columns;
    const measured = this.#measured[at] as number;
    return { x: x[measured] as number, y: y[measured] as number };
  }
}

/** The phones of the groups that are on the map by now. */
export function phonesOnMap({ marks, plot, where }: Network, time: number): { node: number; x: number; y: number }[] {
  if (!plot) return [];
  const found: { node: number; x: number; y: number }[] = [];
  for (const { role, isGroup, nodes } of marks) {
    if (role !== "phone" || !isGroup) continue;
    for (const node of nodes) {
      const position = where.isThere(node, time) ? where.at(node, time) : undefined;
      if (!position) continue;
      const [x, y] = plot.at(position);
      found.push({ node, x, y });
    }
  }
  return found;
}

/** The row of its first message: what the phone said to its gNB, or else what that one asked for. */
export function beginOf({ reason, row }: Handover): number {
  return reason === NONE ? row : reason;
}

function firstAfter(low: number, high: number, isAfter: (at: number) => boolean): number {
  while (low < high) {
    const middle = (low + high) >> 1;
    if (isAfter(middle)) high = middle;
    else low = middle + 1;
  }
  return low;
}

/** A round length that fits, for the scale: how many meters, and how many pixels that is. */
export function scaleOf(pixelsPerMeter: number, most = 110): { meters: number; pixels: number } {
  const power = 10 ** Math.floor(Math.log10(most / pixelsPerMeter));
  const meters = ([5, 2, 1].find((times) => times * power * pixelsPerMeter <= most) ?? 1) * power;
  return { meters, pixels: meters * pixelsPerMeter };
}
