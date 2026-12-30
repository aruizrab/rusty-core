// Reads the columns of a Parquet file, as far as a table of events needs it: columns that are not nested,
// with whole numbers, text or octets. The format is on https://parquet.apache.org/docs/file-format/.
//
// The file can come from a stranger, so nothing here takes memory because the file says that it is needed:
// - What the end of the file lists has a limit for its octets and one for its entries.
// - A column has no more values than its group has rows, and a dictionary no more than any group can have.
// - A page has a limit, and each text or message counts against one before it is made.
import { Octets } from "./octets.ts";
import { LIMIT } from "./run.ts";
import { Damage, decompress } from "./snappy.ts";
import { MOST_TEXT, TooMuchText } from "./source.ts";
import { readStruct } from "./thrift.ts";

/** Rusty Core needs 1,500 octets for each 20,000 rows. */
const LARGEST_INDEX = 1 << 26;
/** Everything that it lists. Rusty Core needs 27 for each 32,768 rows, and an entry can have one octet in the file. */
export const MOST_ENTRIES = 2_000_000;
/** What is read at once if less is needed. */
const BLOCK = 1 << 20;
const MAGIC = "PAR1";
const COMPRESSIONS = ["no compression", "SNAPPY", "GZIP", "LZO", "BROTLI", "LZ4", "ZSTD", "LZ4_RAW"];
const [PLAIN, PLAIN_DICTIONARY, DELTA_BINARY_PACKED, DELTA_LENGTH_BYTE_ARRAY, RLE_DICTIONARY] = [0, 2, 5, 6, 8];
const [DATA_PAGE, INDEX_PAGE, DICTIONARY_PAGE, DATA_PAGE_V2] = [0, 1, 2, 3];
const [INT32, INT64, BYTE_ARRAY] = [1, 2, 6];
const [REQUIRED, OPTIONAL] = [0, 1];

/** A file that is not damaged, but that this cannot read. */
export class Foreign extends Error {}

/** Where the pages of one column are in the file. */
interface Chunk {
  start: number;
  size: number;
  isCompressed: boolean;
  /** The smallest and the largest number, if the file says so. */
  least?: number;
  most?: number;
}

export interface Group {
  rows: number;
  chunks: Map<string, Chunk>;
}

export interface Index {
  rows: number;
  groups: Group[];
  columns: Map<string, { type: number; repetition: number }>;
  /** What the writer says about the whole file. */
  notes: Map<string, string>;
  part: Part;
}

/** Reads what the end of the file says about it. */
export async function readIndex(file: File): Promise<Index> {
  const part = blocksOf(file);
  const end = new Octets(await part(file.size - 8, 8));
  const size = end.int();
  if (new TextDecoder().decode(end.take(4)) !== MAGIC) throw new Damage("it does not end like a Parquet file");
  const tooMany = new Foreign(`${file.name} has too many parts for the console.`);
  if (size > LARGEST_INDEX) throw tooMany;
  let entries = 0;
  const count = () => {
    entries += 1;
    if (entries > MOST_ENTRIES) throw tooMany;
  };
  const index: Index = { rows: 0, groups: [], columns: new Map(), notes: new Map(), part };
  readStruct(new Octets(await part(file.size - 8 - size, size)), (id, field) => {
    if (id === 2) {
      field.list((element) => {
        count();
        let [name, type, repetition] = ["", -1, -1];
        element.struct((id, field) => {
          if (id === 1) type = field.number();
          else if (id === 3) repetition = field.number();
          else if (id === 4) name = field.text();
        });
        // The first one stands for the table, and has no type.
        if (type >= 0) index.columns.set(name, { type, repetition });
      });
    } else if (id === 3) index.rows = field.number();
    else if (id === 4) {
      field.list((element) => {
        count();
        const group: Group = { rows: Number.NaN, chunks: new Map() };
        element.struct((id, field) => {
          if (id === 1)
            field.list((chunk) => chunk.struct((id, field) => id === 3 && readChunk(file, field, group.chunks, count)));
          else if (id === 3) group.rows = field.number();
        });
        if (Number.isNaN(group.rows)) throw new Damage("a part of it does not say how many rows it has");
        index.groups.push(group);
      });
    } else if (id === 5) {
      field.list((note) => {
        count();
        let [key, value] = ["", ""];
        note.struct((id, field) => {
          if (id === 1) key = field.text();
          else if (id === 2) value = field.text();
        });
        index.notes.set(key, value);
      });
    }
  });
  return index;
}

type StructField = Parameters<Parameters<typeof readStruct>[1]>[1];

function readChunk(file: File, about: StructField, chunks: Group["chunks"], count: () => void): void {
  count();
  const path: string[] = [];
  let [compression, size, values, dictionary] = [0, 0, 0, 0];
  let least: number | undefined;
  let most: number | undefined;
  about.struct((id, field) => {
    if (id === 3) {
      field.list((name) => {
        count();
        path.push(name.text());
      });
    } else if (id === 4) compression = field.number();
    else if (id === 7) size = field.number();
    else if (id === 9) values = field.number();
    else if (id === 11) dictionary = field.number();
    else if (id === 12) {
      field.struct((id, field) => {
        if (id < 1 || id === 3 || id === 4 || id > 6) return;
        const octets = field.octets();
        if (octets.length !== 8) return;
        // The first two are from before Parquet said how to compare, and the others are more exact.
        if (id === 1 || id === 5) most = Number(new Octets(octets).long());
        else least = Number(new Octets(octets).long());
      });
    }
  });
  if (compression !== 0 && compression !== 1) {
    const name = COMPRESSIONS[compression] ?? `method ${compression}`;
    throw new Foreign(`${file.name} is compressed with ${name}, and the console only reads Snappy.`);
  }
  const range = least !== undefined && most !== undefined && { least, most };
  chunks.set(path.join("."), { start: dictionary || values, size, isCompressed: compression === 1, ...range });
}

type Part = (start: number, size: number) => Promise<Uint8Array>;

/** Reads parts of a file, and keeps what is around the last one, because small parts next to each other are slow. */
function blocksOf(file: File): Part {
  let [first, block] = [0, new Uint8Array(0)];
  return async (start, size) => {
    if (!(start >= 0 && size >= 0 && start + size <= file.size)) throw new Damage("a part of it is not there");
    if (size > BLOCK) return new Uint8Array(await file.slice(start, start + size).arrayBuffer());
    if (start < first || start + size > first + block.length) {
      // The columns of a group are not read in the order that they have in the file.
      const from = start - (start % BLOCK);
      const octets = new Uint8Array(await file.slice(from, from + 2 * BLOCK).arrayBuffer());
      [first, block] = [from, octets];
      return octets.subarray(start - from, start - from + size);
    }
    return block.subarray(start - first, start - first + size);
  };
}

/** Counts the text and the messages that one reading takes out of a file. */
export class Budget {
  #left: number;
  readonly #file: string;
  /** Of a text longer than half a gigabyte, Chromium makes an empty one, without an error. */
  readonly longest: number;

  constructor(file: string, most = MOST_TEXT) {
    this.longest = most / 2;
    this.#file = file;
    this.#left = most;
  }

  spend(octets: number): void {
    this.#left -= octets;
    if (this.#left < 0) throw new TooMuchText(this.#file);
  }
}

/** What each kind of column holds. */
export interface Kinds {
  /** Rounded, as numbers in JavaScript are. */
  number: number;
  /** The same with all its digits, which takes longer. */
  exact: bigint;
  text: string;
  octets: Uint8Array;
}

/** Rows from `from` up to but not including `to`. */
export interface Rows {
  from: number;
  to: number;
}

const decoder = new TextDecoder();

/** The values of a column in some rows of a group. */
export async function readColumn<K extends keyof Kinds>(
  file: File,
  { columns, part }: Index,
  group: Group,
  name: string,
  kind: K,
  { from, to }: Rows,
  budget: Budget,
): Promise<(Kinds[K] | null)[]> {
  const column = columns.get(name);
  if (!column) throw new Foreign(`${file.name} has no column "${name}".`);
  const isNumber = kind === "number" || kind === "exact";
  const isShort = column.type === INT32;
  const isRight = isNumber ? isShort || column.type === INT64 : column.type === BYTE_ARRAY;
  if (!isRight || column.repetition > OPTIONAL) {
    throw new Foreign(
      `${file.name} has something else than ${isNumber ? "whole numbers" : kind} in its column "${name}".`,
    );
  }
  const chunk = group.chunks.get(name);
  if (!chunk) throw new Damage("a part of it lacks a column");

  const make = (octets: Uint8Array): unknown => {
    budget.spend(octets.length);
    if (kind === "text" && octets.length > budget.longest) throw new Damage("a text in it is too long");
    // A copy, because a small message would keep the whole page in memory.
    return kind === "text" ? decoder.decode(octets) : octets.slice();
  };
  const number = (low: number, high: number) =>
    kind === "exact" ? (BigInt(high) << 32n) + BigInt(low) : high * 2 ** 32 + low;
  /** Values one after the other, as they are without any encoding. */
  const plain = (octets: Octets) => (isWanted: boolean) => {
    if (isNumber) return number(octets.int(), isShort ? 0 : octets.int());
    const value = octets.take(octets.int());
    return isWanted ? make(value) : undefined;
  };
  const found: unknown[] = [];
  const pages = new Octets(await part(chunk.start, chunk.size));
  let dictionary: unknown[] | undefined;
  let row = 0;
  while (row < to) {
    if (pages.left === 0) throw new Damage("rows are missing");
    const page = readPageHeader(pages);
    const body = pages.take(page.size);
    if (page.type === INDEX_PAGE) continue;
    if (page.type === DICTIONARY_PAGE) {
      if (dictionary) throw new Damage("a column has two dictionaries");
      // Some writers put in words that no row of this part uses, so there can be more than rows.
      if (page.values > LIMIT) throw new Damage("a dictionary of it has too many values");
      const next = plain(new Octets(chunk.isCompressed ? decompress(body, page.unpacked) : body));
      dictionary = [];
      for (let at = 0; at < page.values; at++) dictionary.push(next(true));
      continue;
    }
    if (page.type !== DATA_PAGE && page.type !== DATA_PAGE_V2) throw new Damage("it has a page of an unknown kind");
    if (!(page.values >= 0 && page.values <= group.rows - row))
      throw new Damage("a page of it has more values than rows");
    if (row + page.values <= from) {
      row += page.values;
      continue;
    }

    const isSecond = page.type === DATA_PAGE_V2;
    if (page.repeated !== 0) throw new Damage("a column is nested");
    const levels = isSecond ? body.subarray(0, page.levels) : undefined;
    const packed = isSecond ? body.subarray(page.levels) : body;
    const isCompressed = chunk.isCompressed && page.isCompressed && packed.length > 0;
    const octets = new Octets(isCompressed ? decompress(packed, page.unpacked - page.levels) : packed);
    let isThere: Uint32Array | undefined;
    let values = page.values;
    if (column.repetition !== REQUIRED) {
      isThere = unpack(new Octets(levels ?? octets.take(octets.int())), 1, page.values);
      values = isThere.reduce((sum, level) => sum + level, 0);
    }

    let next: (isWanted: boolean) => unknown;
    let at = 0;
    if (page.encoding === PLAIN) next = plain(octets);
    else if (page.encoding === RLE_DICTIONARY || page.encoding === PLAIN_DICTIONARY) {
      const places = values > 0 ? unpack(octets, octets.byte(), values) : new Uint32Array(0);
      const words = dictionary ?? [];
      next = (isWanted) => {
        const place = places[at++] as number;
        if (place >= words.length) throw new Damage("a value is not in its dictionary");
        const value = words[place];
        // Texts are shared, but whoever asks for messages goes on to copy them.
        if (isWanted && value instanceof Uint8Array) budget.spend(value.length);
        return value;
      };
    } else if (page.encoding === DELTA_BINARY_PACKED && isNumber) {
      const halves = sums(octets, values);
      next = () => {
        const place = 2 * at++;
        return number(halves[place] as number, isShort ? 0 : (halves[place + 1] as number));
      };
    } else if (page.encoding === DELTA_LENGTH_BYTE_ARRAY && !isNumber) {
      const lengths = sums(octets, values);
      next = (isWanted) => {
        const value = octets.take(lengths[2 * at++] as number);
        return isWanted ? make(value) : undefined;
      };
    } else
      throw new Foreign(
        `${file.name} has its column "${name}" in an encoding (${page.encoding}) that the console cannot read.`,
      );

    const end = Math.min(page.values, to - row);
    for (let place = 0; place < end; place++) {
      const isWanted = row + place >= from;
      const value = isThere?.[place] === 0 ? null : next(isWanted);
      if (isWanted) found.push(value);
    }
    row += end;
  }
  return found as (Kinds[K] | null)[];
}

function readPageHeader(from: Octets) {
  const page = {
    type: -1,
    unpacked: 0,
    size: -1,
    values: -1,
    encoding: -1,
    levels: 0,
    repeated: 0,
    isCompressed: true,
  };
  const set = (names: Record<number, keyof typeof page>) => (id: number, field: StructField) => {
    const name = names[id];
    if (name === "isCompressed") page.isCompressed = field.isTrue();
    else if (name) page[name] = field.number();
  };
  const first = set({ 1: "values", 2: "encoding" });
  const second = set({ 1: "values", 4: "encoding", 5: "levels", 6: "repeated", 7: "isCompressed" });
  const whole = set({ 1: "type", 2: "unpacked", 3: "size" });
  readStruct(from, (id, field) => {
    // A page with values in the first version, or a dictionary.
    if (id === 5 || id === 7) field.struct(first);
    else if (id === 8) field.struct(second);
    else whole(id, field);
  });
  return page;
}

/** So many small numbers, which are written as repetitions and as bits one after the other. */
function unpack(octets: Octets, width: number, count: number): Uint32Array {
  if (width > 32) throw new Damage("a number in it is too long");
  const found = new Uint32Array(count);
  if (width === 0) return found;
  for (let at = 0; at < count; ) {
    const head = octets.varint();
    if (head % 2 === 0) {
      let value = 0;
      for (let shift = 0; shift < width; shift += 8) value += octets.byte() * 2 ** shift;
      // It has whole octets, but no more bits than the others.
      if (value >= 2 ** width) throw new Damage("a number in it is too long");
      found.fill(value, at, at + head / 2);
      at += head / 2;
      continue;
    }
    // At the end, there can be more bits than anybody needs, and some writers leave them out.
    const values = Math.min(((head - 1) / 2) * 8, count - at);
    const start = octets.skip(Math.ceil((values * width) / 8));
    for (let place = 0; place < values; place++) found[at++] = bitsAt(octets.all, start, place * width, width);
  }
  return found;
}

/** The number that has up to 32 bits, the lowest first, from bit `from` behind the octet `start` on. */
function bitsAt(octets: Uint8Array, start: number, from: number, width: number): number {
  const first = start + (from >>> 3);
  const shift = from & 7;
  // What is behind the end counts as zero.
  const low =
    (octets[first] as number) |
    ((octets[first + 1] as number) << 8) |
    ((octets[first + 2] as number) << 16) |
    ((octets[first + 3] as number) << 24);
  // The mask of 32 bits comes out as a negative number, which the last shift puts right.
  const mask = width === 0 ? 0 : -1 >>> (32 - width);
  if (shift + width <= 32) return ((low >>> shift) & mask) >>> 0;
  return (((low >>> shift) | ((octets[first + 4] ?? 0) << (32 - shift))) & mask) >>> 0;
}

/**
 * So many numbers of which the file has the differences (DELTA_BINARY_PACKED), as two halves of 32 bits each, the
 * lower one first. A BigInt for each of them would take most of the time.
 */
function sums(octets: Octets, count: number): Uint32Array {
  const found = new Uint32Array(2 * count);
  const inBlock = octets.varint();
  const parts = octets.varint();
  const all = octets.varint();
  const first = octets.zigzag();
  const inPart = inBlock / parts;
  if (all !== count || !(inPart >= 8 && inPart % 8 === 0)) throw new Damage("a column has other numbers than it says");
  if (count === 0) return found;
  let [low, high] = halvesOf(first);
  found.set([low, high]);
  for (let at = 2; at < 2 * count; ) {
    const [leastLow, leastHigh] = halvesOf(octets.zigzag());
    const widths = octets.take(parts);
    for (let part = 0; part < parts && at < 2 * count; part++) {
      const width = widths[part] as number;
      if (width > 64) throw new Damage("a number in it is too long");
      const start = octets.skip((inPart * width) / 8);
      const values = Math.min(inPart, count - at / 2);
      for (let place = 0; place < values; place++) {
        const from = place * width;
        const sum = low + leastLow + bitsAt(octets.all, start, from, Math.min(width, 32));
        const more = width > 32 ? bitsAt(octets.all, start, from + 32, width - 32) : 0;
        // Only the lowest 64 bits count, as the format wants it.
        high = (high + leastHigh + more + Math.floor(sum / 2 ** 32)) >>> 0;
        low = sum >>> 0;
        found[at++] = low;
        found[at++] = high;
      }
    }
  }
  return found;
}

function halvesOf(value: bigint): [low: number, high: number] {
  return [Number(BigInt.asUintN(32, value)), Number(BigInt.asUintN(32, value >> 32n))];
}
