import assert from "node:assert/strict";
import { test } from "node:test";
import { count, duration, seconds } from "./text.ts";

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
