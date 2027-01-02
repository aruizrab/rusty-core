// What phones and gNBs are doing at any place of a run, and which faults struck until then.
import type { Handover } from "../run/radio.ts";
import { kindNumber as kinds, NONE, OUTSIDE, type Run } from "../run/run.ts";
import { linkKey, type Mark, type Network } from "./network.ts";
import type { Where } from "./where.ts";

/** What a node says about itself. The table says nothing before the first report. */
export const STATES = [
  "unknown",
  "registering",
  "registered",
  "refused",
  "deregistered",
  "connected",
  "disconnected",
  "off",
] as const;
export type State = (typeof STATES)[number];
const code = Object.fromEntries(STATES.map((state, number) => [state, number])) as Record<State, number>;

const CELL = 0;
const STATE = 1;
const SESSION = 2;

/** Everything in a run that changes what a node is doing, in order. */
export interface Changes {
  row: number[];
  node: number[];
  what: number[];
  value: number[];
  /** The first gNB that each phone uses. */
  first: Int32Array;
  faults: number[];
  /** If the table starts later than the run, so nobody knows what the nodes did before. */
  startsLate: boolean;
}

const OF_PHONE: Record<string, [what: number, value: number]> = {
  Registered: [STATE, code.registered],
  RegistrationFailed: [STATE, code.refused],
  Deregistered: [STATE, code.deregistered],
  SessionOpened: [SESSION, 1],
  SessionClosed: [SESSION, -1],
};
const OF_GNB: Record<string, [what: number, value: number]> = {
  SetupComplete: [STATE, code.connected],
  AmfLost: [STATE, code.disconnected],
  Restarted: [STATE, code.disconnected],
  Failed: [STATE, code.disconnected],
  // Somebody wanted that, so it is nothing bad.
  SwitchedOff: [STATE, code.off],
};

export function changesOf(run: Run): Changes {
  const { count, kind, node, peer, name, names, roles, interfaces } = run;
  const changes: Changes = {
    row: [],
    node: [],
    what: [],
    value: [],
    first: new Int32Array(run.nodes.length).fill(NONE),
    faults: [],
    startsLate: run.cause.includes(OUTSIDE),
  };
  const hasSaid = new Uint8Array(run.nodes.length);
  const add = (row: number, of: number, what: number, value: number) => {
    if (what === STATE) hasSaid[of] = 1;
    changes.row.push(row);
    changes.node.push(of);
    changes.what.push(what);
    changes.value.push(value);
  };
  const ofPhone = names.map((text) => (Object.hasOwn(OF_PHONE, text) ? OF_PHONE[text] : undefined));
  const ofGnb = names.map((text) => (Object.hasOwn(OF_GNB, text) ? OF_GNB[text] : undefined));
  const cell = changes.first.slice();
  const goTo = (row: number, own: number, to: number) => {
    if (to < 0 || cell[own] === to) return;
    if (cell[own] === NONE) changes.first[own] = to;
    else add(row, own, CELL, to);
    cell[own] = to;
  };
  const measured = run.radio?.measured;
  let next = 0;
  const onAir = interfaces.map((on) => on === "n1" || on === "radio");
  const command = interfaces.indexOf("command");
  const register = names.indexOf("Register");
  const request = names.indexOf("RegistrationRequest");
  const ofWhat = [kinds.reported, kinds.fault, kinds.step];
  for (let row = 0; row < count; row++) {
    const own = node[row] as number;
    const called = name[row] as number;
    if (kind[row] === kinds.fault) changes.faults.push(row);
    // What a step does to a gNB has the kind of a step if it is no fault.
    if (roles[own] === "gnb" && ofWhat.includes(kind[row] as number)) {
      const change = ofGnb[called];
      if (change) add(row, own, ...change);
    }
    if (roles[own] !== "phone") continue;
    if (kind[row] === kinds.reported) {
      // A phone without a connection chooses another gNB and only says so here.
      while ((measured?.row[next] ?? count) < row) next += 1;
      if (measured?.row[next] === row) goTo(row, own, measured.gnb[next] as number);
      const change = ofPhone[called];
      if (change) add(row, own, ...change);
    } else if (kind[row] === kinds.received && command !== NONE && run.interface[row] === command) {
      if (called === register && register !== NONE) add(row, own, STATE, code.registering);
    } else if (kind[row] === kinds.sent && onAir[run.interface[row] as number]) {
      // One that is registered sends this too, for example because it moved.
      const isNew = !changes.startsLate || hasSaid[own] === 1;
      if (called === request && request !== NONE && isNew) add(row, own, STATE, code.registering);
      // A phone that is handed over sends its first message to the new gNB.
      goTo(row, own, peer[row] as number);
    }
  }
  return changes;
}

/** Where a fault struck: at a mark, or on the line between two. */
export interface Strike {
  count: number;
  /** The last fault there. */
  row: number;
}

export class Past {
  readonly #changes: Changes;
  readonly #run: Run;
  readonly #network: Network;
  readonly #phone: number | undefined;
  #next = 0;
  #nextFault = 0;
  #row = NONE;
  /** Numbers into `STATES`, for each node. */
  state: Uint8Array;
  sessions: Uint8Array;
  /** The gNB of each phone. */
  cell: Int32Array;
  /** The last row that has happened. */
  get row(): number {
    return this.#row;
  }
  /** By the key of a line, or the number of a mark. */
  strikes = new Map<string, Strike>();

  /** If counts can only say how many there are at least. */
  get startsLate(): boolean {
    return this.#changes.startsLate;
  }

  /** With a phone, only faults count that struck it or nobody's messages. */
  constructor(run: Run, changes: Changes, network: Network, phone: number | undefined) {
    this.#run = run;
    this.#changes = changes;
    this.#network = network;
    this.#phone = phone;
    this.state = new Uint8Array(run.nodes.length);
    this.sessions = new Uint8Array(run.nodes.length);
    this.cell = changes.first.slice();
  }

  /** Goes to where this row has just happened. Backwards starts again, which is quick enough. */
  seek(row: number): void {
    const { row: rows, node, what, value, first, faults } = this.#changes;
    if (row < this.#row) {
      this.#next = 0;
      this.#nextFault = 0;
      this.state.fill(0);
      this.sessions.fill(0);
      this.cell.set(first);
      this.strikes.clear();
    }
    this.#row = row;
    for (; this.#next < rows.length && (rows[this.#next] as number) <= row; this.#next++) {
      const of = node[this.#next] as number;
      const to = value[this.#next] as number;
      if (what[this.#next] === CELL) this.cell[of] = to;
      else if (what[this.#next] === SESSION) this.sessions[of] = Math.max((this.sessions[of] as number) + to, 0);
      // A phone that is registered says so again when it moves or for the clock. It does not lose anything by that.
      else if (to !== code.registering || this.state[of] !== code.registered) this.state[of] = to;
      if (what[this.#next] === STATE && to === code.deregistered) this.sessions[of] = 0;
    }
    for (; this.#nextFault < faults.length && (faults[this.#nextFault] as number) <= row; this.#nextFault++) {
      this.#strike(faults[this.#nextFault] as number);
    }
  }

  /** The handover of a phone that goes on now. */
  handoverOf(node: number): Handover | undefined {
    const last = this.#network.where.handover(node, this.#row);
    return last?.is === "going on" && this.cell[node] !== last.handover.to ? last.handover : undefined;
  }

  get where(): Where {
    return this.#network.where;
  }

  nameOf(node: number): string {
    return this.#run.nodes[node] as string;
  }

  #strike(row: number): void {
    const { phone, message, node, peer } = this.#run;
    if (this.#phone !== undefined && phone[row] !== this.#phone && phone[row] !== NONE) return;
    const key = placeOfFault(this.#network, { message, node, peer }, row);
    if (key === undefined) return;
    this.strikes.set(key, { count: (this.strikes.get(key)?.count ?? 0) + 1, row });
  }
}

/** The key of the line or the number of the mark where a fault struck. */
export function placeOfFault(
  { marks, markOf, plot }: Network,
  { message, node, peer }: Pick<Run, "message" | "node" | "peer">,
  row: number,
): string | undefined {
  const sent = message[row] as number;
  const at = markOf[node[row] as number] as number;
  // On a map, there is no line to the mark of a group whose phones are elsewhere.
  const isSpread = (mark: number) => plot !== undefined && marks[mark]?.isGroup && marks[mark]?.role === "phone";
  if (sent >= 0 && peer[sent] !== NONE) {
    const from = markOf[node[sent] as number] as number;
    const to = markOf[peer[sent] as number] as number;
    if (from !== NONE && isSpread(from)) return String(from);
    if (to !== NONE && isSpread(to)) return String(to);
    if (from !== NONE && to !== NONE && from !== to) return linkKey(from, to);
  }
  return at === NONE ? undefined : String(at);
}

export function stateOf(past: Past, node: number): State {
  return STATES[past.state[node] as number] as State;
}

/** Who arranges a handover: the gNBs between them, or the core. */
export function byWay({ path }: Handover): string {
  return path === "Xn" ? "over Xn" : "through the AMF";
}

/** What a mark says below its name. */
export interface Status {
  /** What kind of news it is, for the color. */
  is: "" | "ok" | "bad" | "busy";
  words: string;
}

export function statusOf(past: Past, mark: Mark): Status {
  const [first] = mark.nodes;
  if (mark.role === "function" || mark.role === "timeline" || first === undefined) return { is: "", words: "" };
  if (!mark.isGroup) return statusOfNode(past, first, mark.role);
  const orMore = past.startsLate ? " or more" : "";
  if (mark.role === "gnb") {
    const connected = mark.nodes.filter((node) => stateOf(past, node) === "connected").length;
    return { is: connected > 0 ? "ok" : "", words: `${connected.toLocaleString("en")}${orMore} connected` };
  }
  let registered = 0;
  let refused = 0;
  let busy = 0;
  for (const node of mark.nodes) {
    const state = stateOf(past, node);
    if (state === "registered") registered += 1;
    if (state === "refused") refused += 1;
    if (state === "registering") busy += 1;
  }
  if (refused > 0) return { is: "bad", words: `✕ ${refused.toLocaleString("en")} refused` };
  return {
    is: busy > 0 ? "busy" : registered > 0 ? "ok" : "",
    words: `${registered.toLocaleString("en")}${orMore} registered`,
  };
}

export function statusOfNode(past: Past, node: number, role: Mark["role"]): Status {
  const moves = role === "phone" ? past.handoverOf(node) : undefined;
  if (moves) return { is: "busy", words: `… goes to ${past.nameOf(moves.to)} ${byWay(moves)}` };
  const state = stateOf(past, node);
  switch (state) {
    case "unknown":
      return { is: "", words: "" };
    case "registering":
      return { is: "busy", words: "… registering" };
    case "registered":
      return { is: "ok", words: past.sessions[node] ? "✓ in a session" : "✓ registered" };
    case "refused":
      return { is: "bad", words: "✕ refused" };
    case "deregistered":
      return { is: "", words: "deregistered" };
    case "connected":
      return { is: "ok", words: "✓ connected" };
    case "disconnected":
      return { is: "bad", words: role === "gnb" ? "✕ no AMF" : "✕ disconnected" };
    case "off":
      return { is: "", words: "off" };
  }
}
