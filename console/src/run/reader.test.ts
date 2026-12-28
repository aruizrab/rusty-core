import assert from "node:assert/strict";
import { test } from "node:test";
import { Reader } from "./reader.ts";

test("a worker that broke answers no question, also none that comes later", async () => {
  let broken: EventTarget | undefined;
  class Broken extends EventTarget {
    constructor() {
      super();
      broken = this;
    }
    postMessage() {}
    terminate() {}
  }
  const { Worker } = globalThis;
  Object.assign(globalThis, { Worker: Broken });
  try {
    const reader = new Reader();
    const before = reader.begin();
    broken?.dispatchEvent(new Event("error"));
    await assert.rejects(before, /too large/);
    await assert.rejects(reader.finish(), /too large/);
  } finally {
    Object.assign(globalThis, { Worker });
  }
});
