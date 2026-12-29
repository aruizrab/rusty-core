// A recording can come from a stranger. Whatever is in it, the console has to end with the run or
// with a sentence that says what is wrong.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, mock, test } from "node:test";
import { setFlagsFromString } from "node:v8";
import { runInNewContext } from "node:vm";
import { capture, messagesOf } from "./capture.ts";
import { Glimpses } from "./derive.ts";
import type { Dataset } from "./files.ts";
import { openJsonl } from "./jsonl.ts";
import { load, messageOf, open } from "./load.ts";
import { openParquet } from "./parquet.ts";
import { type Column, little, pageOf, parquetFile, varint } from "./parquet-file.ts";
import { siteOf } from "./radio.ts";
import { Reader } from "./reader.ts";
import { TableBuilder } from "./run.ts";
import { decompress } from "./snappy.ts";
import type { Source } from "./source.ts";

const example = async (name: string) => readFile(new URL(`../../example/${name}`, import.meta.url));
const read = async (dataset: Omit<Dataset, "name">) => {
  const { about, source } = await open({ name: "hostile", ...dataset });
  return { about, source, ...(await load(source, {}, () => {})) };
};
const jsonl = (...events: object[]) =>
  new File([events.map((event) => `${JSON.stringify(event)}\n`).join("")], "events.jsonl");
const event = { id: 0, time_ns: 0, node: "amf", kind: "sent" };

/** Two events, with something else for some of the columns. */
function table(lies: Partial<Record<string, Partial<Column>>> = {}, rows?: number, total?: number): File {
  const names = ["amf", "amf"];
  const columns = {
    ...{ id: [1, 2], cause: [0, 1], label: [0, 0], time_ns: [0, 5] },
    ...{ node: names, peer: names, kind: ["sent", "sent"], interface: ["n1", "n1"], name: ["One", "Two"] },
  };
  return parquetFile(
    Object.entries(columns).map(([name, values]) => ({ name, values, ...lies[name] })),
    rows,
    1,
    total,
  );
}
/** A page that says to repeat its value so many times. */
const repeats = (times: number) => ({ encoding: "RLE_DICTIONARY" as const, octets: [1, ...varint(times * 2), 0] });

describe("a Parquet file that lies", () => {
  test("opens if it does not lie", async () => {
    const { run } = await read({ parquet: table() });
    assert.deepEqual([run.count, run.nodes, run.names], [2, ["amf"], ["One", "Two"]]);
  });

  const huge = 2 ** 31 - 1;
  for (const [what, file, why] of [
    ["has less than no rows", table({}, -2), /a part of it has -2 rows/],
    ["has fewer rows than its parts", table({}, 2, 1), /it says that it has 1 rows, and its parts have 2/],
    ["has more rows than values", table({}, 3), /damaged/],
    ["has a page with more values than octets", table({ name: { count: huge } }), /damaged/],
    ["has a value that repeats a billion times", table({ name: { page: repeats(2 ** 30) } }), /damaged/],
    [
      "has a page that gets a million times larger",
      table({ name: { snappy: { octets: [2, 0, 0], length: huge } } }),
      /a page of it cannot have 2147483647 octets/,
    ],
    [
      "has a page with a length that could be negative",
      table({ name: { snappy: { octets: [2, 0xfc, 0xfa, 0xff, 0xff, 0xff, 0, 0, 0, 0], length: 12 } } }),
      /cannot be decompressed/,
    ],
  ] as const) {
    test(`${what}`, async () => {
      await assert.rejects(read({ parquet: file }), (error: Error) => {
        assert.match(error.message, /^events\.parquet is damaged or was cut short( \(.+\))?\.$/);
        assert.match(error.message, why);
        return true;
      });
    });
  }
});

describe("Snappy", () => {
  test("copies what it has just written", () => {
    // "ab", then 10 octets from 2 before, 4 from 12 before, and 3 from 1 before with a place of 4 octets.
    const input = [19, 1 << 2, 97, 98, (9 << 2) | 2, 2, 0, 1, 12, (2 << 2) | 3, 1, 0, 0, 0];
    assert.equal(new TextDecoder().decode(decompress(Uint8Array.from(input), 19)), "ababababababababbbb");
  });

  test("reads long literals", () => {
    const words = Uint8Array.from({ length: 70_000 }, (_, at) => at % 251);
    const size = words.length - 1;
    const input = [0xf0, 0xa2, 4, 62 << 2, size & 255, (size >> 8) & 255, size >> 16, ...words];
    assert.deepEqual(decompress(Uint8Array.from(input), words.length), words);
  });

  test("goes nowhere outside of its octets", () => {
    assert.throws(() => decompress(Uint8Array.from([0]), -1), /cannot have -1 octets/);
    for (const input of [
      [200],
      [4, 1 << 2, 97],
      [4, 0, 97, (2 << 2) | 2, 2, 0],
      [4, 0, 97, (2 << 2) | 2, 0, 0],
      [4, 0, 97, (4 << 2) | 2, 1, 0],
      [4, 4 << 2, 97, 97, 97, 97, 97],
      [4, 0, 97],
      [4, 3 << 2, 97],
      [4, 0, 97, (2 << 2) | 2, 1],
      [4, 0, 97, 2, 1],
    ]) {
      assert.throws(() => decompress(Uint8Array.from(input), 4), /cannot be decompressed/, String(input));
    }
  });
});

test("a table that is only too large is not called damaged", async () => {
  const why = "Error: events.parquet has 1,073,741,824 rows in one part, and the console reads at most 4,000,000.";
  await assert.rejects(read({ parquet: table({}, 2 ** 30) }), (error) => String(error) === why);
});

test("a table without a column says which one is missing", async () => {
  await assert.rejects(
    read({ parquet: parquetFile([{ name: "time_ns", values: [0] }]) }),
    /^Error: events\.parquet has no column "node"\.$/,
  );
  const { source } = await read({ parquet: table() });
  await assert.rejects(source.content(0), /^Error: events\.parquet has no column "timer"\.$/);
});

test("a table with another compression is not called damaged", async () => {
  const file = table({ name: { codec: 6 } });
  await assert.rejects(
    read({ parquet: file }),
    /^Error: events\.parquet is compressed with ZSTD, and the console only/,
  );
});

test("a table without times or without events says so", async () => {
  for (const time_ns of [undefined, "x"]) {
    await assert.rejects(
      read({ jsonl: jsonl({ ...event, time_ns }) }),
      /^Error: Event 0 does not say when it happened\.$/,
    );
  }
  const column = (name: string, values: number[] | string[]) => ({ name, values });
  for (const [lacks, why] of [
    ["time_ns", /^Error: Event 1 does not say when it happened\.$/],
    ["id", /^Error: An event has no number\.$/],
  ] as const) {
    const texts = ["node", "peer", "kind", "interface", "name"].map((name) => column(name, ["a", "a"]));
    const numbers = ["id", "cause", "label", "time_ns"].map((name) => column(name, [1, 2]));
    // The first value is missing, so only the second one is in the page.
    const levels = [2, 0, 2, 1];
    const page = pageOf({ values: 2, octets: [...little(levels.length, 4), ...levels, ...little(2, 8)] });
    // The last one says when the run ends.
    const columns = [...texts, ...numbers].map((it) =>
      it.name === lacks ? { ...it, pages: [page], repetition: 1 } : it,
    );
    await assert.rejects(read({ parquet: parquetFile(columns) }), why);
  }
  const blank = new File(["\n\n\n"], "events.jsonl");
  await assert.rejects(read({ jsonl: blank }), /^Error: There is no event in this run\.$/);
  const { source } = await read({ jsonl: jsonl(event) });
  await assert.rejects(
    load(source, { span: { from: 1, to: 2 } }, () => {}),
    /There is no event in this part of the run/,
  );
});

describe("a table with too much in it", () => {
  test("has a name that is too long", async () => {
    const long = "A".repeat(1001);
    for (const key of ["node", "peer", "kind", "interface", "name"]) {
      await assert.rejects(read({ jsonl: jsonl({ ...event, [key]: long }) }), /a name with 1,001 characters/, key);
      await read({ jsonl: jsonl({ ...event, [key]: long.slice(1) }) });
    }
  });

  test("has more names than the page can hold", () => {
    const table = new TableBuilder();
    const add = (id: number) => table.add({ ...event, id, time: 0, place: id, node: String(id).padEnd(1000) });
    for (let id = 0; id < 100_000; id++) add(id);
    assert.throws(() => add(100_000), /do not fit/);
  });

  test("has more names of messages than the page needs", () => {
    const table = new TableBuilder();
    const add = (id: number) => table.add({ ...event, id, time: 0, place: id, name: `n${id}` });
    for (let id = 0; id < 100_000; id++) add(id);
    assert.throws(() => add(100_000), /more than 100,000 different names/);
  });

  test("has something else than a number for the event that led to another", async () => {
    for (const wrong of [{ cause: "1" }, { label: [[1]] }])
      await assert.rejects(
        read({ jsonl: jsonl({ ...event, ...wrong }) }),
        /something else where the number of another/,
      );
  });

  test("has one text that is longer than those of a browser", async () => {
    const long = table({ node: { values: ["n".repeat(600), "amf"] } });
    const names = (most: number) => openParquet(long, most).then((source) => load(source, {}, () => {}));
    assert.equal((await names(2000)).run.count, 2);
    await assert.rejects(names(1100), /a text in it is too long/);
  });

  test("has a long text where the console says what is wrong", async () => {
    const long = "A".repeat(2_000_000);
    await assert.rejects(read({ jsonl: jsonl({ ...event, id: long }) }), /^Error: An event has no number\.$/);
    const { source } = await open({ name: "hostile", jsonl: jsonl({ ...event, id: long, octets: "zz" }) });
    const error = await source.content(0).catch((error) => error);
    assert.equal(messageOf(error), `The octets of event "${"A".repeat(479)}…`);
    assert.equal(messageOf(new Error("Short.")), "Short.");
    assert.equal(messageOf(long).length, 501);
  });

  test("has more nodes than the page can look at", () => {
    const table = new TableBuilder();
    const add = (id: number) => table.add({ ...event, id, time: 0, place: id, node: `n${id}`, peer: null });
    for (let id = 0; id < 1_000_000; id++) add(id);
    assert.throws(() => add(1_000_000), /more than 1,000,000 nodes/);
  });

  test("has too much of it before the part that somebody opens", async () => {
    const sent = { ...event, interface: "sbi" };
    const long = "A".repeat(1001);
    for (const lie of [{ node: long }, { peer: long }, { node: long, kind: "started" }]) {
      const { source } = await open({
        name: "hostile",
        jsonl: jsonl({ ...sent, ...lie }, { ...sent, id: 1, time_ns: 9 }),
      });
      // As if the run were too large to look at all of it.
      const part = load(source, { span: { from: 5, to: 9 } }, () => {}, undefined, 1);
      await assert.rejects(part, /a name with 1,001 characters/);
    }
    for (const [most, nameOf, why] of [
      [100_000, (id: number) => String(id).padEnd(1000), /do not fit/],
      [1_000_000, (id: number) => `n${id}`, /more than 1,000,000 nodes/],
    ] as const) {
      const earlier = new Glimpses();
      const see = (id: number) =>
        earlier.see({ node: nameOf(id), kind: id % 2 ? "sent" : "started", interface: "sbi", place: id });
      for (let id = 0; id < most; id++) see(id);
      assert.throws(() => see(most), why);
    }
  });

  test("has more `data` than the page can hold, all parts together", async () => {
    const parquet = new File([await example("events.parquet")], "events.parquet");
    const lines = new File([await example("events.jsonl")], "events.jsonl");
    for (const open of [(most?: number) => openParquet(parquet, most), (most?: number) => openJsonl(lines, most)]) {
      const { events, isExact } = await open();
      assert.ok(isExact);
      const places = await placesOf(await open());
      assert.equal(places.length, events);
      const all = await (await open()).data(places);
      const octets = all.reduce((sum, text) => sum + (text?.length ?? 0), 0);
      await assert.rejects((await open(octets / 2)).data(places), /has more text than fits/);
    }
  });

  test("has a long text in each part", async () => {
    const text = "x".repeat(100);
    const file = parquetFile(
      [
        { name: "time_ns", values: [0] },
        { name: "data", values: [text] },
      ],
      1,
      3,
    );
    assert.deepEqual(await (await openParquet(file, 300)).data([0, 1, 2]), [text, text, text]);
    await assert.rejects((await openParquet(file, 299)).data([0, 1, 2]), /has more text than fits/);
  });

  test("has a long message in each part", async () => {
    const octets = "x".repeat(100);
    const columns: Column[] = [
      { name: "time_ns", values: [0] },
      { name: "octets", values: [octets], isBinary: true },
    ];
    const file = parquetFile(columns, 1, 3);
    const found = await (await openParquet(file, 300)).octets([0, 1, 2]);
    assert.deepEqual(found, new Array(3).fill(new TextEncoder().encode(octets)));
    await assert.rejects((await openParquet(file, 299)).octets([0, 1, 2]), /has more text than fits/);
  });

  test("does not keep what the first event of a node says for its number", async () => {
    const setUp = Array.from(
      { length: 200 },
      (_, id) =>
        `{"id":${id + 200},"time_ns":0,"node":"gnb-${id}","peer":"amf","kind":"sent","interface":"n2","name":"NgSetupRequest"}\n`,
    );
    const events = Array.from({ length: 200 }, (_, id) => {
      const number = `1${String(id).padStart(id % 2 === 0 ? 17 : 200_000, "0")}`;
      return `{"id":${id},"time_ns":0,"node":"gnb-${id}","kind":"started","data":{"number":${number},"more":"${"b".repeat(200_000)}"}}\n`;
    });
    const { source } = await open({ name: "hostile", jsonl: new File([...events, ...setUp], "events.jsonl") });
    events.length = 0;
    const before = heap();
    const grown: number[] = [];
    const data = (places: number[]) => {
      grown.push(heap() - before);
      return source.data(places);
    };
    await load({ ...source, data }, {}, () => {});
    // After the first events come the reports that have only a number, and then those about handovers.
    assert.equal(grown.length, 3);
    const most = Math.max(...grown);
    assert.ok(most < 10_000_000, `${most} octets are still in memory`);
  });

  test("does not keep a long reason of a failed handover for its first 80 characters", async () => {
    const antenna = { position: { x: 0, y: 0 }, coverage: [] };
    const told = (id: number, name: string, data: object) => ({
      id,
      time_ns: id,
      node: "gnb-0",
      kind: "reported",
      name,
      data,
    });
    const events: object[] = [
      { id: 0, time_ns: 0, node: "gnb-0", kind: "started", data: { number: 1, antenna } },
      { id: 1, time_ns: 0, node: "gnb-1", kind: "started", data: { number: 2, antenna } },
      { id: 2, time_ns: 0, node: "phone", kind: "started", data: { number: 7 } },
      { id: 3, time_ns: 0, node: "gnb-0", peer: "gnb-1", kind: "sent", interface: "xn", name: "XnSetup" },
      { id: 4, time_ns: 0, node: "phone", peer: "gnb-0", kind: "sent", interface: "n1", name: "Hello" },
    ];
    for (let id = 5; id < 405; id += 2) {
      events.push({ ...told(id, "HandoverRequested", { phone: 7, to: 2, path: "Xn" }), cause: 4 });
      events.push({ ...told(id + 1, "HandoverFailed", { phone: 7, cause: "b".repeat(200_000) }), cause: 4 });
    }
    const file = jsonl(...events);
    events.length = 0;
    const before = heap();
    const { run } = await read({ jsonl: file });
    assert.equal(run.radio?.handovers.length, 200);
    assert.equal(run.radio?.handovers.at(-1)?.why, "b".repeat(80));
    const grown = heap() - before;
    assert.ok(grown < 10_000_000, `${grown} octets are still in memory`);
  });

  test("has brackets in brackets, which take much more memory than their text", async () => {
    const deep = "[".repeat(1_100_000);
    const line = `{"id":0,"time_ns":0,"node":"amf","kind":"sent","data":${deep}\n`;
    const lines = new File([line, `${JSON.stringify(event)}\n`], "events.jsonl");
    await assert.rejects(read({ jsonl: lines }), /Line 1 of events.jsonl is not an event: it has too many values/);
    assert.equal(siteOf(0, `{"antenna":{"position":{"x":1,"y":2}},"a":${deep}`), undefined);
    const more = `{"antenna":{"position":{"x":1,"y":2}},"a":[${"0,".repeat(1_100_000)}0]}`;
    assert.equal(siteOf(0, more), undefined);
  });

  test("ends with very many lines that are no events", async () => {
    let tried = 0;
    const parse = JSON.parse;
    const counted = mock.method(JSON, "parse", (text: string) => {
      tried += 1;
      return parse(text);
    });
    try {
      const first = `${JSON.stringify({ ...event, time_ns: 7 })}\n`;
      const end = async (rest: string) => (await openJsonl(new File([first, rest], "events.jsonl"))).end;
      assert.equal(await end("\n".repeat(50_000)), 7);
      assert.equal(await end("{\n".repeat(999)), 7);
      tried = 0;
      assert.equal(await end("{\n".repeat(100_000)), 0);
      assert.equal(tried, 1000);
    } finally {
      counted.mock.restore();
    }
  });

  test("has its events in the wrong order", () => {
    const table = new TableBuilder();
    assert.throws(() => {
      // Each ten thousand backwards, which is as far as one event may be from its place.
      for (let at = 0; at < 1_000_000; at++) {
        const id = Math.floor(at / 10_000) * 10_000 + 9999 - (at % 10_000);
        table.add({ ...event, id, time: 0, place: at });
      }
    }, /Too many events are not at their place/);
  });

  test("has a manifest that is too large, or with words that are", async () => {
    const table = jsonl(event);
    for (const text of [JSON.stringify({ version: "1".repeat(201) }), `{}${" ".repeat(1 << 20)}`]) {
      const { about } = await read({ jsonl: table, manifest: new File([text], "manifest.json") });
      assert.equal(about.manifest, undefined);
      assert.match(about.notes.join(), /manifest\.json cannot be read/);
    }
    const seed = new File([`{"seed": ${"1".repeat(300)}}`], "manifest.json");
    assert.equal((await read({ jsonl: table, manifest: seed })).about.manifest?.seed, undefined);
  });
});

async function placesOf(source: Source): Promise<number[]> {
  const places: number[] = [];
  const add = ({ place }: { place: number }) => places.push(place) > 0;
  await source.read({ from: 0, to: Number.POSITIVE_INFINITY }, { before: add, add }, () => {});
  return places;
}

/** The octets that are really in use. */
function heap(): number {
  setFlagsFromString("--expose-gc");
  runInNewContext("gc")();
  return process.memoryUsage().heapUsed;
}

/** The same numbers from 0 to 1 for the same seed. */
function random(seed: number): () => number {
  let state = seed;
  return () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 2 ** 32;
  };
}

/** Changes a few octets, in a Parquet file mostly those at its end, which say where everything is. */
function damage(file: Uint8Array, seed: number, end: number): Uint8Array<ArrayBuffer> {
  const next = random(seed);
  const damaged = Uint8Array.from(file);
  for (let times = 1 + Math.floor(next() * 4); times > 0; times--) {
    const from = next() < 0.6 ? file.length - end : 0;
    const at = from + Math.floor(next() * (file.length - from));
    if (next() < 0.7) damaged[at] = Math.floor(next() * 256);
    else damaged.fill(255, at, at + 1 + Math.floor(next() * 9));
  }
  return next() < 0.05 ? damaged.slice(0, Math.floor(next() * file.length)) : damaged;
}

describe("a damaged recording", () => {
  const clear =
    /^(events\.\w+ (is damaged or was cut short( \([\w -]+\)| \(it says that it has -?\d+ rows, and its parts have -?\d+\))?|is compressed with [\w -]+, and the console only reads Snappy|has no column "[^"]*"|has something else than [\w ]+ in its column "\w+"|has its column "\w+" in an encoding \(-?\d+\) that the console cannot read|has too many parts for the console|has [\d,]+ rows in one part, and the console reads at most 4,000,000|has a line that is too long for an event|has more text than fits into the memory of the page)|Line [\d,]+ of events\.jsonl is not an event: .+|(An event|Event \S+|Two events|The table|Too many events) .+|\S+ is not the number of an event|The octets of event \S+ are not hexadecimal|There is no event in this (run|part of the run))\.?$/s;
  for (const [format, name, end, seeds] of [
    ["parquet", "events.parquet", 4000, 300],
    ["jsonl", "events.jsonl", 0, 60],
  ] as const) {
    test(`in ${name} opens, or the console says what is wrong`, async () => {
      const file = await example(name);
      let opened = 0;
      for (let seed = 0; seed < seeds; seed++) {
        try {
          const { run, source } = await read({ [format]: new File([damage(file, seed, end)], name) });
          opened += 1;
          for (let row = 0; row < run.count; row += 500) await source.content(run.content[row] as number);
          await capture(source, messagesOf(run, Int32Array.from(run.id.keys())));
        } catch (error) {
          assert.match((error as Error).message, clear, `seed ${seed}`);
        }
      }
      // Otherwise this would only test what looks at the file first.
      assert.ok(opened > seeds / 20 && opened < seeds, `${opened} of ${seeds} opened`);
    });
  }
});

test("a worker that gets nowhere is stopped, but not one that is only slow", async () => {
  let worker: EventTarget | undefined;
  let isStopped = false;
  class Busy extends EventTarget {
    constructor() {
      super();
      worker = this;
    }
    postMessage() {}
    terminate() {
      isStopped = true;
    }
  }
  const { Worker } = globalThis;
  Object.assign(globalThis, { Worker: Busy });
  mock.timers.enable({ apis: ["setInterval"] });
  try {
    const reader = new Reader();
    // Nothing waits for it yet.
    mock.timers.tick(100_000);
    const loaded = reader.load({}, () => {});
    mock.timers.tick(59_000);
    worker?.dispatchEvent(new MessageEvent("message", { data: { number: 0, progress: 0.5 } }));
    mock.timers.tick(59_000);
    assert.equal(isStopped, false);
    mock.timers.tick(1000);
    await assert.rejects(loaded, /got nowhere with this run for 60 seconds/);
    assert.equal(isStopped, true);
    await assert.rejects(reader.content(0), /got nowhere/);
  } finally {
    mock.timers.reset();
    Object.assign(globalThis, { Worker });
  }
});
