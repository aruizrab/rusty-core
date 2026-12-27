import assert from "node:assert/strict";
import { test } from "node:test";
import { pinch } from "./fingers.ts";

test("two fingers move the network with their middle and zoom with the way between them", () => {
  const other = { x: 100, y: 100 };
  assert.deepEqual(pinch(other, { x: 200, y: 100 }, { x: 300, y: 100 }), { x: 50, y: 0, by: 2 });
  assert.deepEqual(pinch(other, { x: 100, y: 300 }, { x: 100, y: 200 }), { x: 0, y: -50, by: 0.5 });
  const { by } = pinch(other, { x: 100, y: 100 }, { x: 101, y: 100 });
  assert.equal(by, 1, "fingers at the same place do not zoom without end");
});
