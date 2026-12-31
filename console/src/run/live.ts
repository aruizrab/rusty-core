// The events of a run that goes on, in the memory of the worker, in place of a table file. One object
// for each event would take several times as much memory (ADR 19), so they are packed.
import { fromBinary } from "@bufbuild/protobuf";
import { type Event, StreamEventsResponseSchema } from "../generated/rusty_core/control/v1alpha1/control_pb.js";
import { type Row, Texts } from "./run.ts";
import type { Content, Source, Span, Take } from "./source.ts";

/** What came with an answer of the core. */
export interface Appended {
  /** How many events there were in the run until now, those that were dropped too. */
  cursor: number;
  dropped: number;
}

/** So many events share their arrays. Those that are full are never copied when more come. */
const BLOCK = 1 << 14;

const NUMBERS = ["id", "timeNs", "cause", "label", "timer", "expiresNs"] as const;
const TEXTS = ["node", "kind", "peer", "interface", "name"] as const;
const PIECES = ["octets", "data"] as const;

const encoder = new TextEncoder();
// Without this, it would leave out a mark at the start that says how a text is encoded.
const decoder = new TextDecoder("utf-8", { ignoreBOM: true });

/** Some events, one after the other. What an event has several of is side by side. */
class Block {
  count = 0;
  readonly #numbers = new BigUint64Array(BLOCK * NUMBERS.length);
  /** Which of its numbers and pieces an event has, as bits. */
  readonly #has = new Uint8Array(BLOCK);
  readonly #texts = new Int32Array(BLOCK * TEXTS.length);
  /** Where each piece ends in `#octets`. It starts where the one before it ends. */
  readonly #ends = new Uint32Array(BLOCK * PIECES.length);
  #octets = new Uint8Array(1 << 16);
  #length = 0;

  add(event: Event, texts: Texts): void {
    const at = this.count;
    let has = 0;
    for (const [nth, key] of NUMBERS.entries()) {
      const value = event[key];
      if (value === undefined) continue;
      this.#numbers[at * NUMBERS.length + nth] = value;
      has |= 1 << nth;
    }
    for (const [nth, key] of TEXTS.entries()) this.#texts[at * TEXTS.length + nth] = texts.number(event[key]);
    for (const [nth, key] of PIECES.entries()) {
      const value = event[key];
      if (value !== undefined) {
        this.#write(typeof value === "string" ? encoder.encode(value) : value);
        has |= 1 << (NUMBERS.length + nth);
      }
      this.#ends[at * PIECES.length + nth] = this.#length;
    }
    this.#has[at] = has;
    this.count += 1;
    // It stays as it is from now on.
    if (this.count === BLOCK) this.#octets = this.#octets.slice(0, this.#length);
  }

  #write(octets: Uint8Array): void {
    const length = this.#length + octets.length;
    if (length > this.#octets.length) {
      const larger = new Uint8Array(Math.max(length, this.#octets.length * 2));
      larger.set(this.#octets);
      this.#octets = larger;
    }
    this.#octets.set(octets, this.#length);
    this.#length = length;
  }

  /** Forgets all but the first events. */
  cut(count: number): void {
    this.count = count;
    this.#length = count === 0 ? 0 : (this.#ends[count * PIECES.length - 1] as number);
  }

  number(at: number, key: (typeof NUMBERS)[number]): bigint | undefined {
    const nth = NUMBERS.indexOf(key);
    return (this.#has[at] as number) & (1 << nth) ? this.#numbers[at * NUMBERS.length + nth] : undefined;
  }

  text(at: number, key: (typeof TEXTS)[number], texts: Texts): string | undefined {
    return texts.list[this.#texts[at * TEXTS.length + TEXTS.indexOf(key)] as number];
  }

  piece(at: number, key: (typeof PIECES)[number]): Uint8Array | undefined {
    const nth = PIECES.indexOf(key);
    if (!((this.#has[at] as number) & (1 << (NUMBERS.length + nth)))) return undefined;
    const place = at * PIECES.length + nth;
    return this.#octets.slice(place === 0 ? 0 : this.#ends[place - 1], this.#ends[place]);
  }
}

export class LiveSource implements Source {
  readonly format = "Live";
  readonly isExact = true;
  /** If more events can come. */
  goesOn = true;
  events = 0;
  end = 0;
  readonly #blocks: Block[] = [];
  /** The names in all blocks. */
  readonly #texts = new Texts();

  /** Takes the octets of a `StreamEventsResponse`. */
  append(answer: Uint8Array): Appended {
    const { events, cursor, dropped } = fromBinary(StreamEventsResponseSchema, answer);
    for (const event of events) {
      if (this.events % BLOCK === 0) this.#blocks.push(new Block());
      (this.#blocks.at(-1) as Block).add(event, this.#texts);
      this.events += 1;
      this.end = Number(event.timeNs);
    }
    return { cursor: Number(cursor), dropped: Number(dropped) };
  }

  /** Forgets all but the first events, because the run goes on in another way from there. */
  cut(events: number): void {
    if (events >= this.events) return;
    this.#blocks.length = Math.ceil(events / BLOCK);
    this.#blocks.at(-1)?.cut(events - (this.#blocks.length - 1) * BLOCK);
    this.events = events;
    this.end = events === 0 ? 0 : this.#row(events - 1).time;
    this.goesOn = true;
  }

  async read(span: Span, take: Take, progress: (share: number) => void): Promise<{ isCutShort: boolean }> {
    for (let place = 0; place < this.events; place++) {
      const row = this.#row(place);
      if (row.time > span.to) break;
      if (row.time < span.from) take.before(row);
      else if (!take.add(row)) break;
    }
    progress(1);
    return { isCutShort: false };
  }

  async content(place: number): Promise<Content> {
    const [block, at] = this.#find(place);
    const text = (key: string, value: bigint | undefined) => (value === undefined ? {} : { [key]: String(value) });
    const octets = block.piece(at, "octets");
    const data = this.#data(place);
    return {
      id: String(block.number(at, "id")),
      ...text("cause", block.number(at, "cause")),
      ...text("label", block.number(at, "label")),
      ...text("timer", block.number(at, "timer")),
      ...text("expires", block.number(at, "expiresNs")),
      ...(octets && { octets }),
      ...(data !== undefined && { data }),
    };
  }

  async data(places: number[]): Promise<(string | undefined)[]> {
    return places.map((place) => this.#data(place));
  }

  async octets(places: number[]): Promise<(Uint8Array | undefined)[]> {
    return places.map((place) => {
      const [block, at] = this.#find(place);
      return block.piece(at, "octets");
    });
  }

  #data(place: number): string | undefined {
    const [block, at] = this.#find(place);
    const data = block.piece(at, "data");
    return data && decoder.decode(data);
  }

  #row(place: number): Row {
    const [block, at] = this.#find(place);
    const number = (key: (typeof NUMBERS)[number]) => {
      const value = block.number(at, key);
      return value === undefined ? undefined : Number(value);
    };
    const text = (key: (typeof TEXTS)[number]) => block.text(at, key, this.#texts);
    return {
      id: number("id") as number,
      cause: number("cause"),
      label: number("label"),
      time: number("timeNs") as number,
      node: text("node") as string,
      peer: text("peer"),
      kind: text("kind") as string,
      interface: text("interface"),
      name: text("name"),
      place,
    };
  }

  #find(place: number): [block: Block, at: number] {
    const block = this.#blocks[Math.floor(place / BLOCK)];
    if (!block || place >= this.events) throw new Error("There is no such event.");
    return [block, place % BLOCK];
  }
}
