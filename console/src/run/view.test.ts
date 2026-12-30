import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, test } from "node:test";
import { signal } from "@preact/signals";
import { nextToFollow, Play } from "../canvas/play.ts";
import { sentence } from "../text.ts";
import { PROCEDURES } from "./derive.ts";
import { load, open } from "./load.ts";
import { kindNumber, NONE, OUTSIDE } from "./run.ts";
import {
  answersLostBefore,
  causesOf,
  effectsOf,
  endOfLost,
  type Filter,
  firstToFollow,
  groupsIn,
  histogram,
  lineOf,
  lostBefore,
  neverArrived,
  proceduresIn,
  show,
  spanOf,
  withRepeats,
} from "./view.ts";

const parquet = new File([await readFile(new URL("../../example/events.parquet", import.meta.url))], "events.parquet");
const { source } = await open({ name: "example", parquet });
const { run } = await load(source, {}, () => {});
const node = (name: string) => run.nodes.indexOf(name);
const all: Filter = {
  phone: undefined,
  groups: new Set(),
  procedure: undefined,
  from: 0,
  to: Number.POSITIVE_INFINITY,
  routine: false,
};
const phone1: Filter = { ...all, phone: node("phone-1") };
const said = (filter: Filter) =>
  Array.from(show(run, filter).lines, (row) => (row === NONE ? "~" : sentence(run, row)));
const find = (text: string) => {
  const row = Array.from({ length: run.count }, (_, at) => at).find((at) => sentence(run, at) === text);
  assert.ok(row !== undefined, text);
  return row;
};

describe("the list", () => {
  test("follows one phone through the network, in order", () => {
    assert.deepEqual(said(phone1).slice(0, 4), [
      "A step of the scenario begins",
      "timeline sends Register to phone-1",
      "phone-1 sends RegistrationRequest to west",
      "west sends InitialUeMessage to amf",
    ]);
    assert.ok(!said(phone1).some((line) => line.includes("bus-")));
  });

  test("has a line for a long silence, with what is hidden in it", () => {
    const { lines, hidden, events } = show(run, phone1);
    const at = lines.indexOf(NONE);
    assert.equal(sentence(run, lines[at - 1] as number), "A fault strikes DownlinkNasTransport of amf: Dropped");
    assert.equal(sentence(run, lines[at + 1] as number), "The timer Authentication of amf runs out");
    // One timer set and one cancelled.
    assert.equal(hidden[at], 2);
    assert.equal(events, lines.filter((row) => row !== NONE).length);
    for (const [line, row] of lines.entries()) {
      if (row === NONE || lines[line - 1] === NONE || line === 0) continue;
      assert.ok((run.time[row] as number) - (run.time[lines[line - 1] as number] as number) < 1e9);
    }
  });

  test("hides routine events unless they are wanted", () => {
    const routine = "smf sends HeartbeatRequest to upf";
    assert.ok(!said(all).includes(routine));
    assert.ok(said({ ...all, routine: true }).includes(routine));
    assert.ok(said({ ...all, routine: true }).includes("bus-1 reports Measured"));
  });

  test("filters by interface, procedure and time", () => {
    assert.deepEqual(
      new Set(
        Array.from(show(run, { ...all, groups: new Set(["Xn"]) }).lines)
          .filter((row) => row !== NONE)
          .map((row) => run.interfaces[run.interface[row] as number]),
      ),
      new Set(["xn"]),
    );
    const release = said({ ...phone1, procedure: PROCEDURES.indexOf("Deregistration") });
    assert.equal(release[0], "timeline sends Deregister to phone-1");
    assert.ok(!release.includes("~"));
    const late = show(run, { ...all, from: 20e9, to: 20.05e9 }).lines;
    assert.equal(run.time[late[0] as number], 20e9);
    assert.equal(run.time[late.at(-1) as number], 20.05e9);
  });

  test("shows a late arrival as an event of its own", () => {
    const lines = said({ ...phone1, groups: new Set(["N4"]) });
    assert.deepEqual(lines.slice(0, 2), [
      "smf sends SessionEstablishmentRequest to upf",
      "upf gets SessionEstablishmentRequest from smf",
    ]);
  });

  test("finds the line of each row", () => {
    const shown = show(run, phone1);
    for (const [line, row] of shown.lines.entries()) if (row !== NONE) assert.equal(lineOf(shown, row), line);
    assert.equal(lineOf(shown, find("bus-1 sends RegistrationRequest to west")), NONE);
    assert.equal(lineOf(show(run, { ...all, from: 1e15 }), 0), NONE);
  });

  test("offers only filters that let something through", () => {
    for (const group of groupsIn(run, phone1.phone)) {
      assert.ok(show(run, { ...phone1, groups: new Set([group]), routine: true }).events > 0, group);
    }
    for (const procedure of proceduresIn(run, phone1.phone)) {
      assert.ok(show(run, { ...phone1, procedure, routine: true }).events > 0, PROCEDURES[procedure]);
    }
    assert.ok(!groupsIn(run, phone1.phone).includes("Xn"));
  });

  test("agrees with the bars above it", () => {
    const counts = histogram(run, phone1, 50);
    assert.equal(
      counts.reduce((sum, bar) => sum + bar),
      show(run, phone1).events,
    );
    assert.deepEqual(spanOf(run), { start: 0, end: 48e9 });
  });
});

describe("what is shown first", () => {
  const { fault, sent } = kindNumber;
  /** Events of phones, and with `NONE` those that are about none. */
  const of = (...events: [kind: number, phone: number][]) => ({
    ...run,
    kind: Int16Array.from(events, ([kind]) => kind),
    phone: Int32Array.from(events, ([, phone]) => phone),
    phones: [3, 4, 5].map((node) => ({ node, messages: 9, faults: 0 })),
  });

  test("is the phone that the first fault strikes", () => {
    assert.equal(firstToFollow(of([sent, 3], [fault, NONE], [fault, 5], [fault, 4])), 5);
  });

  test("is the whole network if faults strike no phone", () => {
    assert.equal(firstToFollow(of([sent, 3], [fault, NONE])), undefined);
  });

  test("is the first phone if nothing goes wrong", () => {
    assert.equal(firstToFollow(of([sent, 4])), 3);
    assert.equal(firstToFollow({ ...of([sent, 4]), phones: [] }), undefined);
  });

  test("changes in a live run only with its first fault, and for those who wait for one or have not begun", () => {
    const [before, after] = [of([sent, 3]), of([sent, 3], [fault, 5])];
    const rows = signal(Int32Array.of(0));
    const next = (does: (player: Play) => void, [from, to] = [before, after]) => {
      const player = new Play(before, rows, undefined, { isLive: true });
      does(player);
      return nextToFollow(from, to, player);
    };
    assert.deepEqual(
      next(() => {}),
      { node: 5 },
    );
    assert.deepEqual(
      next(() => {}, [before, of([sent, 3], [fault, NONE])]),
      { node: undefined },
    );
    const looks = (player: Play) => {
      player.goTo(0);
      player.runUntil("trouble");
    };
    assert.deepEqual(next(looks), { node: 5 });
    for (const does of [
      (player: Play) => player.goTo(0),
      (player: Play) => player.play(),
      (player: Play) => player.stepOn(),
      (player: Play) => {
        player.goTo(0);
        player.runUntil("timer");
      },
    ])
      assert.equal(next(does), undefined);
    for (const does of [() => {}, looks]) {
      assert.equal(next(does, [after, of([sent, 3], [fault, 5], [fault, 4])]), undefined);
      assert.equal(next(does, [before, of([sent, 3], [sent, 4])]), undefined);
    }
  });
});

test("the cross of a lost message is next to its receiver, and never at another node", () => {
  for (const lanes of [2, 3, 5, 12]) {
    const lane = 100 / lanes;
    const x = (at: number) => (at + 0.5) * lane;
    for (let from = 0; from < lanes; from++) {
      for (let to = 0; to < lanes; to++) {
        if (from === to) continue;
        const place = endOfLost(x(from), x(to), lane) / lane;
        // Whole numbers are between two nodes.
        assert.ok(Math.abs(place - Math.round(place)) < 1e-9, `${from} to ${to} of ${lanes}`);
        assert.equal(Math.round(place), to > from ? to : to + 1);
      }
    }
  }
});

describe("why something happened", () => {
  test("leads back to the first cause", () => {
    const { rows, isComplete } = causesOf(run, find("udm sends GenerateAuthDataResponse to ausf"));
    assert.deepEqual(
      rows.map((row) => sentence(run, row)),
      [
        "ausf sends GenerateAuthData to udm",
        "amf sends Authenticate to ausf",
        "west sends InitialUeMessage to amf",
        "phone-1 sends RegistrationRequest to west",
        "timeline sends Register to phone-1",
        "A step of the scenario begins",
      ],
    );
    assert.ok(isComplete);
  });

  test("names the message that never arrived when a timer runs out", () => {
    const lost = lostBefore(run, find("The timer Authentication of amf runs out"));
    assert.deepEqual(
      lost.map((row) => sentence(run, row)),
      ["amf sends DownlinkNasTransport to west"],
    );
    assert.deepEqual(lostBefore(run, find("The timer Burst of bus-1 runs out")), []);
  });

  test("takes what comes again and again as one", () => {
    const [set, expired, sent] = [kindNumber.timer_set, kindNumber.timer_expired, kindNumber.sent];
    // The kind, node and name of each row.
    const lengths = (...rows: [kind: number, node: number, name: number, peer?: number][]) => {
      const [kind, node, name, peer] = [0, 1, 2, 3].map((at) => Int32Array.from(rows, (row) => row[at] ?? NONE));
      const all = Array.from(rows, (_, row) => row);
      const parts = withRepeats({ ...run, kind, node, name, peer } as unknown as typeof run, all);
      assert.deepEqual(
        parts.flatMap((part) => part.rows),
        all,
      );
      return parts.map((part) => part.rows.length);
    };
    const [on, off] = [
      [set, 1, 1],
      [expired, 1, 1],
    ] as [[number, number, number], [number, number, number]];
    const other = [sent, 3, 1] as [number, number, number];
    assert.deepEqual(lengths(other, off, on, off, on, off, on, off, other), [1, 7, 1]);
    // Too few, another node, and another timer.
    assert.deepEqual(lengths(off, on, off, on, off), [1, 1, 1, 1, 1]);
    assert.deepEqual(lengths(off, on, off, on, off, on, [expired, 2, 1], [set, 2, 1]), [6, 1, 1]);
    assert.deepEqual(lengths(off, on, off, on, off, on, [expired, 1, 2], [set, 1, 2]), [6, 1, 1]);
    // A heartbeat, with what is sent in between.
    const beat = [[sent, 1, 5, 2], [sent, 2, 6, 1], off, on] as (typeof other)[];
    assert.deepEqual(lengths(...beat, ...beat, ...beat, ...beat.slice(0, 1), other), [13, 1]);
    assert.deepEqual(lengths(...beat, ...beat, other), Array(9).fill(1));
    assert.deepEqual(
      lengths(...[2, 3, 4, 5].map((peer) => [sent, 1, 1, peer] as unknown as typeof other)),
      [1, 1, 1, 1],
    );
    assert.deepEqual(lengths(other, other, other), [1, 1, 1]);
    assert.deepEqual(lengths(other, other, other, other), [4]);
    assert.deepEqual(lengths(), []);
  });

  test("names the lost answer to what was sent, but nothing after the node had one", async () => {
    // gnb-1 asks twice. The first answer is lost. The second one arrives, and what gnb-1 then causes is lost.
    const sent = (id: number, cause: number, node: string, peer: string, name: string) =>
      ({ id, cause, node, peer, name, kind: "sent", interface: "n2" }) as const;
    const arrives = (id: number, cause: number, node: string) => ({ id, cause, node, kind: "received" });
    const drop = (id: number, cause: number) => ({ id, cause, node: "amf", kind: "fault", name: "Dropped" });
    const timer = (id: number, cause: number, kind: string) => ({ id, cause, node: "gnb-1", kind, name: "Retry" });
    const events = [
      { id: 0, node: "gnb-1", kind: "started" },
      ...[sent(1, 0, "gnb-1", "amf", "Ask"), timer(2, 0, "timer_set"), arrives(3, 1, "amf")],
      ...[sent(4, 3, "amf", "smf", "Look"), drop(5, 4)],
      ...[sent(6, 3, "amf", "gnb-1", "Answer"), drop(7, 6)],
      timer(8, 2, "timer_expired"),
      ...[sent(9, 8, "gnb-1", "amf", "Ask"), timer(10, 8, "timer_set"), arrives(11, 9, "amf")],
      ...[sent(12, 11, "amf", "gnb-1", "Answer"), arrives(13, 12, "gnb-1")],
      ...[sent(14, 13, "gnb-1", "amf", "Done"), arrives(15, 14, "amf")],
      ...[sent(16, 15, "amf", "gnb-1", "Thanks"), drop(17, 16)],
      timer(18, 10, "timer_expired"),
      { id: 19, node: "smf", kind: "reported", name: "Up" },
    ];
    const lines = events.map((event) => `${JSON.stringify({ time_ns: event.id >= 8 ? 1 : 0, ...event })}\n`);
    const { source } = await open({ name: "answers", jsonl: new File(lines, "events.jsonl") });
    const { run } = await load(source, {}, () => {});
    assert.deepEqual([...answersLostBefore(run, 8)], [6]);
    assert.deepEqual(lostBefore(run, 8), []);
    assert.deepEqual(answersLostBefore(run, 18), []);
    assert.deepEqual(answersLostBefore(run, 6), []);
  });

  for (const kind of ["fault", "step", "limit"] as const) {
    test(`follows a message through a ${kind} under way`, async () => {
      // The request is late, and so is the first answer. The second answer is lost.
      const under = (id: number, cause: number, node: string, name = "Delayed") =>
        ({ id, cause, node, kind, name, octets: "02" }) as const;
      const events = [
        { id: 0, node: "gnb-1", kind: "started" },
        { id: 1, cause: 0, node: "gnb-1", peer: "amf", kind: "sent", interface: "n2", name: "Ask", octets: "01" },
        { id: 2, cause: 0, node: "gnb-1", kind: "timer_set", name: "Retry" },
        under(3, 1, "gnb-1"),
        under(4, 3, "gnb-1", "Changed"),
        { id: 5, cause: 4, node: "amf", peer: "gnb-1", kind: "received", interface: "n2", name: "Ask" },
        { id: 6, cause: 5, node: "amf", peer: "gnb-1", kind: "sent", interface: "n2", name: "Late", octets: "03" },
        under(7, 6, "amf"),
        { id: 8, cause: 5, node: "amf", peer: "gnb-1", kind: "sent", interface: "n2", name: "Lost", octets: "04" },
        under(9, 8, "amf", "Dropped"),
        { id: 10, cause: 2, node: "gnb-1", kind: "timer_expired", name: "Retry" },
        { id: 11, cause: 7, node: "gnb-1", peer: "amf", kind: "received", interface: "n2", name: "Late" },
      ];
      const lines = events.map((event) => `${JSON.stringify({ time_ns: event.id > 2 ? event.id : 0, ...event })}\n`);
      const { source } = await open({ name: "under way", jsonl: new File(lines, "events.jsonl") });
      const { run } = await load(source, {}, () => {});
      assert.deepEqual([...answersLostBefore(run, 10)], [8]);
      assert.deepEqual(lostBefore(run, 10), []);
      assert.deepEqual([run.message[1], run.message[6], run.message[8]], [5, 11, NONE]);
      const contents = await Promise.all([5, 11].map((row) => source.content(run.content[row] as number)));
      assert.deepEqual(
        contents.map(({ octets }) => [...(octets ?? [])]),
        [[2], [3]],
      );
      // Up to there, the late answer can still arrive, and so can the rest of a message of which a limit dropped a part.
      const part = await load(source, { span: { from: 0, to: 10 } }, () => {}, undefined, 0);
      assert.deepEqual([part.run.message[6], part.run.message[8]], [OUTSIDE, kind === "limit" ? OUTSIDE : NONE]);
    });
  }

  test("says that a message never arrived that a limit gave back", async () => {
    const events = [
      { id: 0, node: "gnb-1", kind: "started" },
      { id: 1, node: "phone-1", kind: "started" },
      {
        id: 2,
        cause: 0,
        node: "gnb-1",
        peer: "phone-1",
        kind: "sent",
        interface: "radio",
        name: "Setup",
        octets: "01",
      },
      { id: 3, cause: 2, node: "gnb-1", kind: "limit", name: "Returned" },
      { id: 4, cause: 3, node: "gnb-1", peer: "phone-1", kind: "received", interface: "radio", name: "NotSent" },
      { id: 5, node: "gnb-1", kind: "reported", name: "Up" },
    ];
    const lines = events.map((event) => `${JSON.stringify({ time_ns: event.id, ...event })}\n`);
    const { source } = await open({ name: "returned", jsonl: new File(lines, "events.jsonl") });
    const { run } = await load(source, {}, () => {});
    assert.ok(neverArrived(run, 2));
    assert.equal((await source.content(run.content[4] as number)).octets, undefined);
    // It is known before the run ends.
    const part = await load(source, { span: { from: 0, to: 4 } }, () => {}, undefined, 0);
    assert.ok(neverArrived(part.run, 2));
  });

  test("goes forward too", () => {
    const { rows, more } = effectsOf(run, find("phone-1 sends RegistrationRequest to west"), 1);
    assert.deepEqual(
      rows.map((row) => sentence(run, row)),
      ["west sends InitialUeMessage to amf"],
    );
    assert.equal(more, 1);
  });

  test("says if the cause is outside of the open part", async () => {
    const part = await load(source, { span: { from: 7e9, to: 8e9 } }, () => {});
    assert.ok(!causesOf(part.run, 0).isComplete);
  });
});
