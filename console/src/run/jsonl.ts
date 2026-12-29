import { members, parsed } from "./json.ts";
import type { Row } from "./run.ts";
import { type Content, MOST_TEXT, type Source, TooMuchText } from "./source.ts";

const NEW_LINE = 10;
const CHUNK = 1 << 22;
/** No event is longer than this. Without a limit, a file without line ends would fill the memory. */
const LONGEST = 1 << 26;
/** So many lines at the end are tried for the time of the last event. Only the very last one can be cut short. */
const MOST_TRIED = 1000;

const decoder = new TextDecoder();

export async function openJsonl(file: File, mostText = MOST_TEXT): Promise<Source> {
  const end = await lastTime(file);
  const { events, isExact } = await estimate(file);
  const each = async <T>(places: number[], read: (line: string) => T): Promise<T[]> => {
    const found: T[] = [];
    let start = 0;
    let bytes = new Uint8Array(0);
    for (const place of places) {
      let end = place < start + bytes.length ? bytes.indexOf(NEW_LINE, place - start) : -1;
      if (end < 0) {
        start = place;
        bytes = new Uint8Array(await file.slice(place, place + CHUNK).arrayBuffer());
        end = bytes.indexOf(NEW_LINE);
      }
      const line = end < 0 ? await lineAt(file, place) : decoder.decode(bytes.subarray(place - start, end));
      found.push(read(line));
    }
    return found;
  };
  return {
    format: "JSONL",
    events,
    isExact,
    end,
    async read(span, take, progress) {
      let line = 0;
      for await (const { start, text, isLast } of lines(file, progress)) {
        line += 1;
        const row = parse(text, start);
        if (typeof row === "string") {
          // A recording that was cut short ends within a line.
          if (isLast) return { isCutShort: true };
          throw new Error(`Line ${line.toLocaleString("en")} of ${file.name} is not an event: ${row}`);
        }
        if (row.time > span.to) break;
        if (row.time < span.from) take.before(row);
        else if (!take.add(row)) break;
      }
      return { isCutShort: false };
    },
    async content(place) {
      return contentOf(await lineAt(file, place));
    },
    data: (places) => {
      let octets = 0;
      return each(places, (line) => {
        octets += line.length;
        if (octets > mostText) throw new TooMuchText(file.name);
        return members(line).get("data");
      });
    },
    octets: (places) => each(places, (line) => octetsIn(members(line))),
  };
}

function parse(text: string, place: number): Row | string {
  try {
    const event = parsed(text);
    if (typeof event !== "object" || event === null || !("id" in event)) return "it has no id.";
    const { id, cause, label, time_ns: time, node, peer, kind, interface: on, name } = event;
    return { id, cause, label, time, node, peer, kind, interface: on, name, place };
  } catch (error) {
    return error instanceof Error ? error.message : String(error);
  }
}

async function* lines(file: File, progress: (share: number) => void) {
  let rest = new Uint8Array(0);
  let start = 0;
  for (let at = 0; at < file.size; at += CHUNK) {
    const chunk = new Uint8Array(await file.slice(at, at + CHUNK).arrayBuffer());
    let bytes = chunk;
    if (rest.length > 0) {
      bytes = new Uint8Array(rest.length + chunk.length);
      bytes.set(rest);
      bytes.set(chunk, rest.length);
    }
    let from = 0;
    for (let to = bytes.indexOf(NEW_LINE); to >= 0; to = bytes.indexOf(NEW_LINE, from)) {
      if (to > from) yield { start: start + from, text: decoder.decode(bytes.subarray(from, to)), isLast: false };
      from = to + 1;
    }
    rest = bytes.slice(from);
    start += from;
    if (rest.length > LONGEST) throw new Error(`${file.name} has a line that is too long for an event.`);
    progress(Math.min((at + CHUNK) / file.size, 1));
  }
  if (rest.length > 0) yield { start, text: decoder.decode(rest), isLast: true };
}

async function lineAt(file: File, place: number): Promise<string> {
  for (let size = 1 << 14; ; size *= 4) {
    const bytes = new Uint8Array(await file.slice(place, place + size).arrayBuffer());
    const end = bytes.indexOf(NEW_LINE);
    if (end >= 0 || bytes.length < size) return decoder.decode(end >= 0 ? bytes.subarray(0, end) : bytes);
  }
}

/** The time of the last event that is complete. */
async function lastTime(file: File): Promise<number> {
  for (let size = 1 << 16; ; size *= 4) {
    const from = Math.max(file.size - size, 0);
    const text = decoder.decode(await file.slice(from).arrayBuffer());
    let tried = 0;
    // One by one, because a file can be nothing but line ends. What is only the end of a line is no JSON.
    for (let to = text.length; to >= 0 && tried < MOST_TRIED; ) {
      const before = to === 0 ? -1 : text.lastIndexOf("\n", to - 1);
      if (to - before > 1) {
        tried += 1;
        const row = parse(text.slice(before + 1, to), 0);
        if (typeof row !== "string" && Number.isFinite(row.time)) return row.time;
      }
      to = before;
    }
    if (tried === MOST_TRIED) return 0;
    if (from === 0 || size > LONGEST) return 0;
  }
}

/** Counts the lines of a small file, and of a large one those in a few places. */
async function estimate(file: File): Promise<{ events: number; isExact: boolean }> {
  const places = 16;
  const isExact = file.size <= places * CHUNK;
  let events = 0;
  let octets = 0;
  for (let place = 0; place < places; place++) {
    const from = isExact ? place * CHUNK : Math.floor(((file.size - CHUNK) / (places - 1)) * place);
    const bytes = new Uint8Array(await file.slice(from, from + CHUNK).arrayBuffer());
    for (let at = bytes.indexOf(NEW_LINE); at >= 0; at = bytes.indexOf(NEW_LINE, at + 1)) events += 1;
    octets += bytes.length;
  }
  return { events: isExact || octets === 0 ? events : Math.round((events / octets) * file.size), isExact };
}

function contentOf(line: string): Content {
  const found = members(line);
  const octets = octetsIn(found);
  const optional = (key: "cause" | "label" | "timer" | "data", value = found.get(key)) =>
    value === undefined ? {} : { [key]: value };
  const expires = found.get("expires_ns");
  return {
    id: found.get("id") ?? "",
    ...optional("cause"),
    ...optional("label"),
    ...optional("timer"),
    ...optional("data"),
    ...(expires !== undefined && { expires }),
    ...(octets && { octets }),
  };
}

function octetsIn(found: Map<string, string>): Uint8Array | undefined {
  const octets: unknown = JSON.parse(found.get("octets") ?? "null");
  if (typeof octets !== "string") return undefined;
  if (octets.length % 2 !== 0 || /[^0-9a-f]/i.test(octets))
    throw new Error(`The octets of event ${found.get("id")} are not hexadecimal.`);
  return fromHex(octets);
}

function fromHex(text: string): Uint8Array {
  return Uint8Array.from({ length: text.length / 2 }, (_, at) => Number.parseInt(text.slice(at * 2, at * 2 + 2), 16));
}
