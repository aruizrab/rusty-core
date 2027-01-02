// Where gNBs and phones are, what phones receive there, and how they were handed over. The columns do not say
// it, only `data` does, see docs/datasets.md.
import { copied, members, parsed } from "./json.ts";
import { kindNumber as kinds, NONE, type Run } from "./run.ts";
import type { Source } from "./source.ts";

/** Centimeters to the east and to the north. */
export interface Position {
  x: number;
  y: number;
}

/** With more gNBs than this, their marks would cover each other on the map. */
export const MOST_SITES = 40;

/** A gNB with its place. */
export interface Site extends Position {
  node: number;
  /** How far its signal reaches on average, from strong to weak: hundredths of dBm, and centimeters. */
  coverage: { rsrp: number; distance: number }[];
}

/** What phones measured, in the order of the run. */
export interface Measurements {
  /** The rows in which they reported it. */
  row: Int32Array;
  node: Int32Array;
  x: Int32Array;
  y: Int32Array;
  /** The node of the gNB that the phone uses, or `NONE` if it is not known. */
  gnb: Int32Array;
  /** In hundredths of dBm. */
  rsrp: Int32Array;
  /** In hundredths of dB. */
  sinr: Int32Array;
}

export interface Handover {
  phone: number;
  from: number;
  to: number;
  /** The interface over which the gNBs arranged it: "Xn", or "N2" for the AMF. */
  path: string;
  /** The row in which the old gNB asked for it. */
  row: number;
  /** The row in which the phone said that it hears the new gNB better, or `NONE`. */
  reason: number;
  /** The row in which the phone was at the new gNB, or the old one gave up. `NONE` if it still goes on. */
  end: number;
  isDone: boolean;
  /** The row in which the phone gave up, because the new gNB did not answer when it was there. Otherwise `NONE`. */
  lost: number;
  /** Why the old gNB gave up, if somebody told it, as it is in the table. */
  why?: string;
}

export interface Radio {
  sites: Site[];
  measured: Measurements;
  /** In the order in which they began. */
  handovers: Handover[];
}

/** The numbers by which `data` calls nodes, as they are written, because they can need 64 bits. */
export type Numbers = ReadonlyMap<string, number>;

/** Where a gNB is, from what its first event says. */
export function siteOf(node: number, data: string): Site | undefined {
  const antenna = parse(data)?.antenna;
  const [x, y] = [whole(antenna?.position?.x), whole(antenna?.position?.y)];
  if (x === undefined || y === undefined) return undefined;
  const coverage: Site["coverage"] = [];
  let before = 0;
  for (const reach of Array.isArray(antenna.coverage) ? antenna.coverage.slice(0, 32) : []) {
    const distance = whole(reach?.distance);
    const rsrp = whole(reach?.rsrp);
    // Weaker is always farther away. Anything else cannot be drawn.
    if (distance === undefined || rsrp === undefined || distance <= before) continue;
    before = distance;
    coverage.push({ rsrp, distance });
  }
  return { node, x, y, coverage };
}

// biome-ignore lint/suspicious/noExplicitAny: What is in it is checked where it is used.
function parse(text: string | undefined): any {
  try {
    return parsed(text ?? "null");
  } catch {
    return undefined;
  }
}

/** The name inside of a value such as `{"Xn":{"RadioNetwork":"TxnRelocPrepExpiry"}}`. */
function innermost(value: unknown): string | undefined {
  let inner = value;
  for (let depth = 0; depth < 8 && typeof inner === "object" && inner !== null; depth++) [inner] = Object.values(inner);
  return typeof inner === "string" ? copied(inner.slice(0, 80)) : undefined;
}

/** A whole number that has room in the columns. The file can come from a stranger. */
function whole(value: unknown): number | undefined {
  return typeof value === "number" && Number.isInteger(value) && Math.abs(value) < 2 ** 31 ? value : undefined;
}

export async function radioOf(run: Run, source: Source, numbers: Numbers, sites: Site[]): Promise<Radio> {
  const { count, kind, name, names, place } = run;
  const measured = names.indexOf("Measured");
  const requested = names.indexOf("HandoverRequested");
  const failed = names.indexOf("HandoverFailed");
  const rows: number[] = [];
  for (let row = 0; row < count; row++) {
    const called = name[row] as number;
    if (
      kind[row] === kinds.reported &&
      called !== NONE &&
      (called === measured || called === requested || called === failed)
    )
      rows.push(row);
  }
  const data = await source.data(rows.map((row) => place[row] as number));
  const found: Measurements = {
    row: new Int32Array(rows.length),
    node: new Int32Array(rows.length),
    x: new Int32Array(rows.length),
    y: new Int32Array(rows.length),
    gnb: new Int32Array(rows.length),
    rsrp: new Int32Array(rows.length),
    sinr: new Int32Array(rows.length),
  };
  const asked = new Map<number, { to: number; path: string }>();
  const reasons = new Map<number, string>();
  let next = 0;
  for (const [at, text] of data.entries()) {
    const row = rows[at] as number;
    if (text === undefined) continue;
    const says = members(text);
    if (name[row] === requested) {
      const to = numbers.get(says.get("to") ?? "");
      if (to !== undefined) asked.set(row, { to, path: parse(says.get("path")) === "Xn" ? "Xn" : "N2" });
      continue;
    }
    if (name[row] === failed) {
      const why = innermost(parse(says.get("cause")));
      if (why !== undefined) reasons.set(row, why);
      continue;
    }
    const { x, y } = parse(says.get("position")) ?? {};
    const values = [x, y, Number(says.get("rsrp")), Number(says.get("sinr"))].map(whole);
    if (values.includes(undefined)) continue;
    [found.x[next], found.y[next], found.rsrp[next], found.sinr[next]] = values as [number, number, number, number];
    found.row[next] = row;
    found.node[next] = run.node[row] as number;
    found.gnb[next] = numbers.get(says.get("gnb") ?? "") ?? NONE;
    next += 1;
  }
  const cut = <T extends Record<string, Int32Array>>(columns: T): T =>
    Object.fromEntries(Object.entries(columns).map(([key, column]) => [key, column.slice(0, next)])) as T;
  return { sites, measured: cut({ ...found }), handovers: handoversOf(run, asked, reasons) };
}

/** Follows each handover from the request of the old gNB to its end. */
function handoversOf(
  run: Run,
  asked: ReadonlyMap<number, { to: number; path: string }>,
  reasons: ReadonlyMap<number, string>,
): Handover[] {
  if (asked.size === 0) return [];
  const { kind, name, names, node, phone, cause } = run;
  const [done, absent, failed, released, better, ...gone] = [
    "HandedOver",
    "NotArrived",
    "HandoverFailed",
    "PhoneReleased",
    "HearsBetter",
    "Restarted",
    "Failed",
    "SwitchedOff",
  ].map((text) => names.indexOf(text));
  const handovers: Handover[] = [];
  const open = new Map<number, Handover>();
  const last = new Map<number, Handover>();
  const end = (of: number, row: number, isDone: boolean) => {
    const handover = open.get(of);
    if (!handover) return;
    const why = reasons.get(row);
    Object.assign(handover, { end: row, isDone, ...(why !== undefined && { why }) });
    open.delete(of);
  };
  for (let row = 0; row < run.count; row++) {
    const of = phone[row] as number;
    const isOfStep = kind[row] === kinds.fault || kind[row] === kinds.step;
    if (isOfStep && name[row] !== NONE && gone.includes(name[row] as number)) {
      for (const [other, { from }] of open) if (from === node[row]) end(other, row, false);
    }
    if (kind[row] !== kinds.reported || of < 0 || name[row] === NONE) continue;
    const request = asked.get(row);
    if (request) {
      // Two at once cannot be, so the end of the first one is not in the table.
      end(of, row, false);
      let reason = cause[row] as number;
      while (reason >= 0 && !(kind[reason] === kinds.sent && name[reason] === better)) reason = cause[reason] as number;
      const handover = { phone: of, from: node[row] as number, ...request, row, end: NONE, isDone: false, lost: NONE };
      handovers.push({ ...handover, reason: reason >= 0 ? reason : NONE });
      open.set(of, handovers.at(-1) as Handover);
      last.set(of, handovers.at(-1) as Handover);
    } else if (name[row] === done) end(of, row, true);
    else if (name[row] === absent) {
      const handover = last.get(of);
      if (handover?.isDone && handover.lost === NONE) handover.lost = row;
    } else if ((name[row] === failed || name[row] === released) && node[row] === open.get(of)?.from)
      end(of, row, false);
  }
  return handovers;
}

/** Why a phone was to go to another gNB, with hundredths of dBm. */
export interface Better {
  from: number;
  to: number;
  /** How strong the old gNB was when the phone said that it hears the other one better. */
  before?: number;
  /** The first time that the phone measured the new one. It is later, because a phone only says how strong its own gNB is. */
  after?: { rsrp: number; time: number };
}

/** What is behind this row if a phone said in it that it hears another gNB better, and its gNB tried to hand it over. */
export function betterAt({ radio, time }: Run, row: number): Better | undefined {
  const handover = radio?.handovers.find(({ reason }) => reason === row);
  if (!radio || !handover) return undefined;
  const { phone, from, to, end, isDone } = handover;
  const { measured } = radio;
  const found: Better = { from, to };
  for (let at = 0; at < measured.row.length; at++) {
    if (measured.node[at] !== phone) continue;
    const [then, rsrp] = [measured.row[at] as number, measured.rsrp[at] as number];
    // The phone measures at the same moment, but says it afterwards.
    if ((time[then] as number) <= (time[row] as number)) {
      if (measured.gnb[at] === from) found.before = rsrp;
    } else if (!isDone) break;
    else if (then > end) {
      if (measured.gnb[at] === to) found.after = { rsrp, time: time[then] as number };
      break;
    }
  }
  return found;
}
