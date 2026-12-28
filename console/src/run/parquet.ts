import { type FileMetaData, parquetMetadataAsync, parquetRead } from "hyparquet";
import { LIMIT } from "./run.ts";
import { Damage, decompress } from "./snappy.ts";
import { type Content, MOST_TEXT, type Source, TooMuchText } from "./source.ts";

const COLUMNS = ["id", "cause", "label", "time_ns", "node", "peer", "kind", "interface", "name"];
/** How the pages of a file can be compressed for this. Rusty Core writes the second. */
const CODECS = new Set<string | undefined>(["UNCOMPRESSED", "SNAPPY"]);
/** The columns that say what a node is. */
const EARLIER = ["node", "peer", "kind", "interface", "name"];

const decoder = new TextDecoder();

/** Takes text out of a file, up to so many octets of it. */
class Texts {
  #left: number;
  readonly #name: string;

  constructor(name: string, most: number) {
    this.#name = name;
    this.#left = most;
  }

  readonly decode = (octets: Uint8Array): string => {
    this.#left -= octets.length;
    if (this.#left < 0) throw new TooMuchText(this.#name);
    return decoder.decode(octets);
  };
}

/** A file that is not damaged, but that this cannot read. */
class Foreign extends Error {}

/** Reads something of the file. What Hyparquet or the browser say about a damaged one helps nobody. */
async function reading<T>(file: File, read: () => Promise<T>): Promise<T> {
  try {
    return await read();
  } catch (error) {
    if (error instanceof Foreign || error instanceof TooMuchText) throw error;
    const why = error instanceof Damage ? ` (${error.message})` : "";
    throw new Error(`${file.name} is damaged or was cut short${why}.`, { cause: error });
  }
}

export function openParquet(file: File, mostText = MOST_TEXT): Promise<Source> {
  return reading(file, () => open(file, mostText));
}

async function open(file: File, mostText: number): Promise<Source> {
  const buffer = {
    byteLength: file.size,
    slice: (start: number, end?: number) => file.slice(start, end).arrayBuffer(),
  };
  const metadata = await parquetMetadataAsync(buffer);
  const events = Number(metadata.num_rows);
  const columnsOfFile = new Set(metadata.schema.map(({ name }) => name));
  let inGroups = 0;
  for (const { num_rows: some, columns } of metadata.row_groups) {
    if (typeof some !== "bigint") throw new Damage("a part of it does not say how many rows it has");
    // One group is in memory at a time, and a number costs nothing to write.
    if (some < 0) throw new Damage(`a part of it has ${some} rows`);
    if (some > LIMIT) {
      const [has, most] = [some, LIMIT].map((rows) => rows.toLocaleString("en"));
      throw new Foreign(`${file.name} has ${has} rows in one part, and the console reads at most ${most}.`);
    }
    inGroups += Number(some);
    const codec = columns.find(({ meta_data }) => !CODECS.has(meta_data?.codec))?.meta_data?.codec;
    if (codec) throw new Foreign(`${file.name} is compressed with ${codec}, and the console only reads Snappy.`);
  }
  if (events !== inGroups) throw new Damage(`it says that it has ${events} rows, and its parts have ${inGroups}`);
  const rowsOf = async (
    columns: string[],
    rowStart: number,
    rowEnd: number,
    texts = new Texts(file.name, mostText),
  ): Promise<unknown[][]> => {
    const missing = columns.find((name) => !columnsOfFile.has(name));
    if (missing) throw new Foreign(`${file.name} has no column "${missing}".`);
    let found: unknown[][] = [];
    await parquetRead({
      file: buffer,
      metadata,
      columns,
      rowStart,
      rowEnd,
      // Without these, hyparquet takes octets for text and rounds the numbers in `data`.
      utf8: false,
      parsers: { stringFromBytes: texts.decode, jsonFromBytes: texts.decode },
      compressors: { SNAPPY: decompress },
      onComplete: (complete) => {
        found = complete;
      },
    });
    // A column with fewer values than rows leaves the last ones open.
    if (found.length !== rowEnd - rowStart || found.at(-1)?.includes(undefined)) throw new Damage("rows are missing");
    return found;
  };
  const rows = (...what: Parameters<typeof rowsOf>) => reading(file, () => rowsOf(...what));
  /** One column of some rows, reading no more groups than it has to. */
  const column = async (name: string, places: number[]): Promise<unknown[]> => {
    const found: unknown[] = [];
    const texts = new Texts(file.name, mostText);
    let start = 0;
    let next = 0;
    for (const group of metadata.row_groups) {
      const end = start + Number(group.num_rows);
      let last = next;
      while (last < places.length && (places[last] as number) < end) last++;
      if (last > next) {
        const first = places[next] as number;
        const some = await rows([name], first, (places[last - 1] as number) + 1, texts);
        for (; next < last; next++) found.push(some[(places[next] as number) - first]?.[0]);
      }
      start = end;
    }
    return found;
  };
  const last = events > 0 ? await rowsOf(["time_ns"], events - 1, events) : [];
  const schema = metadata.key_value_metadata?.find(({ key }) => key === "rusty_core.schema")?.value;
  return {
    format: "Parquet",
    ...(schema !== undefined && { schema: Number(schema) }),
    events,
    isExact: true,
    end: Number(last[0]?.[0] ?? 0),
    async read(span, take, progress) {
      let start = 0;
      for (const group of metadata.row_groups) {
        const end = start + Number(group.num_rows);
        const times = timesOf(group);
        if (times && times.from > span.to) break;
        let place = start;
        if (times && times.to < span.from) {
          for (const [node, peer, kind, on, name] of await rows(EARLIER, start, end)) {
            take.before({ ...texts(node, peer, kind, on, name), place: place++ });
          }
        } else {
          for (const [id, cause, label, time, node, peer, kind, on, name] of await rows(COLUMNS, start, end)) {
            const row = {
              id: Number(id),
              cause: number(cause),
              label: number(label),
              time: Number(time),
              ...texts(node, peer, kind, on, name),
              place: place++,
            };
            if (row.time > span.to) return { isCutShort: false };
            if (row.time < span.from) take.before(row);
            else if (!take.add(row)) return { isCutShort: false };
          }
        }
        start = end;
        progress(end / events);
      }
      return { isCutShort: false };
    },
    async data(places) {
      return (await column("data", places)).map((value) => (typeof value === "string" ? value : undefined));
    },
    async octets(places) {
      // Each value can be a view into a whole page of the file, which must not stay in memory for it.
      return (await column("octets", places)).map((value) => (value instanceof Uint8Array ? value.slice() : undefined));
    },
    async content(place) {
      const columns = ["id", "cause", "label", "timer", "expires_ns", "octets", "data"];
      const [row] = await rows(columns, place, place + 1);
      if (!row) throw new Error("This event is not in the file any more.");
      return contentOf(row);
    },
  };
}

function texts(node: unknown, peer: unknown, kind: unknown, on: unknown, name: unknown) {
  return {
    node: node as string,
    peer: peer as string | null,
    kind: kind as string,
    interface: on as string | null,
    name: name as string | null,
  };
}

function number(value: unknown): number | null {
  return value === null || value === undefined ? null : Number(value);
}

/** From when to when a group of rows is, if the file says so. */
function timesOf(group: FileMetaData["row_groups"][number]): { from: number; to: number } | undefined {
  const about = group.columns.find((column) => column.meta_data?.path_in_schema[0] === "time_ns")?.meta_data
    ?.statistics;
  const from = about?.min_value ?? about?.min;
  const to = about?.max_value ?? about?.max;
  return typeof from === "bigint" && typeof to === "bigint" ? { from: Number(from), to: Number(to) } : undefined;
}

function contentOf([id, cause, label, timer, expires, octets, data]: unknown[]): Content {
  const text = (key: string, value: unknown) =>
    value === null || value === undefined ? {} : { [key]: unsigned(value) };
  return {
    id: unsigned(id),
    ...text("cause", cause),
    ...text("label", label),
    ...text("timer", timer),
    ...text("expires", expires),
    ...(octets instanceof Uint8Array && { octets }),
    ...(typeof data === "string" && { data }),
  };
}

function unsigned(value: unknown): string {
  return typeof value === "bigint" ? BigInt.asUintN(64, value).toString() : String(value);
}
