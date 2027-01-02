import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { derive } from "./derive.ts";
import { NONE, TableBuilder } from "./run.ts";
import { neverArrived } from "./view.ts";

/** A message from one UPF to another one, and what a step of the scenario does to it. */
function struck(kind: string, name: string, arrives: boolean) {
  const table = new TableBuilder();
  const data = { interface: "n9", name: "Data" };
  table.add({ id: 0, time: 0, node: "near", peer: "central", kind: "sent", ...data, place: 10 });
  table.add({ id: 1, time: 0, node: "near", peer: "central", kind, name, cause: 0, place: 11 });
  if (arrives) {
    table.add({ id: 2, time: 5, node: "central", peer: "near", kind: "received", ...data, cause: 1, place: 12 });
  }
  return derive(table.finish());
}

describe("a message that a step strikes", () => {
  for (const kind of ["fault", "step"]) {
    test(`arrives later, as a ${kind}`, () => {
      const run = struck(kind, "Delayed", true);
      assert.deepEqual([...run.message], [2, 0, 0]);
      assert.equal(neverArrived(run, 0), false);
      assert.equal(run.content[2], 10, "it arrives as it was sent");
    });

    test(`arrives with other content, as a ${kind}`, () => {
      assert.equal(struck(kind, "Changed", true).content[2], 11);
    });

    test(`never arrives, as a ${kind}`, () => {
      const run = struck(kind, "Dropped", false);
      assert.deepEqual([...run.message], [NONE, 0]);
      assert.equal(neverArrived(run, 0), false, "nobody knows for a node that never did anything");
    });
  }
});
