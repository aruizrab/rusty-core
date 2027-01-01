// The program of the Web Worker that records one dataset. A page does not talk to it itself, but
// uses core.js, which describes the messages. It is not part of worker.js, so that a page loads
// what records only when it needs that.

import { failure, reply, stopped } from "./answers.js";
import init, { Failure, recordScenario, recordSnapshot, tarHeader } from "./rusty_core_browser_recorder.js";
import { start } from "./unpack.js";

/** The memory of wasm, once it has started. */
let memory;

const started = start(init, "rusty_core_browser_recorder_bg.wasm").then((wasm) => {
  memory = wasm.memory;
});

// This takes as long as the run needs.
onmessage = async ({ data: { id, scenario, snapshot } }) => {
  try {
    await started;
    // Blobs are not in the memory of wasm, and a browser can move them to the disk.
    const files = new Map();
    const take = (name, octets) => {
      if (!files.has(name)) files.set(name, []);
      files.get(name).push(new Blob([octets]));
    };
    const checksum = scenario === undefined ? recordSnapshot(snapshot, take) : recordScenario(scenario, take);
    const parts = [...files].flatMap(([name, content]) => {
      const size = content.reduce((sum, { size }) => sum + size, 0);
      return [tarHeader(`dataset/${name}`, BigInt(size)), ...content, new Uint8Array(-size & 511)];
    });
    const file = new Blob([...parts, new Uint8Array(1024)], { type: "application/x-tar" });
    reply(id, { answer: { checksum, file } });
  } catch (error) {
    if (error instanceof Failure) failure(id, error);
    else stopped(error, memory);
  }
};
