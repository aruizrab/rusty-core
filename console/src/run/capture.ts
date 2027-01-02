// Messages of a run as a file that Wireshark opens, in the format pcapng (draft-ietf-opsawg-pcapng-06).
import { NONE, type Run } from "./run.ts";
import type { Source } from "./source.ts";

/** Some messages of a run, with only what a file about them needs. */
export interface Messages {
  /** Where their octets are. These have to rise. */
  places: number[];
  /** Nanoseconds since the start. */
  times: number[];
  /** The numbers of the events. */
  ids: number[];
  /** Numbers into `nodes`. */
  from: number[];
  to: number[];
  interfaces: string[];
  nodes: string[];
}

export interface Capture {
  file: Blob;
  /** How many messages are in it. Those without octets are not. */
  messages: number;
}

/** What Wireshark calls the protocol of an interface. The others have none that it could read. */
const PROTOCOLS = new Map([
  ["n1", "nas-5gs"],
  ["n2", "ngap"],
  ["n3", "gtp"],
  ["n4", "pfcp"],
  ["n6", "ip"],
  ["n9", "gtp"],
  ["radio", "ip"],
  ["xn", "xnap"],
]);

/** If messages on this interface can be in a capture file. */
export function canCapture(name: string | undefined): boolean {
  return name !== undefined && PROTOCOLS.has(name);
}

/** What the worker needs to write these messages into a file. */
export function messagesOf(run: Run, rows: Int32Array): Messages {
  const some = Array.from(rows).filter((row) => canCapture(run.interfaces[run.interface[row] as number]));
  const numbers = new Map<number, number>();
  const nodes: string[] = [];
  const numberOf = (node: number) => {
    const known = numbers.get(node);
    if (known !== undefined) return known;
    numbers.set(node, nodes.length);
    nodes.push(run.nodes[node] ?? "nobody");
    return nodes.length - 1;
  };
  const ends = some.map((row) => endsOfMessage(run, row).map(numberOf) as [number, number]);
  return {
    places: some.map((row) => run.place[row] as number),
    times: some.map((row) => run.time[row] as number),
    ids: some.map((row) => run.id[row] as number),
    from: ends.map(([from]) => from),
    to: ends.map(([, to]) => to),
    interfaces: some.map((row) => run.interfaces[run.interface[row] as number] as string),
    nodes,
  };
}

/** Who sent the message of a row, and to whom. What arrives has its receiver first in the table. */
export function endsOfMessage(run: Run, row: number): [from: number, to: number] {
  const node = run.node[row] as number;
  const peer = run.peer[row] ?? NONE;
  return run.kinds[run.kind[row] as number] === "sent" ? [node, peer] : [peer, node];
}

/** Wireshark refuses a file with a longer packet. It says itself that the rest of this one is missing. */
const LONGEST_PACKET = 262_144;

/** So many messages are read at once, so that the memory never holds all of them twice. */
const AT_ONCE = 20_000;

/** Four gigabytes, because a small recording can say the same long message a million times. */
const LARGEST = 2 ** 32;

export async function capture(
  source: Pick<Source, "octets">,
  messages: Messages,
  progress: (share: number) => void = () => {},
  largest = LARGEST,
): Promise<Capture> {
  const { places, times, ids, from, to, interfaces, nodes } = messages;
  const parts: Blob[] = [new Blob([...start(), ...nodes.map(nameBlock)])];
  let written = 0;
  let size = 0;
  for (let first = 0; first < places.length; first += AT_ONCE) {
    const found = await source.octets(places.slice(first, first + AT_ONCE));
    const blocks: Uint8Array<ArrayBuffer>[] = [];
    for (const [nth, octets] of found.entries()) {
      if (!octets || octets.length === 0) continue;
      const at = first + nth;
      const protocol = protocolOf(interfaces[at] as string, octets);
      const ends = [from[at] as number, to[at] as number] as const;
      blocks.push(packet(times[at] as number, ids[at] as number, headerOf(protocol, ends), octets));
    }
    written += blocks.length;
    // The browser can keep a blob on the disk.
    const part = new Blob(blocks);
    size += part.size;
    if (size > largest) throw new Error("These messages need more than 4 GB. Open a shorter part of the run.");
    parts.push(part);
    progress(Math.min((first + AT_ONCE) / places.length, 1));
  }
  return { file: new Blob(parts, { type: "application/x-pcapng" }), messages: written };
}

function protocolOf(on: string, octets: Uint8Array): string {
  // Between gNBs there are also packets in tunnels. These begin with their version, 1, and a bit that is always
  // set (TS 29.281 §5.1), and an XnAP message with the number of one of three choices (TS 38.423 §9.3.3).
  if (on === "xn" && ((octets[0] as number) & 0xf0) === 0x30) return "gtp";
  return PROTOCOLS.get(on) as string;
}

/** Bytes that grow. Numbers in blocks have their low byte first. */
class Bytes {
  readonly #list: number[] = [];

  number(value: number, size: 2 | 4): this {
    for (let at = 0; at < size; at++) this.#list.push((value >>> (8 * at)) & 0xff);
    return this;
  }

  add(octets: Iterable<number>): this {
    for (const octet of octets) this.#list.push(octet);
    return this;
  }

  pad(): this {
    while (this.#list.length % 4 !== 0) this.#list.push(0);
    return this;
  }

  /** An option or a name: a code, a length and a value. */
  entry(code: number, value: Iterable<number>): this {
    const octets = [...value];
    return this.number(code, 2).number(octets.length, 2).add(octets).pad();
  }

  block(kind: number): Uint8Array<ArrayBuffer> {
    const length = this.#list.length + 12;
    return Uint8Array.from([
      ...new Bytes().number(kind, 4).number(length, 4).#list,
      ...this.#list,
      ...new Bytes().number(length, 4).#list,
    ]);
  }
}

const text = (value: string) => new TextEncoder().encode(value);

/** What a file begins with: a section, and the one interface that all packets are from. */
function start(): Uint8Array<ArrayBuffer>[] {
  const section = new Bytes()
    .number(0x1a2b3c4d, 4)
    .number(1, 2)
    .number(0, 2)
    // The length is not known.
    .add(new Array(8).fill(0xff))
    .entry(4, text("rusty-core console"))
    .entry(0, []);
  // The link type is 252: each packet says which protocol it is, as in files that Wireshark exports.
  const from = new Bytes()
    .number(252, 2)
    .number(0, 2)
    .number(0, 4)
    .entry(2, text("console"))
    // Times are in nanoseconds.
    .entry(9, [9])
    .entry(0, []);
  return [section.block(0x0a0d0d0a), from.block(1)];
}

/** The table has no addresses, so each node gets one that is only for documents (RFC 3849), and its name. */
function addressOf(node: number): number[] {
  return [0x20, 0x01, 0x0d, 0xb8, ...new Array(8).fill(0), ...[24, 16, 8, 0].map((by) => ((node + 1) >>> by) & 0xff)];
}

function nameBlock(name: string, node: number): Uint8Array<ArrayBuffer> {
  return new Bytes()
    .entry(2, [...addressOf(node), ...text(name), 0])
    .entry(0, [])
    .block(4);
}

/** The header that tells Wireshark how to read a message, with the tags of its wsutil/exported_pdu_tlvs.h. */
function headerOf(protocol: string, [from, to]: readonly [number, number]): number[] {
  const name = [...text(protocol)];
  while (name.length % 4 !== 0) name.push(0);
  const tag = (code: number, value: number[]) => [
    code >> 8,
    code & 0xff,
    value.length >> 8,
    value.length & 0xff,
    ...value,
  ];
  return [...tag(12, name), ...tag(22, addressOf(from)), ...tag(23, addressOf(to)), ...tag(0, [])];
}

function packet(time: number, id: number, header: number[], octets: Uint8Array): Uint8Array<ArrayBuffer> {
  const kept = octets.subarray(0, LONGEST_PACKET - header.length);
  const [high, low] = halves(time);
  const [highId, lowId] = halves(id);
  return new Bytes()
    .number(0, 4)
    .number(high, 4)
    .number(low, 4)
    .number(header.length + kept.length, 4)
    .number(header.length + octets.length, 4)
    .add(header)
    .add(kept)
    .pad()
    .entry(5, new Uint8Array(new Uint32Array([lowId, highId]).buffer))
    .entry(0, [])
    .block(6);
}

function halves(value: number): [high: number, low: number] {
  return [Math.floor(value / 2 ** 32), (value % 2 ** 32) >>> 0];
}
