import assert from "node:assert/strict";
import { test } from "node:test";
import { load, open } from "./run/load.ts";
import { count, duration, seconds, sentence } from "./text.ts";

test("times have the digits that they need", () => {
  assert.equal(seconds(14_495_673_633), "14.495");
  assert.equal(seconds(14_495_673_633, 9), "14.495673633");
  assert.equal(seconds(20_050_000_000, 9), "20.050");
  assert.equal(seconds(3_600_000_000_000), "3,600.000");
});

test("lengths have the unit that fits", () => {
  const all = [0, 1500, 50e6, 999.6e6, 6e9, 59.96e9, 65e9, 3600e9, 7384e9].map(duration);
  assert.deepEqual(all, ["0 ns", "1.5 µs", "50 ms", "1 s", "6 s", "1 min", "1 min 5 s", "1 h", "2 h 3 min 4 s"]);
});

test("numbers agree with their words", () => {
  assert.equal(count(1, "event"), "1 event");
  assert.equal(count(2000, "event"), "2,000 events");
});

test("every event has a title, also without a name or without its message", async () => {
  const on = { peer: "gnb-1", interface: "n1" };
  const rows = [
    [{ kind: "started" }, "amf starts"],
    [{ kind: "sent", ...on, name: "Paging" }, "amf sends Paging to gnb-1"],
    [{ kind: "sent", ...on }, "amf sends Unreadable message to gnb-1"],
    [{ kind: "sent", interface: "n6" }, "amf sends IP packet to nobody"],
    [{ kind: "received", ...on, interface: "n2" }, "amf gets Message without a name from gnb-1"],
    [{ kind: "lost", ...on, name: "Paging" }, "Paging is for amf, which does not exist"],
    [{ kind: "timer_set", name: "Retry" }, "amf sets the timer Retry"],
    [{ kind: "timer_cancelled" }, "amf cancels a timer"],
    [{ kind: "timer_expired", name: "Retry" }, "The timer Retry of amf runs out"],
    [{ kind: "reported", name: "Overload" }, "amf reports Overload"],
    [{ kind: "measured", name: "Phones" }, "amf is measured: Phones"],
    [{ kind: "fault", name: "Crashed" }, "A fault strikes amf: Crashed"],
    [{ kind: "fault", name: "Dropped", cause: 1 }, "A fault strikes Paging of amf: Dropped"],
    [
      { kind: "fault", name: "Changed", cause: 99 },
      "A fault strikes a message of amf outside of the open part: Changed",
    ],
    [{ kind: "new_kind" }, "amf: new_kind New kind"],
  ] as const;
  const lines = rows.map(([event], id) => `${JSON.stringify({ id, time_ns: 0, node: "amf", ...event })}\n`);
  const { source } = await open({ name: "titles", jsonl: new File(lines, "events.jsonl") });
  const { run } = await load(source, {}, () => {});
  assert.deepEqual(
    rows.map((_, row) => sentence(run, row)),
    rows.map(([, title]) => title),
  );
});
