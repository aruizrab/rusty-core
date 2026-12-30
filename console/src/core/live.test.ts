import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, test } from "node:test";
import { create, fromBinary, toBinary } from "@bufbuild/protobuf";
import {
  ControlService,
  EventSchema,
  RunSchema,
  RunState,
  StreamEventsResponseSchema,
} from "../generated/rusty_core/control/v1alpha1/control_pb.js";
import { members } from "../run/json.ts";
import { LiveSource } from "../run/live.ts";
import { load, open } from "../run/load.ts";
import type { Row } from "../run/run.ts";
import type { Transport } from "./client.ts";
import { Live, type Sink } from "./live.ts";

const file = new File([await readFile(new URL("../../example/events.jsonl", import.meta.url))], "events.jsonl");
const events = (await file.text())
  .trimEnd()
  .split("\n")
  .map((line) => {
    const {
      id,
      cause,
      label,
      time_ns,
      node,
      peer,
      kind,
      timer,
      expires_ns,
      interface: on,
      name,
      octets,
    } = JSON.parse(line);
    const number = (key: string, value: unknown) => (value == null ? {} : { [key]: BigInt(value as number) });
    const text = (key: string, value: unknown) => (value == null ? {} : { [key]: value as string });
    const data = members(line).get("data");
    return create(EventSchema, {
      ...{ id: BigInt(id), timeNs: BigInt(time_ns), node, kind },
      ...number("cause", cause),
      ...number("label", label),
      ...number("timer", timer),
      ...number("expiresNs", expires_ns),
      ...text("peer", peer),
      ...text("interface", on),
      ...text("name", name),
      ...text("data", data),
      ...(octets != null && { octets: Uint8Array.from(Buffer.from(octets, "hex")) }),
    });
  });
const END = 60e9;

/** A core that plays the example, at once and as far as it is asked. */
class Example implements Transport {
  readonly place = "in a test";
  readonly asked: number[] = [];
  readonly #run = create(RunSchema, { run: "run-1", state: RunState.PAUSED, endNs: BigInt(END), seed: 7n });
  #wake = () => {};
  #failsAt: number;

  constructor(failsAt = Number.POSITIVE_INFINITY) {
    this.#failsAt = failsAt;
  }

  get events() {
    return events.filter(({ timeNs }) => timeNs <= this.#run.timeNs);
  }

  async call(name: string, request: Uint8Array) {
    const { method } = ControlService;
    if (name === "Hello") return toBinary(method.hello.output, create(method.hello.output, { version: "0.2.0+abc" }));
    if (name === "Play") {
      const { untilNs } = fromBinary(method.play.input, request);
      this.asked.push(Number(untilNs));
      if (Number(untilNs) > this.#failsAt) throw new Error("memory is full");
      this.#run.timeNs = untilNs as bigint;
      this.#run.events = BigInt(this.events.length);
      if (Number(untilNs) === END) this.#run.state = RunState.ENDED;
      this.#wake();
    }
    return toBinary(RunSchema, this.#run);
  }

  async *stream(_: string, __: Uint8Array, { signal }: { signal: AbortSignal }) {
    for (let cursor = 0; !signal.aborted; ) {
      const some = this.events.slice(cursor, cursor + 100);
      cursor += some.length;
      if (some.length > 0) {
        const answer = { events: some, cursor: BigInt(cursor) };
        yield toBinary(StreamEventsResponseSchema, create(StreamEventsResponseSchema, answer));
      } else {
        await new Promise<void>((resolve) => {
          this.#wake = resolve;
        });
      }
    }
  }

  close() {}
}

const sinkOf = (source: LiveSource): Sink => ({
  append: async (answer) => source.append(answer),
  cut: (events) => source.cut(events),
});

const none = {
  ...{ cause: undefined, label: undefined, peer: undefined, interface: undefined, name: undefined },
  ...{ timer: undefined, expiresNs: undefined, octets: undefined, data: undefined },
};

describe("a live run", () => {
  test("becomes the same run as its recording, piece by piece", async () => {
    const source = new LiveSource();
    const core = new Example();
    const live = await Live.start(core, { scenario: "" }, sinkOf(source));
    let before = 0;
    let steps = 0;
    for (; !live.isOver; steps++) {
      await live.goOn();
      const { run } = await load(source, {}, () => {});
      assert.equal(run.count, core.events.length, "all that the core did until then was read");
      assert.ok(run.count > before || live.isOver);
      assert.ok(run.goesOn);
      before = run.count;
    }
    assert.ok(steps > 2, "it does not run to the end at once");
    source.goesOn = false;
    const { run } = await load(source, {}, () => {});
    const opened = await open({ name: "example", jsonl: file });
    const { run: recorded } = await load(opened.source, {}, () => {});
    assert.deepEqual({ ...run, place: 0, content: 0 }, { ...recorded, place: 0, content: 0 });
    for (const row of [0, 100, run.count - 1]) {
      const [own, other] = [run.content[row], recorded.content[row]] as [number, number];
      assert.deepEqual(await source.content(own), await opened.source.content(other));
    }
    live.close();
  });

  test("keeps every octet and digit of many events, and what an event does not have", async () => {
    const source = new LiveSource();
    const large = 2n ** 64n - 1n;
    const all = Array.from({ length: 40_000 }, (_, at) => ({
      ...{ id: BigInt(at), timeNs: BigInt(at), node: `node-${at % 7}`, kind: "sent" },
      ...(at % 2 && {
        cause: BigInt(at - 1),
        peer: "",
        interface: "n2",
        octets: new Uint8Array(at === 1 ? 300_000 : at % 300).fill(at),
      }),
      ...(at % 3 && {
        label: 0n,
        timer: large,
        expiresNs: large - BigInt(at),
        name: `Name ${at}`,
        data: `${at % 5 ? "" : "\ufeff"}{"é":${at}}`,
      }),
    }));
    for (let from = 0; from < all.length; from += 700) {
      const some = { events: all.slice(from, from + 700), cursor: BigInt(from) };
      source.append(toBinary(StreamEventsResponseSchema, create(StreamEventsResponseSchema, some)));
    }
    assert.deepEqual([source.events, source.end], [40_000, 39_999]);
    const places = all.map((_, at) => at);
    const [octets, data] = [await source.octets(places), await source.data(places)];
    const rows: Row[] = [];
    await source.read({ from: 0, to: 1e9 }, { before() {}, add: (row) => rows.push(row) > 0 }, () => {});
    for (const [at, { id, timeNs, node, kind, ...event }] of all.entries()) {
      const { cause, label, peer, interface: on, name, timer, expiresNs } = { ...none, ...event };
      const small = (value: bigint | undefined) => (value === undefined ? value : Number(value));
      const numbers = { id: at, time: at, cause: small(cause), label: small(label) };
      assert.deepEqual(rows[at], { ...numbers, node, kind, peer, interface: on, name, place: at });
      assert.deepEqual([octets[at], data[at]], [event.octets, event.data]);
      const content = await source.content(at);
      assert.deepEqual(
        [content.id, content.cause, content.label],
        [id, cause, label].map((one) => one?.toString()),
      );
      assert.deepEqual(
        [content.timer, content.expires],
        [timer, expiresNs].map((one) => one?.toString()),
      );
      assert.deepEqual([content.octets, content.data], [event.octets, event.data]);
    }
    await assert.rejects(source.content(40_000), /no such event/);
  });

  test("forgets events, and takes others in their place", async () => {
    const answer = (from: number, to: number, word: string) => {
      const some = Array.from({ length: to - from }, (_, nth) => {
        const at = from + nth;
        const octets = new TextEncoder().encode(`${word} ${at}`.repeat(at % 4));
        return { id: BigInt(at), timeNs: BigInt(at), node: "amf", kind: "sent", name: word, octets };
      });
      return toBinary(StreamEventsResponseSchema, create(StreamEventsResponseSchema, { events: some }));
    };
    // The events are in blocks of 16,384.
    for (const cut of [0, 1, 16_383, 16_384, 16_385, 32_768, 39_999, 40_000]) {
      const source = new LiveSource();
      source.goesOn = false;
      source.append(answer(0, 40_000, "old"));
      source.cut(cut);
      assert.deepEqual([source.events, source.end, source.goesOn], [cut, Math.max(cut - 1, 0), cut < 40_000]);
      source.append(answer(cut, 41_000, "new"));
      const octets = await source.octets(Array.from({ length: 41_000 }, (_, at) => at));
      const wrong = octets.findIndex((own, at) => {
        const word = `${at < cut ? "old" : "new"} ${at}`.repeat(at % 4);
        return new TextDecoder().decode(own) !== word;
      });
      assert.equal(wrong, -1, `cut at ${cut}`);
      const { run } = await load(source, {}, () => {});
      assert.deepEqual([run.count, run.names[run.name[40_999] as number]], [41_000, "new"]);
    }
  });

  test("does not take a message for lost that is still on its way", async () => {
    const source = new LiveSource();
    const at = events.findIndex(({ kind }) => kind === "sent");
    const some = { events: events.slice(0, at + 1), cursor: BigInt(at + 1) };
    source.append(toBinary(StreamEventsResponseSchema, create(StreamEventsResponseSchema, some)));
    const { run } = await load(source, {}, () => {});
    assert.equal(run.message[at], -2);
  });

  test("says why the core cannot go on", async () => {
    const source = new LiveSource();
    const live = await Live.start(new Example(5e9), { scenario: "" }, sinkOf(source));
    await assert.rejects(async () => {
      while (!live.isOver) await live.goOn();
    }, /memory is full/);
    assert.ok(source.events > 0, "what happened until then is still there");
  });

  test("holds a core that is faster than the reader, before it forgets events", async (t) => {
    // This core does 20,000 events between two questions, and 1,000 of them are read in the same time.
    const { method } = ControlService;
    const run = create(RunSchema, { run: "1", state: RunState.PAUSED, endNs: 1_000_000_000_000n });
    let [read, most] = [0, 0];
    const core: Transport = {
      place: "in a test",
      async call(name, request) {
        if (name === "Hello") return toBinary(method.hello.output, create(method.hello.output, { version: "1" }));
        if (name === "Play") {
          run.state = RunState.PLAYING;
          run.timeNs = fromBinary(method.play.input, request).untilNs as bigint;
        } else if (name === "Pause") run.state = RunState.PAUSED;
        if (run.state === RunState.PLAYING) {
          run.events += 20_000n;
          if (run.events >= 1_000_000n) run.state = RunState.ENDED;
        }
        most = Math.max(most, Number(run.events) - read);
        return toBinary(RunSchema, run);
      },
      async *stream(_, __, { signal }) {
        while (!signal.aborted) {
          await new Promise((resolve) => setTimeout(resolve, 1));
          read = Math.min(read + 1_000, Number(run.events));
          yield new Uint8Array();
        }
      },
      close() {},
    };
    const live = await Live.start(
      core,
      { scenario: "" },
      { append: async () => ({ cursor: read, dropped: 0 }), cut() {} },
    );
    t.after(() => live.close());
    await live.goOn();
    assert.ok(read <= 40_000, `${read} events before the first can be shown`);
    while (!live.isOver) await live.goOn();
    assert.equal(read, 1_000_000, "all of them were read");
    assert.ok(most <= 100_000, `${most} events waited`);
  });

  test("says what ran", async () => {
    const live = await Live.start(
      new Example(),
      { scenario: "" },
      { append: async () => ({ cursor: 0, dropped: 0 }), cut() {} },
    );
    assert.deepEqual([live.manifest.version, live.manifest.commit, live.manifest.seed], ["0.2.0+abc", "abc", "7"]);
  });
});
