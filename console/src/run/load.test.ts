import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, test } from "node:test";
import { PROCEDURES } from "./derive.ts";
import type { Dataset } from "./files.ts";
import { openJsonl } from "./jsonl.ts";
import { load, open, type Part } from "./load.ts";
import type { Run } from "./run.ts";
import { answersLostBefore, effectsOf, lostBefore, neverArrived, show } from "./view.ts";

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
    const { place: places, content: _, ...run } = one.run;
    const { place: otherPlaces, content: __, ...otherRun } = other.run;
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
    assert.ok(![...about("Associate")].some((what) => /^(bus|phone)/.test(what)));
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

  test("has phones that sent nothing in it", async () => {
    for (const table of [{ parquet }, { jsonl }]) {
      const { run } = await read(table, { span: { from: 30.6e9, to: 31.9e9 } });
      const used = new Set(run.interface);
      assert.ok(!used.has(run.interfaces.indexOf("n1")) && !used.has(run.interfaces.indexOf("radio")));
      assert.deepEqual(
        run.phones.map(({ node }) => run.nodes[node]),
        ["bus-1", "bus-2"],
      );
    }
  });

  test("names phones that are not in it, and finds others in any spelling", async () => {
    const { run, notes } = await read({ parquet }, { phones: ["Phone-1", "nobody"] });
    assert.equal(run.phones.length, 1);
    assert.deepEqual(notes, ["There is no phone nobody in it."]);
  });

  test("of time shows each phone just as the whole run does", async () => {
    for (const table of [{ parquet }, { jsonl }]) {
      const { source, run: whole } = await read(table);
      for (const span of [
        { from: 7e9, to: 20e9 },
        { from: 20.02e9, to: 30e9 },
        { from: 39.7e9, to: 48e9 },
      ]) {
        const { run, notes } = await load(source, { span }, () => {});
        assert.deepEqual(notes, []);
        const said = (from: Run) =>
          rows(from, (row) => (from.time[row] as number) >= span.from && (from.time[row] as number) <= span.to).map(
            (row) => [from.id[row], from.phone[row], from.procedure[row], from.idle[row], from.content[row]],
          );
        assert.deepEqual(said(run), said(whole));
        assert.ok(rows(run, (row) => run.cause[row] === -2 && (run.phone[row] as number) >= 0).length > 0);
        const inList = (from: Run, phone: number) => {
          const all = { groups: new Set<never>(), procedure: undefined, routine: false };
          const { lines } = show(from, { ...all, phone, ...span });
          return Array.from(lines).flatMap((row) => (row < 0 ? [] : [from.id[row]]));
        };
        for (const { node } of run.phones) assert.deepEqual(inList(run, node), inList(whole, node));
      }
      // More events than can be in memory: only what is in the span is known.
      const part = await load(source, { span: { from: 20.02e9, to: 30e9 } }, () => {}, 4000, 1000);
      assert.match(part.notes.join(), /can lack its phone and procedure/);
      assert.ok(part.run.content.includes(-2));
      assert.deepEqual((await load(source, { span: { from: 0, to: 9e9 } }, () => {}, 4000, 1000)).notes, []);
    }
  });

  test("shows some phones just as the whole run does", async () => {
    for (const table of [{ parquet }, { jsonl }]) {
      const { run: whole } = await read(table);
      for (const name of ["phone-1", "bus-1", "bus-2"]) {
        const { run } = await read(table, { phones: [name] });
        assert.deepEqual(
          run.phones,
          whole.phones.filter(({ node }) => whole.nodes[node] === name),
        );
        const own = (from: Run) => rows(from, (row) => from.nodes[from.phone[row] as number] === name);
        const said = (from: Run) => {
          const id = (row: number) => (row >= 0 ? from.id[row] : row);
          return own(from).map((row) => [
            ...[from.id[row], id(from.cause[row] as number), id(from.label[row] as number)],
            ...[id(from.message[row] as number), from.procedure[row], from.idle[row], from.place[row]],
            ...effectsOf(from, row, 1000).rows.map(id),
            ...[...lostBefore(from, row), ...answersLostBefore(from, row)].map(id),
            effectsOf(from, row, 0).isComplete,
          ]);
        };
        assert.deepEqual(said(run), said(whole));
        // Whatever else is there explains these, back to the first cause.
        assert.ok(run.count < whole.count && !run.cause.includes(-2));
        const ids = new Set(run.id);
        assert.deepEqual(
          rows(run, (row) => neverArrived(run, row)).map((row) => run.id[row]),
          rows(whole, (row) => ids.has(whole.id[row] as number) && neverArrived(whole, row)).map(
            (row) => whole.id[row],
          ),
        );
      }
    }
  });

  test("does not take a message for lost that could arrive after it", async () => {
    const { source, run: whole } = await read({ parquet });
    const never = new Set(rows(whole, (row) => neverArrived(whole, row)).map((row) => whole.id[row]));
    assert.ok(never.size > 0);
    const check = ({ run }: { run: Run }) => {
      const lost = rows(run, (row) => neverArrived(run, row)).map((row) => run.id[row]);
      assert.deepEqual(
        lost.filter((id) => !never.has(id)),
        [],
      );
      return lost.length;
    };
    // The delay of a message begins in it.
    assert.equal(check(await load(source, { span: { from: 7e9, to: 20e9 } }, () => {})), 0);
    assert.equal(check(await load(source, { span: { from: 0, to: 20e9 } }, () => {})), 1);
    for (let limit = 7; limit < whole.count; limit += 37) {
      check(await load(source, {}, () => {}, limit));
      check(await load(source, { phones: ["phone-1"] }, () => {}, limit));
    }
  });

  test("says that an event can have led to more than it shows", async () => {
    const { source, run: whole } = await read({ parquet });
    const rowOf = new Map(Array.from(whole.id, (id, row) => [id, row]));
    const effects = Array.from(whole.id, (_, row) => effectsOf(whole, row, 1000).rows.length);
    let shorter = 0;
    const parts: [Part, number][] = [
      [{ span: { from: 35e9, to: 39.8e9 } }, 4000],
      [{ phones: ["bus-1"] }, 409],
      [{ phones: ["bus-1"] }, 4000],
      [{}, 1000],
    ];
    for (const [part, limit] of parts) {
      const { run } = await load(source, part, () => {}, limit);
      for (let row = 0; row < run.count; row++) {
        const { rows: found, isComplete } = effectsOf(run, row, 1000);
        if (found.length === effects[rowOf.get(run.id[row] as number) as number]) continue;
        shorter += 1;
        assert.ok(!isComplete);
      }
    }
    assert.ok(shorter > 0);
  });

  test("of phones needs one of them, and a run that is not too large", async () => {
    await assert.rejects(read({ parquet }, { phones: ["phone-2", "x"] }), /There is no phone phone-2, x in this run/);
    const { source } = await open({ name: "example", parquet });
    await assert.rejects(
      load(source, { phones: ["phone-1"] }, () => {}, 4000, 1000),
      /up to 1,000 events/,
    );
    const { run, isCut } = await load(source, { phones: ["phone-1"] }, () => {}, 100);
    assert.ok(isCut);
    assert.equal(run.count, 100);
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

test("a report that no phone led to says the phone by its number", async () => {
  const setup = { id: 3, time_ns: 1, node: "gnb", peer: "amf", kind: "sent", interface: "n2", name: "NgSetupRequest" };
  const lost = { id: 5, time_ns: 2, node: "gnb", kind: "reported", name: "PhoneReleased" };
  const sent = { id: 4, time_ns: 1, node: "b", peer: "gnb", kind: "sent", interface: "n1" };
  // As floating point, these two are the same.
  const jsonl = new File(
    [
      '{"id":1,"time_ns":0,"node":"a","kind":"started","data":{"number":35902597112121345}}\n',
      '{"id":2,"time_ns":0,"node":"b","kind":"started","data":{"number":35902597112121346}}\n',
      ...[setup, { ...sent, id: 4 }, { ...sent, id: 5, node: "a" }].map((event) => `${JSON.stringify(event)}\n`),
      `${JSON.stringify({ ...lost, id: 6 }).slice(0, -1)},"data":{"phone":35902597112121346}}\n`,
      `${JSON.stringify({ ...lost, id: 7 }).slice(0, -1)},"data":{"phone":7}}\n`,
    ],
    "events.jsonl",
  );
  for (const span of [
    { from: 0, to: 9 },
    { from: 1, to: 9 },
  ]) {
    const { run } = await read({ jsonl }, { span });
    assert.deepEqual(
      Array.from(run.phone.slice(-2), (phone) => run.nodes[phone]),
      ["b", undefined],
    );
  }
});

describe("a damaged recording", () => {
  const start = { id: 1, time_ns: 0, node: "amf", kind: "started" };

  test("names the event of which the octets are not hexadecimal", async () => {
    const source = await openJsonl(text(start, { ...start, id: 7, octets: "0g" }));
    const second = JSON.stringify(start).length + 1;
    await assert.rejects(source.octets([0, second]), /octets of event 7 are not hexadecimal/);
  });

  test("opens as far as it was written", async () => {
    const cut = new File([(await jsonl.text()).slice(0, -10)], "events.jsonl");
    const { run: short, notes } = await read({ jsonl: cut });
    assert.equal(short.count, lines.length - 1);
    assert.match(notes.join(), /cut short/);
    assert.deepEqual((await read({ jsonl })).notes, []);
    const noEnd = new File([(await parquet.arrayBuffer()).slice(0, -100)], "events.parquet");
    const { about, run } = await read({ parquet: noEnd, jsonl, manifest: new File([""], "manifest.json") });
    assert.equal(run.count, lines.length);
    assert.equal(about.format, "JSONL");
    assert.equal(about.notes.length, 2);
    await assert.rejects(open({ name: "", parquet: noEnd }), /events\.parquet is damaged/);
  });

  test("says if it is not finished, or newer than the console", async () => {
    const empty = new File([], "events.parquet");
    assert.match((await read({ parquet: empty, jsonl })).about.notes.join(), /still empty/);
    await assert.rejects(read({ parquet: empty }), /still empty/);
    const newer = [{ format: 2 }, { format: 1, tables: { schema: 3 } }];
    for (const says of newer) {
      const { about } = await read({ parquet, manifest: new File([JSON.stringify(says)], "manifest.json") });
      assert.match(about.notes.join(), /newer version/);
    }
    assert.deepEqual((await read({ parquet, manifest })).about.notes, []);
    assert.deepEqual((await read({ jsonl, manifest })).about.notes, []);
    // Cut right after a line, so that every line is whole.
    const lines = (await jsonl.text()).split("\n").slice(0, 100);
    const cut = new File([`${lines.join("\n")}\n`], "events.jsonl");
    assert.match(
      (await read({ jsonl: cut, manifest })).about.notes.join(),
      /not have the size that manifest\.json says/,
    );
    assert.equal((await read({ parquet })).source.schema, 2);
    const { about, source } = await read({ parquet });
    const after = { from: about.end + 1, to: about.end + 2 };
    for (const searched of [undefined, 1]) {
      await assert.rejects(
        load(source, { span: after }, () => {}, undefined, searched),
        /no event in this part of the run/,
      );
    }
  });

  test("is refused if it is no table of events", async () => {
    await assert.rejects(read({ jsonl: new File([], "e.jsonl") }), /no event/);
    await assert.rejects(
      read({ jsonl: new File(["hello\nworld\n"], "e.jsonl") }),
      /Line 1 of e\.jsonl is not an event/,
    );
    await assert.rejects(read({ jsonl: text(start, start) }), /Two events have the number 1/);
    await assert.rejects(read({ jsonl: text({ ...start, time_ns: 5 }, { ...start, id: 2 }) }), /earlier than/);
    await assert.rejects(read({ jsonl: text({ ...start, time_ns: "5" }) }), /does not say when it happened/);
    await assert.rejects(
      read({ jsonl: new File(['{"id":1,"time_ns":1e999,"node":"a","kind":"b"}\n'], "e.jsonl") }),
      /does not say when it happened/,
    );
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
