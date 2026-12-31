// A run in memory: one typed array for each column, because one object for each event would take
// gigabytes (ADR 19). Rows are in the order of the table, so a cause is always an earlier row.
import type { Radio } from "./radio.ts";

/** More events than this do not open at once. */
export const LIMIT = 4_000_000;
/** Only the whole run says which phone an event is about, so all of it is in memory for a while, also for a part. This many events take about 2 GB. */
export const SEARCHED = 16_000_000;

/** No name that Rusty Core writes has more characters than this. Longer ones would only stop the page that shows them. */
const LONGEST_NAME = 1000;
/** The different names of all nodes together, and those of everything else that has one. All are in the memory of the page. A million phones need 14 million. */
const MOST_NAMES = 100_000_000;
/** What messages, timers and steps are called. Rusty Core has a few hundred names, and no scenario adds one. */
const MOST_OTHERS = 100_000;
/** The page looks at each of them more than once. The largest runs have 500,000 phones. */
const MOST_NODES = 1_000_000;
/** So many times can the number of an event be put before that of another one. */
const MOST_MOVES = 1_000_000_000;

/** In a column of rows or names: there is none. */
export const NONE = -1;
/** In a column of rows: there is one, but it is outside of the part that was opened. */
export const OUTSIDE = -2;

/** The number of each kind of event, see docs/datasets.md. Kinds that this does not know get higher ones. */
export const KINDS = [
  "started",
  "sent",
  "received",
  "lost",
  "timer_set",
  "timer_cancelled",
  "timer_expired",
  "reported",
  "fault",
  "measured",
  "step",
  "limit",
] as const;
export type Kind = (typeof KINDS)[number];
export const kindNumber = Object.fromEntries(KINDS.map((kind, number) => [kind, number])) as Record<Kind, number>;

/**
 * What can stand between a message and its arrival, one after the other. Its node is the one that sent
 * the message, or the gNB of the cell that has the limit.
 */
export const isUnderWay = (kind: number | undefined) =>
  kind === kindNumber.fault || kind === kindNumber.step || kind === kindNumber.limit;

export type Role = "phone" | "gnb" | "timeline" | "function";

/** What the tables say, with all texts as numbers into the lists below. */
export interface Table {
  count: number;
  id: Float64Array;
  /** The row of the cause. */
  cause: Int32Array;
  /** The row of the fault or misbehavior behind this event. */
  label: Int32Array;
  /** Nanoseconds since the start. */
  time: Float64Array;
  node: Int32Array;
  peer: Int32Array;
  kind: Int16Array;
  interface: Int16Array;
  name: Int32Array;
  /** Where the rest of the event is in the file: the start of its line, or its row. */
  place: Float64Array;
  nodes: string[];
  kinds: string[];
  interfaces: string[];
  names: string[];
}

export interface Phone {
  node: number;
  /** How many messages were sent by it and for it. */
  messages: number;
  /** How many faults struck it or a message for it. */
  faults: number;
}

/** A table, and what follows from it. */
export interface Run extends Table {
  /** What each node is. */
  roles: Role[];
  /** What each function is, by its usual name, such as `upf` for a UPF of any name. Means nothing for other nodes. */
  parts: string[];
  /** Nodes that never do anything in the table, because they are not a part of the program. */
  outside: boolean[];
  /** The phones, sorted by name. */
  phones: Phone[];
  /** The nodes that are gNBs, sorted by name. The worker does this, because very many long names take a minute. */
  gnbs: number[];
  /** The node of the phone that an event is about, also inside of the core. */
  phone: Int32Array;
  /** A number into `PROCEDURES`. */
  procedure: Int8Array;
  /**
   * For a message that was sent, the row in which it arrived first, or `OUTSIDE` if it could have
   * arrived after the open part. For what happened to it, the row in which it was sent. If its cause is not in the
   * open part, `OUTSIDE` for a fault, a step or a limit, and `NONE` for an arrival or a loss. Otherwise the same as its cause,
   * but `NONE` for a limit that gave it back, and for what the sender then gets.
   */
  message: Int32Array;
  /** Where the octets and `data` of an event are in the file. The table has those of a message only where it was sent or changed. */
  content: Float64Array;
  /** 1 for messages that arrived and led to nothing. */
  idle: Uint8Array;
  /** Where everybody is, if the scenario says what the radio is like. */
  radio?: Radio;
  /** If there is more of the run after the last row. */
  goesOn: boolean;
  /** The phones whose events are all here, if the others were left out. */
  only?: ReadonlySet<number>;
}

/** Numbers for texts that repeat. */
export class Texts {
  readonly list: string[];
  readonly #numbers: Map<string, number>;
  #length = 0;

  constructor(known: readonly string[] = []) {
    this.list = [...known];
    this.#numbers = new Map(known.map((text, number) => [text, number]));
  }

  number(text: string | null | undefined): number {
    if (text === null || text === undefined) return NONE;
    if (typeof text !== "string") throw new Error("An event has something else where a name should be.");
    const known = this.#numbers.get(text);
    if (known !== undefined) return known;
    if (text.length > LONGEST_NAME) {
      throw new Error(
        `An event has a name with ${text.length.toLocaleString("en")} characters, so it is not from Rusty Core.`,
      );
    }
    this.#length += text.length;
    if (this.#length > MOST_NAMES) throw new Error("The names in the table do not fit into the memory of the page.");
    this.list.push(text);
    this.#numbers.set(text, this.list.length - 1);
    return this.list.length - 1;
  }
}

/** The names of nodes, of which a run has a limited number. */
export class NodeNames extends Texts {
  override number(text: string | null | undefined): number {
    const number = super.number(text);
    if (this.list.length > MOST_NODES) {
      throw new Error(
        `The table has more than ${MOST_NODES.toLocaleString("en")} nodes, which is too much for the page.`,
      );
    }
    return number;
  }
}

/** An event as it is in the table, without `octets` and `data`. */
export interface Row {
  id: number;
  cause?: number | null | undefined;
  label?: number | null | undefined;
  time: number;
  node: string;
  peer?: string | null | undefined;
  kind: string;
  interface?: string | null | undefined;
  name?: string | null | undefined;
  place: number;
}

/** Collects the rows of a table. */
export class TableBuilder {
  count = 0;
  #id = new Float64Array(1 << 16);
  #cause = new Int32Array(1 << 16);
  #label = new Int32Array(1 << 16);
  #time = new Float64Array(1 << 16);
  #node = new Int32Array(1 << 16);
  #peer = new Int32Array(1 << 16);
  #kind = new Int16Array(1 << 16);
  #interface = new Int16Array(1 << 16);
  #name = new Int32Array(1 << 16);
  #place = new Float64Array(1 << 16);
  /** All ids in order, and the row of each. */
  #ids = new Float64Array(1 << 16);
  #rows = new Int32Array(1 << 16);
  #moves = 0;
  readonly #nodes = new NodeNames();
  readonly #kinds = new Texts(KINDS);
  readonly #interfaces = new Texts();
  readonly #names = new Texts();

  add(row: Row): void {
    const at = this.count;
    if (at === this.#id.length) this.#grow();
    // The file can come from a stranger. Everything else relies on causes that lead backwards.
    if (typeof row.id !== "number" || Number.isNaN(row.id)) throw new Error("An event has no number.");
    if (!Number.isSafeInteger(row.id) || row.id < 0) throw new Error(`${row.id} is not the number of an event.`);
    if (!Number.isFinite(row.time)) throw new Error(`Event ${row.id} does not say when it happened.`);
    if (!(row.time >= (at === 0 ? 0 : (this.#time[at - 1] as number)))) {
      throw new Error(`Event ${row.id} is earlier than the one before it.`);
    }
    if (typeof row.node !== "string" || typeof row.kind !== "string") {
      throw new Error(`Event ${row.id} has no node or no kind.`);
    }
    this.#cause[at] = this.#row(row.cause);
    this.#label[at] = this.#row(row.label);
    this.#id[at] = row.id;
    this.#time[at] = row.time;
    this.#node[at] = this.#nodes.number(row.node);
    this.#peer[at] = this.#nodes.number(row.peer);
    this.#kind[at] = this.#kinds.number(row.kind);
    this.#interface[at] = this.#interfaces.number(row.interface);
    this.#name[at] = this.#names.number(row.name);
    this.#place[at] = row.place;
    if (this.#kinds.list.length > 1000 || this.#interfaces.list.length > 1000) {
      throw new Error("The table has more than 1,000 kinds of events or interfaces, so it is not from Rusty Core.");
    }
    if (this.#names.list.length > MOST_OTHERS) {
      throw new Error(
        "The events in the table have more than 100,000 different names, which is too much for the page.",
      );
    }
    this.#remember(row.id, at);
    this.count += 1;
  }

  /** The ids nearly rise. Only a fault can have a higher one than a few of the events after it. */
  #remember(id: number, row: number): void {
    let at = this.count;
    for (; at > 0 && (this.#ids[at - 1] as number) >= id; at--) {
      if (this.#ids[at - 1] === id) throw new Error(`Two events have the number ${id}.`);
      if (this.count - at > 10_000) throw new Error(`Event ${id} is not at its place in the table.`);
      this.#ids[at] = this.#ids[at - 1] as number;
      this.#rows[at] = this.#rows[at - 1] as number;
    }
    this.#ids[at] = id;
    this.#rows[at] = row;
    this.#moves += this.count - at;
    if (this.#moves > MOST_MOVES) throw new Error("Too many events are not at their place in the table.");
  }

  /** The row of an earlier event. */
  #row(id: number | null | undefined): number {
    if (id === null || id === undefined) return NONE;
    if (typeof id !== "number")
      throw new Error("An event has something else where the number of another one should be.");
    let low = 0;
    let high = this.count - 1;
    while (low <= high) {
      const middle = (low + high) >> 1;
      const found = this.#ids[middle] as number;
      if (found === id) return this.#rows[middle] as number;
      if (found < id) low = middle + 1;
      else high = middle - 1;
    }
    return OUTSIDE;
  }

  #grow(): void {
    const twice = <T extends Float64Array | Int32Array | Int16Array>(old: T): T => {
      const larger = new (old.constructor as new (length: number) => T)(old.length * 2);
      larger.set(old);
      return larger;
    };
    this.#id = twice(this.#id);
    this.#cause = twice(this.#cause);
    this.#label = twice(this.#label);
    this.#time = twice(this.#time);
    this.#node = twice(this.#node);
    this.#peer = twice(this.#peer);
    this.#kind = twice(this.#kind);
    this.#interface = twice(this.#interface);
    this.#name = twice(this.#name);
    this.#place = twice(this.#place);
    this.#ids = twice(this.#ids);
    this.#rows = twice(this.#rows);
  }

  finish(): Table {
    const { count } = this;
    return {
      count,
      id: this.#id.slice(0, count),
      cause: this.#cause.slice(0, count),
      label: this.#label.slice(0, count),
      time: this.#time.slice(0, count),
      node: this.#node.slice(0, count),
      peer: this.#peer.slice(0, count),
      kind: this.#kind.slice(0, count),
      interface: this.#interface.slice(0, count),
      name: this.#name.slice(0, count),
      place: this.#place.slice(0, count),
      nodes: this.#nodes.list,
      kinds: this.#kinds.list,
      interfaces: this.#interfaces.list,
      names: this.#names.list,
    };
  }
}
