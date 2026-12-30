// What the programs of both workers, worker.js and recorder.js, answer to core.js, which describes
// the messages.

export function reply(id, message, transfer = []) {
  postMessage({ id, ...message }, transfer);
}

/** Something was wrong with the message `id`, and the worker goes on. `error` is a `Failure` of its wasm. */
export function failure(id, error) {
  reply(id, { error: { code: error.code(), message: error.message() } });
  error.free();
}

/** The worker cannot go on. `memory` is that of its wasm, if that has started. */
export function stopped(error, memory) {
  if (!memory) {
    // Its file is missing or damaged, or the browser does not know something in it. 14 is UNAVAILABLE.
    postMessage({ stopped: { code: 14, message: `the core cannot start: ${error}` } });
  } else {
    // Wasm cannot go on after a panic, or when its memory is full, and does not say which it was.
    // 13 is INTERNAL.
    const used = (memory.buffer.byteLength / 2 ** 30).toFixed(1);
    const message = `the core has stopped: ${error}. It used ${used} of at most 4 GiB of memory`;
    postMessage({ stopped: { code: 13, message } });
  }
  close();
}
