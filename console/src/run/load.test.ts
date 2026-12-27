import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, test } from "node:test";
import { PROCEDURES } from "./derive.ts";
import type { Dataset } from "./files.ts";
import { load, open } from "./load.ts";
import type { Run } from "./run.ts";

const file = async (name: string) =>
  new File([await readFile(new URL(`../../example/${name}`, import.meta.url))], name);
const parquet = await file("events.parquet");
const jsonl = await file("events.jsonl");
const manifest = await file("manifest.json");
const lines = (await jsonl.text()).trimEnd().split("\n");

const read = async (dataset: Omit<Dataset, "name">, part = {}, limit?: number) => {
  const { about, source } = await open({ name: "example", ...dataset });
  return { about, source, ...(await load(source, part, () => {}, limit)) };
};
const text = (...events: object[]) => new File([events.map((event) => `${JSON.stringify(event)}\n`)].flat(), "e.jsonl");
const rows = (run: Run, matches: (row: number) => boolean) =>
  Array.from({ length: run.count }, (_, row) => row).filter(matches);

describe("a run", () => {
  test("is the same from Parquet and from JSONL, with each octet and digit of its content", async () => {
    const one = await read({ parquet });
    const other = await read({ jsonl });
    assert.equal(one.about.format, "Parquet");
    assert.equal(other.about.format, "JSONL");
    assert.equal(one.about.end, other.about.end);
    assert.equal(one.about.events, lines.length);
    // Only the places in the files differ.
    const { place: places, ...run } = one.run;
    const { place: otherPlaces, ...otherRun } = other.run;
    assert.deepEqual(run, otherRun);
    for (let row = 0; row < run.count; row++) {
      const content = await one.source.content(places[row] as number);
      const otherContent = await other.source.content(otherPlaces[row] as number);
      assert.deepEqual({ ...content, octets: undefined }, { ...otherContent, octets: undefined });
      assert.deepEqual(
        content.octets && Buffer.from(content.octets),
        otherContent.octets && Buffer.from(otherContent.octets),
      );
      // The line itself is the judge, so that both cannot be wrong in the same way.
      const line = lines[row] as string;
      if (content.data !== undefined) assert.ok(line.endsWith(`"data":${content.data}}`), line);
      else assert.ok(!line.includes('"data":'));
      const octets = /"octets":"([0-9a-f]*)"/.exec(line)?.[1];
      assert.equal(content.octets && Buffer.from(content.octets).toString("hex"), octets);
    }
  });

  test("keeps numbers that need 64 bits", async () => {
    const { run, source } = await read({ parquet });
    const [row] = rows(
      run,
      (at) => run.kinds[run.kind[at] as number] === "started" && run.nodes[run.node[at] as number] === "phone-1",
    );
    const { data } = await source.content(run.place[row as number] as number);
    assert.equal(data, '{"number":35902597112121345}');
  });

  test("says what ran", async () => {
    const { about } = await read({ parquet, manifest });
    assert.equal(about.manifest?.seed, "7");
    assert.match(about.manifest?.scenario ?? "", /^[0-9a-f]{64}$/);
    assert.match(about.manifest?.version ?? "", /^0\./);
    const large = new File(['{"seed": 18446744073709551615}'], "manifest.json");
    assert.equal((await read({ parquet, manifest: large })).about.manifest?.seed, "18446744073709551615");
  });

  test("knows what the nodes are, and which phone and procedure an event is about", async () => {
    const { run } = await read({ parquet });
    const roles = Object.fromEntries(run.nodes.map((node, at) => [node, run.roles[at]]));
    assert.deepEqual(roles, {
      ...{ amf: "function", ausf: "function", udm: "function", smf: "function", upf: "function" },
      ...{ internet: "function", timeline: "timeline", west: "gnb", east: "gnb" },
      ...{ "phone-1": "phone", "bus-1": "phone", "bus-2": "phone" },
    });
    assert.deepEqual(
      run.phones.map(({ node }) => run.nodes[node]),
      ["bus-1", "bus-2", "phone-1"],
    );
    const about = (name: string) =>
      new Set(
        rows(run, (at) => run.names[run.name[at] as number] === name).map(
          (at) => `${run.nodes[run.phone[at] as number]}: ${PROCEDURES[run.procedure[at] as number]}`,
        ),
      );
    // These run between functions of the core, and no column says for whom.
    assert.deepEqual(
      about("GenerateAuthData"),
      new Set(["phone-1: Registration", "bus-1: Registration", "bus-2: Registration"]),
    );
    assert.ok(about("PathSwitchRequest").has("bus-1: Handover"));
    assert.deepEqual(about("HeartbeatRequest"), new Set(["undefined: Heartbeat"]));
    // A handover of bus-1 makes the core notice that the session of phone-1 is lost.
    const closed = rows(
      run,
      (at) => run.names[run.name[at] as number] === "SessionClosed" && run.nodes[run.node[at] as number] === "phone-1",
    );
    assert.deepEqual(
      closed.map((at) => PROCEDURES[run.procedure[at] as number]),
      ["Session release"],
    );
  });
});

describe("a part of a run", () => {
  test("is a span of time", async () => {
    for (const table of [{ parquet }, { jsonl }]) {
      const { run } = await read(table, { span: { from: 7e9, to: 20e9 } });
      const inside = lines.map((line) => JSON.parse(line)).filter(({ time_ns: time }) => time >= 7e9 && time <= 20e9);
      assert.deepEqual(
        Array.from(run.id),
        inside.map(({ id }) => id),
      );
      assert.ok(run.cause.includes(-2), "Some causes are before it.");
    }
  });

  test("is what some phones do and what follows from it", async () => {
    const { run } = await read({ parquet }, { phones: ["phone-1"] });
    assert.deepEqual(
      run.phones.map(({ node }) => run.nodes[node]),
      ["phone-1"],
    );
    assert.ok(run.names.includes("GenerateAuthData"));
    await assert.rejects(read({ parquet }, { phones: ["phone-2"] }), /no event in this part/);
  });

  test("ends where the limit is", async () => {
    for (const table of [{ parquet }, { jsonl }]) {
      const { run, isCut } = await read(table, {}, 1000);
      assert.equal(run.count, 1000);
      assert.ok(isCut);
      assert.ok(!(await read(table, {}, lines.length)).isCut);
    }
  });
});

describe("a damaged recording", () => {
  const start = { id: 1, time_ns: 0, node: "amf", kind: "started" };

  test("opens as far as it was written", async () => {
    const cut = new File([(await jsonl.text()).slice(0, -10)], "events.jsonl");
    assert.equal((await read({ jsonl: cut })).run.count, lines.length - 1);
    const noEnd = new File([(await parquet.arrayBuffer()).slice(0, -100)], "events.parquet");
    const { about, run } = await read({ parquet: noEnd, jsonl, manifest: new File([""], "manifest.json") });
    assert.equal(run.count, lines.length);
    assert.equal(about.format, "JSONL");
    assert.equal(about.notes.length, 2);
    await assert.rejects(open({ name: "", parquet: noEnd }), /events\.parquet cannot be read/);
  });

  test("is refused if it is no table of events", async () => {
    await assert.rejects(read({ jsonl: new File([], "e.jsonl") }), /no event/);
    await assert.rejects(
      read({ jsonl: new File(["hello\nworld\n"], "e.jsonl") }),
      /Line 1 of e\.jsonl is not an event/,
    );
    await assert.rejects(read({ jsonl: text(start, start) }), /Two events have the number 1/);
    await assert.rejects(read({ jsonl: text({ ...start, time_ns: 5 }, { ...start, id: 2 }) }), /earlier than/);
    await assert.rejects(read({ jsonl: text({ ...start, time_ns: "5" }) }), /earlier than|no time/);
    await assert.rejects(read({ jsonl: text({ ...start, id: 1.5 }) }), /not the number of an event/);
    await assert.rejects(read({ jsonl: text({ ...start, node: { a: 1 } }) }), /no node/);
    await assert.rejects(read({ jsonl: text({ ...start, name: ["a"] }) }), /where a name should be/);
  });

  test("cannot make causes go in a circle", async () => {
    const { run } = await read({
      jsonl: text({ ...start, cause: 2 }, { ...start, id: 2, cause: 2 }, { ...start, id: 3, cause: 1 }),
    });
    assert.deepEqual(Array.from(run.cause), [-2, -2, 0]);
  });
});
