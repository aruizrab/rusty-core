import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { Hand, pinch } from "./fingers.ts";

const at = (x: number, y = 0) => ({ x, y });

test("two fingers move the network with their middle and zoom with the way between them", () => {
  const other = at(100, 100);
  assert.deepEqual(pinch(other, at(200, 100), at(300, 100)), { x: 50, y: 0, by: 2 });
  assert.deepEqual(pinch(other, at(100, 300), at(100, 200)), { x: 0, y: -50, by: 0.5 });
  const { by } = pinch(other, at(100, 100), at(101, 100));
  assert.equal(by, 1, "fingers at the same place do not zoom without end");
});

describe("a hand", () => {
  test("moves a mark or the view, but not for a click that trembles", () => {
    const hand = new Hand();
    hand.down(1, at(0), true, "node amf");
    assert.equal(hand.move(1, at(3), false), undefined);
    assert.equal(hand.isMoving, false);
    assert.deepEqual(hand.move(1, at(10), false), { is: "drag", key: "node amf", x: 10, y: 0 });
    assert.deepEqual(hand.move(1, at(11), false), { is: "drag", key: "node amf", x: 1, y: 0 });
    hand.up(1);
    assert.equal(hand.isMoving, true, "the click that follows is none");
    assert.equal(hand.move(1, at(50), false), undefined);
    hand.down(1, at(0), true, undefined);
    assert.equal(hand.isMoving, false);
    assert.deepEqual(hand.move(1, at(10), false), { is: "drag", key: undefined, x: 10, y: 0 });
  });

  test("with two fingers moves no mark, and goes on with the one that stays", () => {
    const hand = new Hand();
    hand.down(1, at(0), true, "node amf");
    hand.down(2, at(100), false, "node smf");
    hand.down(3, at(500), false, undefined);
    assert.deepEqual(hand.pointers, [1, 2], "a third one does nothing");
    assert.deepEqual(hand.move(2, at(200), false), { is: "pinch", x: 50, y: 0, by: 2, middle: at(100) });
    hand.up(1);
    assert.deepEqual(hand.move(2, at(210), false), { is: "drag", key: undefined, x: 10, y: 0 });
  });

  test("forgets fingers that nobody saw leave", () => {
    const hand = new Hand();
    hand.down(1, at(0), true, undefined);
    hand.down(2, at(100), false, undefined);
    hand.down(3, at(0), true, "node amf");
    assert.deepEqual(hand.pointers, [3]);
    assert.equal(hand.isMoving, false);
    assert.deepEqual(hand.move(3, at(10), false), { is: "drag", key: "node amf", x: 10, y: 0 });
  });

  test("leaves a finger that goes up or down to the page, until the page would have taken it", () => {
    const hand = new Hand();
    hand.down(1, at(0), true, undefined);
    assert.equal(hand.move(1, at(10, 10), true), undefined);
    assert.equal(hand.move(1, at(20, 19), true), undefined, "the page takes it only after this");
    assert.deepEqual(hand.move(1, at(30, 28), true), { is: "drag", key: undefined, x: 30, y: 28 });
    hand.down(2, at(0), true, undefined);
    for (const y of [30, 60, 90])
      assert.equal(hand.move(2, at(y - 1, y), true), undefined, "this is for the page alone");
    assert.deepEqual(
      hand.move(2, at(10, 90), false),
      { is: "drag", key: undefined, x: 10, y: 90 },
      "without one to scroll",
    );
    hand.down(2, at(0), true, undefined);
    assert.deepEqual(hand.move(2, at(10, 5), true), { is: "drag", key: undefined, x: 10, y: 5 });
  });
});
