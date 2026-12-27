// The core of a built page without a browser: the two functions of core.js that the page uses.
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

/** @param {string} page The directory of the built page. */
export async function openCore(page) {
  const files = resolve(page, "core");
  const wasm = await import(pathToFileURL(join(files, "rusty_core_browser.js")));
  wasm.initSync({ module: await readFile(join(files, "rusty_core_browser_bg.wasm")) });
  const program = new wasm.Core();
  let streams = 0;
  return {
    call: async (method, request = new Uint8Array()) => program.call(method, request),
    async *stream(method, request) {
      const id = ++streams;
      program.subscribe(id, method, request);
      while (true) {
        program.advance(performance.now());
        const reading = program.next(id);
        const answer = reading.answer();
        const isOver = reading.has_ended();
        reading.free();
        if (answer) yield answer;
        if (isOver) return;
      }
    },
  };
}
