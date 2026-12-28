import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { fitWithWords, roomFor } from "./fit.ts";
import type { Mark, Network } from "./network.ts";

describe("the room for the network", () => {
  test("is not lost to the legend while a card is open", () => {
    assert.deepEqual(roomFor(370, 0, 24), { height: 346, hasLegend: true });
    assert.deepEqual(roomFor(370, 90, 24), { height: 256, hasLegend: true });
    assert.deepEqual(roomFor(150, 0, 46), { height: 104, hasLegend: true });
    assert.deepEqual(roomFor(150, 75, 46), { height: 75, hasLegend: false });
  });

  test("keeps the network readable on the smallest canvas with a card", () => {
    const mark = (role: Mark["role"], x: number, y: number): Mark => ({
      key: `${x} ${y}`,
      role,
      name: "",
      nodes: [],
      isGroup: false,
      isPlaced: role === "gnb",
      x,
      y,
    });
    const marks = [
      mark("phone", -575, 97),
      mark("phone", -575, 333),
      mark("gnb", 335, 215),
      mark("function", 830, -30),
    ];
    marks.push(mark("function", 670, 340));
    const plot = { left: -365, right: 335, top: 75, bottom: 355 } as NonNullable<Network["plot"]>;
    const net = { marks, plot } as unknown as Network;
    const zoom = (card: number) => fitWithWords(net, marks, { width: 390, height: roomFor(150, card, 46).height }).zoom;
    assert.ok(zoom(0) * 1405 > 200, `${zoom(0) * 1405} px wide`);
    assert.ok(zoom(75) > zoom(0) * 0.55, `${zoom(75)} instead of ${zoom(0)}`);
  });
});
