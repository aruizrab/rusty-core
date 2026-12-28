import assert from "node:assert/strict";
import { test } from "node:test";
import { nearest } from "./nearest.ts";
import type { Link, Mark } from "./network.ts";

const mark = (key: string, x: number, y: number) => ({ key, x, y }) as Mark;
const link = (a: number, b: number): Link => ({ key: `${a} ${b}`, a, b, on: [] });
const marks = [mark("left", 0, 0), mark("right", 200, 0), mark("low", 200, 60)];
const links = [link(0, 1), link(0, 2)];
const at = (x: number, y: number, reach = { mark: 22, line: 22 }) => {
  const { mark, link } = nearest({ x, y }, marks, links, reach);
  return mark?.key ?? link?.key;
};

test("a click between lines means the nearest one, whichever is drawn last", () => {
  assert.equal(at(100, 10), "0 1");
  assert.equal(at(100, 20), "0 2");
  assert.equal(at(100, -21), "0 1");
});

test("a click out of reach means nothing", () => {
  assert.equal(at(100, -23), undefined);
  assert.equal(at(-23, 0), undefined, "a line ends at its marks");
  assert.equal(at(100, -10, { mark: 0, line: 9 }), undefined);
});

test("a click next to a mark means the mark, although its lines are as near", () => {
  assert.equal(at(15, 0), "left");
  assert.equal(at(15, 0, { mark: 0, line: 9 }), "0 1");
});
