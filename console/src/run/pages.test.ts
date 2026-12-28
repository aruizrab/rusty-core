// The example of the console has pages as Rusty Core writes them. These are the other kinds, and lies.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, test } from "node:test";
import { openJsonl } from "./jsonl.ts";
import { Budget, type Kinds, MOST_ENTRIES, readColumn, readIndex } from "./pages.ts";
import { openParquet } from "./parquet.ts";
import { type Column, ENCODINGS, list, little, octetsOf, pageOf, parquetFile, struct, varint } from "./parquet-file.ts";

const { DELTA_BINARY_PACKED, DELTA_BYTE_ARRAY, DELTA_LENGTH_BYTE_ARRAY, RLE_DICTIONARY } = ENCODINGS;

async function valuesOf<K extends keyof Kinds>(
  kind: K,
  column: Partial<Column>,
  rows: number,
  [from, to] = [0, rows],
): Promise<unknown[]> {
  const values = kind === "text" || kind === "octets" ? [""] : [0];
  const file = parquetFile([{ name: "it", values, ...column } as Column], rows);
  const index = await readIndex(file);
  const [group] = index.groups;
  assert.ok(group);
  return readColumn(file, index, group, "it", kind, { from, to }, new Budget(file.name));
}

const fails = (column: Partial<Column>, rows: number, why: RegExp, kind: keyof Kinds = "number") =>
  assert.rejects(valuesOf(kind, column, rows), (error: Error) => {
    assert.match(error.message, why);
    return true;
  });
const texts = (...values: string[]) => values.flatMap((text) => [...little(text.length, 4), ...octetsOf(text)]);
const longs = (...values: number[]) => values.flatMap((value) => little(value, 8));
/** Small numbers take little room, also negative ones. */
const signed = (value: number) => varint(value < 0 ? -2 * value - 1 : 2 * value);

describe("a column", () => {
  test("has the same values as the lines that were written with it", async () => {
    const example = (name: string) => readFile(new URL(`../../example/${name}`, import.meta.url));
    const parquet = await openParquet(new File([await example("events.parquet")], "events.parquet"));
    const jsonl = await openJsonl(new File([await example("events.jsonl")], "events.jsonl"));
    const [ours, theirs] = await Promise.all(
      [parquet, jsonl].map(async (source) => {
        const rows: object[] = [];
        const add = ({ place, ...row }: { place: number }) => {
          // What does not apply is null in one of them and absent in the other.
          rows.push(
            Object.fromEntries(Object.entries(row).filter(([, value]) => value !== null && value !== undefined)),
          );
          return rows.length > 0;
        };
        await source.read({ from: 0, to: Number.POSITIVE_INFINITY }, { before: add, add }, () => {});
        return rows;
      }),
    );
    assert.equal(ours?.length, parquet.events);
    assert.deepEqual(ours, theirs);
  });

  test("goes over several pages, of which some are not needed", async () => {
    const pages = [
      pageOf({ values: 2, octets: texts("a", "b") }),
      pageOf({ type: 1, values: 0, octets: [1, 2, 3] }),
      pageOf({ values: 3, octets: texts("c", "d", "e") }),
      pageOf({ values: 1, octets: texts("f") }),
    ];
    assert.deepEqual(await valuesOf("text", { pages }, 6), ["a", "b", "c", "d", "e", "f"]);
    assert.deepEqual(await valuesOf("text", { pages }, 6, [3, 5]), ["d", "e"]);
    // Nobody looks into a page that is not needed.
    const broken = [pageOf({ values: 2, octets: [] }), ...pages.slice(2)];
    assert.deepEqual(await valuesOf("text", { pages: broken }, 6, [2, 4]), ["c", "d"]);
    await assert.rejects(valuesOf("text", { pages: broken }, 6, [1, 4]), /longer than the file says/);
  });

  test("lacks values, in both versions of a page", async () => {
    // Three that are there, then the bits 0, 1, 0, 0, 0, 0, 0, 0.
    const levels = [3 << 1, 1, (1 << 1) | 1, 0b10];
    const octets = texts("a", "b", "c", "d");
    const first = pageOf({ values: 5, octets: [...little(levels.length, 4), ...levels, ...octets] });
    const second = pageOf({ type: 3, values: 5, levels: levels.length, octets: [...levels, ...octets] });
    for (const page of [first, second]) {
      const column = { pages: [page], repetition: 1 };
      assert.deepEqual(await valuesOf("text", column, 5), ["a", "b", "c", null, "d"]);
    }
  });

  test("takes its values from a dictionary", async () => {
    const dictionary = pageOf({ type: 2, values: 3, octets: texts("a", "b", "c") });
    // Two bits each: twice the last word, then 0, 1, 2, 0, 1, 2, 0, 1.
    const octets = [2, 2 << 1, 2, (1 << 1) | 1, 0b00100100, 0b01001001];
    const page = pageOf({ values: 9, encoding: RLE_DICTIONARY, octets });
    assert.equal((await valuesOf("text", { pages: [dictionary, page] }, 9)).join(""), "ccabcabca");
    const one = pageOf({ values: 4, encoding: RLE_DICTIONARY, octets: [0] });
    assert.equal((await valuesOf("text", { pages: [dictionary, one] }, 4)).join(""), "aaaa");
    await fails({ pages: [one] }, 4, /not in its dictionary/, "text");
    await fails({ pages: [dictionary, dictionary, one] }, 4, /two dictionaries/, "text");
    const behind = pageOf({ values: 1, encoding: RLE_DICTIONARY, octets: [2, 1 << 1, 3] });
    await fails({ pages: [dictionary, behind] }, 1, /not in its dictionary/, "text");
  });

  test("has places in a dictionary of any size", async () => {
    const words = Array.from({ length: 300 }, (_, at) => at * 7);
    const dictionary = pageOf({ type: 2, values: 300, octets: longs(...words) });
    for (const width of [9, 13, 17, 25, 31, 32]) {
      const places = Array.from({ length: 16 }, (_, at) => (at * 97) % 300);
      const bits = places
        .map((place) => place.toString(2).padStart(width, "0"))
        .reverse()
        .join("");
      const octets = (bits.match(/.{8}/g) ?? []).reverse().map((octet) => Number.parseInt(octet, 2));
      const page = pageOf({ values: 16, encoding: RLE_DICTIONARY, octets: [width, (2 << 1) | 1, ...octets] });
      assert.deepEqual(
        await valuesOf("number", { pages: [dictionary, page] }, 16),
        places.map((place) => place * 7),
      );
    }
  });

  test("has numbers of 64 bits, rounded or with all their digits", async () => {
    const octets = [255, 255, 255, 255, 255, 255, 255, 255, 1, 0, 0, 0, 0, 0, 32, 0];
    const pages = [pageOf({ values: 2, octets })];
    assert.deepEqual(await valuesOf("exact", { pages }, 2), [2n ** 64n - 1n, 2n ** 53n + 1n]);
    assert.deepEqual(await valuesOf("number", { pages }, 2), [2 ** 64, 2 ** 53]);
  });

  test("has the differences of its numbers", async () => {
    // All parts after the first one have no bits.
    const block = (least: number, width: number, bits: number[]) => [
      ...signed(least),
      ...[width, 0, 0, 0],
      ...bits,
      ...new Array(width * 4 - bits.length).fill(0),
    ];
    const head = (count: number, first: number) => [128, 1, 4, ...varint(count), ...signed(first)];
    const read = (count: number, octets: number[]) =>
      valuesOf("exact", { pages: [pageOf({ values: count, encoding: DELTA_BINARY_PACKED, octets })] }, count);
    assert.deepEqual(await read(1, head(1, 5)), [5n]);
    assert.deepEqual(await read(3, [...head(3, 5), ...block(-4, 0, [])]), [5n, 1n, 2n ** 64n - 3n]);
    assert.deepEqual(await read(3, [...head(3, 5), ...block(-4, 8, [0, 7])]), [5n, 1n, 4n]);
    // 40 bits each: 2^39, and then 3.
    const forty = [0, 0, 0, 0, 128, 3, 0, 0, 0, 0];
    assert.deepEqual(await read(3, [...head(3, 5), ...block(1, 40, forty)]), [5n, 2n ** 39n + 6n, 2n ** 39n + 10n]);
  });

  test("has the lengths of its texts first", async () => {
    // Lengths 3, 1 and 2: 3, then at least 2 less, and 0 and 3 more in 8 bits.
    const lengths = [128, 1, 4, 3, ...signed(3), ...signed(-2), 8, 0, 0, 0, 0, 3, ...new Array(30).fill(0)];
    const octets = [...lengths, ...octetsOf("abcdef")];
    const pages = [pageOf({ values: 3, encoding: DELTA_LENGTH_BYTE_ARRAY, octets })];
    assert.deepEqual(await valuesOf("text", { pages }, 3), ["abc", "d", "ef"]);
    assert.deepEqual(await valuesOf("text", { pages }, 3, [2, 3]), ["ef"]);
  });

  test("is compressed, but not every page of it", async () => {
    // Snappy with one piece that is written out.
    const packed = (octets: number[]) => [octets.length, (octets.length - 1) << 2, ...octets];
    const [levels, values] = [[2 << 1, 1], texts("a", "b")];
    const page = { type: 3, values: 2, levels: 2 };
    const unpacked = 2 + values.length;
    const pages = [
      pageOf({ ...page, octets: [...levels, ...packed(values)], unpacked }),
      pageOf({ ...page, octets: [...levels, ...values], unpacked, isPlain: true }),
      // Only values that are missing.
      pageOf({ ...page, octets: [2 << 1, 0], unpacked: 2 }),
    ];
    const found = await valuesOf("text", { pages, codec: 1, repetition: 1 }, 6);
    assert.deepEqual(found, ["a", "b", "a", "b", null, null]);
  });

  test("has numbers of 32 bits", async () => {
    const plain = pageOf({ values: 2, octets: [...little(7, 4), 255, 255, 255, 255] });
    const octets = [128, 1, 4, 2, ...signed(1), ...signed(-2), 0, 0, 0, 0];
    const differences = pageOf({ values: 2, encoding: DELTA_BINARY_PACKED, octets });
    const found = await valuesOf("number", { pages: [plain, differences], isShort: true }, 4);
    assert.deepEqual(found, [7, 2 ** 32 - 1, 1, 2 ** 32 - 1]);
  });

  test("ends without the bits that no value needs", async () => {
    const dictionary = pageOf({ type: 2, values: 2, octets: texts("a", "b") });
    const page = pageOf({ values: 3, encoding: RLE_DICTIONARY, octets: [9, (1 << 1) | 1, 0, 2, 0, 0] });
    assert.deepEqual(await valuesOf("text", { pages: [dictionary, page] }, 3), ["a", "b", "a"]);
  });

  test("gives octets as copies, which do not keep the page", async () => {
    const [octets] = await valuesOf(
      "octets",
      { isBinary: true, pages: [pageOf({ values: 2, octets: texts("ab", "c") })] },
      2,
    );
    assert.ok(octets instanceof Uint8Array);
    assert.deepEqual([octets.length, octets.buffer.byteLength], [2, 2]);
  });
});

describe("a part of a file that says from when to when it is", () => {
  const read = async (from: number, to: number, isOld: boolean) => {
    const [text, nothing] = [["a", "b"], [pageOf({ values: 2, octets: [] })]];
    const file = parquetFile([
      ...["node", "peer", "kind", "interface", "name"].map((name) => ({ name, values: text })),
      ...["id", "cause", "label"].map((name) => ({ name, values: [0, 0], pages: nothing })),
      { name: "time_ns", values: [10, 20], range: { least: 10, most: 20, isOld } },
    ]);
    const seen = { before: 0, added: 0 };
    const take = { before: () => void seen.before++, add: () => seen.added++ >= 0 };
    await (await openParquet(file)).read({ from, to }, take, () => {});
    return seen;
  };

  for (const isOld of [false, true]) {
    test(`is only read if it has to be, ${isOld ? "as old files say it" : "as files say it today"}`, async () => {
      // The numbers of this file cannot be read, so whoever tries fails.
      assert.deepEqual(await read(21, 30, isOld), { before: 2, added: 0 });
      assert.deepEqual(await read(0, 9, isOld), { before: 0, added: 0 });
      await assert.rejects(read(20, 30, isOld), /longer than the file says/);
      await assert.rejects(read(0, 10, isOld), /longer than the file says/);
    });
  }
});

describe("a column that lies", () => {
  const billion = 1_000_000_000;

  test("has more values than its part has rows", async () => {
    const octets = [...varint(2 ** 30), 1, ...varint(billion), 0, 0, 0];
    for (const type of [0, 3]) {
      const page = pageOf({ type, values: billion, encoding: DELTA_BINARY_PACKED, octets });
      await fails({ pages: [page] }, 1, /a page of it has more values than rows/);
    }
    const two = [pageOf({ values: 2, octets: longs(1, 2) }), pageOf({ values: 2, octets: longs(3, 4) })];
    await fails({ pages: two }, 3, /a page of it has more values than rows/);
    await fails({ pages: [pageOf({ values: -1, octets: [] })] }, 3, /a page of it has more values than rows/);
  });

  test("has more values than rows because one stands for many", async () => {
    // Whether a value is there is one bit, but a repeated one has a whole octet.
    const levels = (level: number) => {
      const octets = [...varint(2 * 3), level];
      return [...little(octets.length, 4), ...octets];
    };
    const page = (level: number, encoding: number, octets: number[]) => ({
      pages: [
        pageOf({ type: 2, values: 1, octets: longs(7) }),
        pageOf({ values: 3, encoding, octets: [...levels(level), ...octets] }),
      ],
      repetition: 1,
    });
    assert.deepEqual(await valuesOf("number", page(1, RLE_DICTIONARY, [0]), 3), [7, 7, 7]);
    for (const level of [2, 255]) {
      const count = 3 * level;
      await fails(page(level, RLE_DICTIONARY, [1, ...varint(2 * count), 0]), 3, /a number in it is too long/);
      const differences = [...varint(2 ** 30), 1, ...varint(count), 0, 0, 0];
      await fails(page(level, DELTA_BINARY_PACKED, differences), 3, /a number in it is too long/);
    }
  });

  test("has a dictionary with more values than any part has rows", async () => {
    const page = pageOf({ values: 1, encoding: RLE_DICTIONARY, octets: [0] });
    const [most, tooMany] = [4_000_000, 4_000_001].map((values) => pageOf({ type: 2, values, octets: [] }));
    for (const kind of ["text", "octets", "number"] as const) {
      await fails({ pages: [tooMany as number[], page] }, 1, /a dictionary of it has too many values/, kind);
      await fails({ pages: [most as number[], page] }, 1, /longer than the file says/, kind);
    }
  });

  test("has a page that would be too large", async () => {
    // As many octets as Snappy could make so much of. Nobody looks at them.
    const length = 1_000_000_001;
    const octets = new Uint8Array(length / 22 + 1);
    for (const type of [0, 2]) {
      const [about] = [pageOf({ type, values: 1, octets: [], unpacked: length, size: octets.length })];
      const file = parquetFile([{ name: "it", values: [1], codec: 1 }], 1);
      const index = await readIndex(file);
      const all = Uint8Array.from([...about, ...octets]);
      const group = { rows: 1, chunks: new Map([["it", { start: 0, size: all.length, isCompressed: true }]]) };
      const part = () => Promise.resolve(all);
      const read = readColumn(file, { ...index, part }, group, "it", "number", { from: 0, to: 1 }, new Budget("it"));
      await assert.rejects(read, /a page of it is too large/);
    }
  });

  test("has fewer values than its part has rows", async () => {
    await fails({ pages: [pageOf({ values: 2, octets: longs(1, 2) })] }, 3, /rows are missing/);
    await fails({ pages: [pageOf({ values: 3, octets: longs(1, 2) })] }, 3, /longer than the file says/);
  });

  test("has the same long message again and again", async () => {
    const dictionary = pageOf({ type: 2, values: 1, octets: texts("x".repeat(100)) });
    const page = pageOf({ values: 5, encoding: RLE_DICTIONARY, octets: [0] });
    const file = parquetFile([
      { name: "time_ns", values: [1, 2, 3, 4, 5] },
      { name: "octets", values: [""], isBinary: true, pages: [dictionary, page] },
    ]);
    // Once in the dictionary, and then for each event.
    assert.equal((await (await openParquet(file, 400)).octets([0, 1, 2])).length, 3);
    await assert.rejects((await openParquet(file, 399)).octets([0, 1, 2]), /has more text than fits/);
    // Those that nobody asked for do not count.
    assert.equal((await (await openParquet(file, 200)).octets([4])).length, 1);
  });

  test("has a page that goes back", async () => {
    // To its own start, so that reading it would never end.
    const page = pageOf({ values: 0, octets: [], size: -20 });
    const back = pageOf({ values: 0, octets: [], size: -page.length });
    assert.equal(back.length, page.length);
    await fails({ pages: [back] }, 1, /longer than the file says/);
  });

  test("repeats a value far more often than there are rows", async () => {
    const dictionary = pageOf({ type: 2, values: 1, octets: longs(7) });
    const page = pageOf({ values: 2, encoding: RLE_DICTIONARY, octets: [1, ...varint(2 ** 31), 0] });
    assert.deepEqual(await valuesOf("number", { pages: [dictionary, page] }, 2), [7, 7]);
  });

  test("has other differences than it says", async () => {
    const page = (octets: number[]) => ({ pages: [pageOf({ values: 2, encoding: DELTA_BINARY_PACKED, octets })] });
    await fails(page([128, 1, 4, 3, 0, 0, 0, 0, 0, 0]), 2, /other numbers than it says/);
    await fails(page([0, 4, 2, 0, 0, 0, 0, 0, 0]), 2, /other numbers than it says/);
    await fails(page([128, 1, 0, 2, 0, 0, 0, 0, 0, 0]), 2, /other numbers than it says/);
    await fails(page([4, 1, 2, 0, 0, 0]), 2, /other numbers than it says/);
    await fails(page([128, 1, 4, 2, 0, 0, 65, 0, 0, 0, ...new Array(300).fill(0)]), 2, /a number in it is too long/);
    await fails(page([128, 1, 4, 2, 0, 0, 8, 0, 0, 0]), 2, /longer than the file says/);
  });

  test("has numbers that never end", async () => {
    const page = (octets: number[]) => ({ pages: [pageOf({ values: 2, encoding: DELTA_BINARY_PACKED, octets })] });
    await fails(page(new Array(50).fill(255)), 2, /a number in it is too long/);
    await fails(page([128, 1, 4, 2, ...new Array(50).fill(255)]), 2, /a number in it is too long/);
    const dictionary = pageOf({ type: 2, values: 1, octets: longs(7) });
    const wide = pageOf({ values: 2, encoding: RLE_DICTIONARY, octets: [33, 2, 0, 0, 0, 0, 0, 0] });
    await fails({ pages: [dictionary, wide] }, 2, /a number in it is too long/);
  });

  test("is of another kind", async () => {
    await fails({ values: ["a"] }, 1, /^events\.parquet has something else than whole numbers in its column "it"\.$/);
    await fails({ values: [1] }, 1, /^events\.parquet has something else than text in its column "it"\.$/, "text");
    await fails({ repetition: 2 }, 1, /something else than whole numbers in its column "it"/);
    await fails({ pages: [pageOf({ type: 9, values: 1, octets: [] })] }, 1, /a page of an unknown kind/);
    await fails({ pages: [pageOf({ type: 3, values: 1, repeated: 2, octets: longs(1) })] }, 1, /a column is nested/);
    for (const [kind, encoding] of [
      ["text", DELTA_BYTE_ARRAY],
      ["text", DELTA_BINARY_PACKED],
      ["number", DELTA_LENGTH_BYTE_ARRAY],
    ] as const) {
      const pages = [pageOf({ values: 1, encoding, octets: [] })];
      await fails(
        { pages },
        1,
        /^events\.parquet has its column "it" in an encoding \(\d\) that the console cannot/,
        kind,
      );
    }
  });
});

describe("a file", () => {
  /** Counts how often somebody reads from it. */
  class Counted extends File {
    reads = 0;
    override slice(...where: Parameters<File["slice"]>) {
      this.reads += 1;
      return super.slice(...where);
    }
  }

  test("with many small parts is not read in many small pieces", async () => {
    const texts = ["node", "peer", "kind", "interface", "name"].map((name) => ({ name, values: ["a"] }));
    const numbers = ["id", "cause", "label", "time_ns"].map((name) => ({ name, values: [1] }));
    const file = new Counted([parquetFile([...texts, ...numbers], 1, 1000)], "events.parquet");
    const source = await openParquet(file);
    let count = 0;
    const add = () => ++count > 0;
    await source.read({ from: 0, to: 1 }, { before: add, add }, () => {});
    assert.equal(count, 1000);
    assert.ok(file.reads < 5, `${file.reads} reads`);
  });

  test("gives the octets that somebody asks for, in any order", async () => {
    const mega = 1 << 20;
    const octets = Uint8Array.from({ length: 4 * mega }, (_, at) => (at * 7919) >> 8);
    const end = parquetFile([{ name: "it", values: [1] }]);
    const { part } = await readIndex(new File([octets, end], "events.parquet"));
    for (const [start, size] of [
      [5, 10],
      [mega - 3, 10],
      [mega - 1, mega],
      [3 * mega - 1, 2],
      [2 * mega - 1, 2],
      [0, 0],
      [100, 3 * mega],
      [mega, 10],
    ] as const) {
      assert.deepEqual(await part(start, size), octets.subarray(start, start + size), `${start} ${size}`);
    }
  });
});

describe("an index that lies", () => {
  const fileOf = (index: number[], size = index.length, end = "PAR1") =>
    new File(
      [Uint8Array.from([...octetsOf("PAR1"), ...index, ...little(size, 4), ...octetsOf(end)])],
      "events.parquet",
    );
  const [LIST, STRUCT] = [9, 12];

  test("has another size", async () => {
    await assert.rejects(readIndex(new File(["PAR1"], "events.parquet")), /a part of it is not there/);
    await assert.rejects(readIndex(fileOf([0], 6)), /a part of it is not there/);
    await assert.rejects(readIndex(fileOf([0], 1, "PARE")), /does not end like a Parquet file/);
    await assert.rejects(
      readIndex(fileOf([0], 2 ** 26 + 1)),
      /^Error: events\.parquet has too many parts for the console\.$/,
    );
  });

  test("has lists that say they are long, one in the other", async () => {
    const long = [0xf0 | LIST, ...varint(30_000_000)];
    for (const depth of [1, 20, 100_000]) {
      const index = [(9 << 4) | LIST, ...new Array(depth).fill(long).flat()];
      await assert.rejects(readIndex(fileOf(index)), /longer than the file says|its index is too deep/);
    }
    const deep = new Array(1000).fill((9 << 4) | STRUCT);
    await assert.rejects(readIndex(fileOf(deep)), /its index is too deep/);
  });

  test("lists far more than a recording has", async () => {
    const BINARY = 8;
    const inList = (type: number, value: number[], count: number) => [
      0xf0 | type,
      ...varint(count),
      ...new Array(count).fill(value).flat(),
    ];
    const inGroup = (chunks: number[]) => list(STRUCT, [struct([1, LIST, chunks], [3, 6, [0]])]);
    const inChunk = (path: number[]) => inGroup(list(STRUCT, [struct([3, STRUCT, struct([3, LIST, path])])]));
    // Each with what is around it in the count.
    const lists: [around: number, index: (count: number) => number[]][] = [
      [0, (count) => struct([2, LIST, inList(STRUCT, [0], count)])],
      [0, (count) => struct([4, LIST, inList(STRUCT, struct([3, 6, [0]]), count)])],
      [1, (count) => struct([4, LIST, inGroup(inList(STRUCT, struct([3, STRUCT, struct()]), count))])],
      [2, (count) => struct([4, LIST, inChunk(inList(BINARY, [0], count))])],
      [0, (count) => struct([5, LIST, inList(STRUCT, [0], count)])],
    ];
    for (const [around, index] of lists) {
      await readIndex(fileOf(index(MOST_ENTRIES - around)));
      await assert.rejects(readIndex(fileOf(index(MOST_ENTRIES - around + 1))), /has too many parts for the console/);
    }
  });

  test("has a list of yes and no without an end", async () => {
    const index = [(9 << 4) | LIST, 0xf1, ...varint(2 ** 32), 1, 1, 1];
    await assert.rejects(readIndex(fileOf(index)), /longer than the file says/);
  });

  test("has something else in a field", async () => {
    await assert.rejects(readIndex(fileOf(struct([3, 8, [0]]))), /says something else than it should/);
    await assert.rejects(readIndex(fileOf(struct([4, LIST, list(5, [[2]])]))), /says something else than it should/);
    await assert.rejects(readIndex(fileOf(struct([4, LIST, list(STRUCT, [struct()])]))), /does not say how many rows/);
  });

  test("has fields that nobody knows, which are passed over", async () => {
    const unknown = struct(
      [20, 1, []],
      [21, 2, []],
      [22, 3, [200]],
      [23, 7, new Array(8).fill(200)],
      [24, 8, [2, 200, 200]],
      [25, LIST, list(1, [[1], [2]])],
      [26, STRUCT, struct([1, 6, [2]])],
    );
    const index = await readIndex(fileOf(struct([1, STRUCT, unknown], [3, 6, [14]])));
    assert.equal(index.rows, 7);
  });

  test("puts a column where the file has nothing", async () => {
    const file = parquetFile([{ name: "it", values: [1] }]);
    const index = await readIndex(file);
    const [group] = index.groups;
    const chunk = group?.chunks.get("it");
    assert.ok(group && chunk);
    for (const lie of [{ start: -5 }, { size: -1 }, { size: file.size }, { start: 2 ** 60 }]) {
      const chunks = new Map([["it", { ...chunk, ...lie }]]);
      const read = readColumn(file, index, { ...group, chunks }, "it", "number", { from: 0, to: 1 }, new Budget("it"));
      await assert.rejects(read, /a part of it is not there/);
    }
    const read = readColumn(
      file,
      index,
      { rows: 1, chunks: new Map() },
      "it",
      "number",
      { from: 0, to: 1 },
      new Budget(""),
    );
    await assert.rejects(read, /a part of it lacks a column/);
  });
});
