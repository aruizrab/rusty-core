// A core in a Web Worker, for a page. docs/browser.md describes how to use it.
//
// Each message to worker.js has an `action`. Its answers have the `id` of the message:
//
//   { action: "call", id, method, request }       { id, answer }
//   { action: "subscribe", id, method, request }  { id }
//   { action: "read", id }                        { id, answer, done }, once there is something
//   { action: "cancel", id }                      no answer
//
// recorder.js gets one message:
//
//   { id, scenario | snapshot }                   { id, answer: { checksum, file } }
//
// `read` and `cancel` have the `id` of the stream. If something fails, the answer is
// { id, error: { code, message } }, or { stopped: { code, message } } if the worker cannot go on.
// `code` is the number of a gRPC status. `request` and `answer` are the octets of messages in
// control.proto.

/** An error from the core. `code` is the number of a gRPC status. */
export class CoreError extends Error {
  constructor({ code, message }) {
    super(message);
    this.name = "CoreError";
    this.code = code;
  }
}

/** An error of the page, which does not reach the core. 3 is INVALID_ARGUMENT. */
function wrong(message) {
  return new CoreError({ code: 3, message });
}

// The core cannot go on after a value of another type, so it never gets one.
function checkCall(method, request) {
  if (typeof method !== "string") throw wrong("the method has to be a string");
  if (!(request instanceof Uint8Array)) throw wrong("the request has to be a Uint8Array");
}

/** A worker with one of the two programs, and what waits for its answers. */
class Program {
  #worker;
  #lastId = 0;
  /** What waits for an answer: `{ resolve, reject }` by id. */
  #pending = new Map();
  /** Whether it has started: it has answered something. */
  #isRunning = false;
  /** Why nothing works any more. */
  #stopped;

  constructor(worker) {
    this.#worker = worker;
    this.#worker.onmessage = ({ data }) => {
      if (data.stopped) return this.#stop(data.stopped);
      this.#isRunning = true;
      // Nobody waits for it if a stream was cancelled in the meantime.
      const pending = this.#pending.get(data.id);
      this.#pending.delete(data.id);
      if (data.error) pending?.reject(new CoreError(data.error));
      else pending?.resolve(data);
    };
    // The program of the worker could not be loaded, or has a bug. 14 is UNAVAILABLE, 13 is INTERNAL.
    this.#worker.onerror = ({ message }) => {
      if (this.#isRunning) return this.#stop({ code: 13, message: `the core has stopped: ${message}` });
      this.#stop({ code: 14, message: `the core cannot start: ${message ?? "one of its files is missing or wrong"}` });
    };
  }

  nextId() {
    return ++this.#lastId;
  }

  /** Sends a message that gets no answer. */
  tell(message) {
    this.#worker.postMessage(message);
  }

  async ask(message, signal) {
    signal?.throwIfAborted();
    if (this.#stopped) throw new CoreError(this.#stopped);
    let abort;
    try {
      return await new Promise((resolve, reject) => {
        abort = () => reject(signal.reason);
        signal?.addEventListener("abort", abort);
        this.#pending.set(message.id, { resolve, reject });
        this.#worker.postMessage(message);
      });
    } finally {
      this.#pending.delete(message.id);
      signal?.removeEventListener("abort", abort);
    }
  }

  close() {
    this.#stop({ code: 1, message: "the core was closed" });
  }

  #stop(reason) {
    this.#stopped ??= reason;
    this.#worker.terminate();
    for (const { reject } of this.#pending.values()) reject(new CoreError(this.#stopped));
    this.#pending.clear();
  }
}

/** A live core in a worker of its own, so the page stays responsive, whatever the core does. */
export class Core {
  #program = new Program(new Worker(new URL("./worker.js", import.meta.url), { type: "module" }));

  /**
   * Records a whole run of a scenario, or a run up to the place of a snapshot. It runs in another
   * worker, so a live core goes on meanwhile. The browser loads the program for that with the first
   * recording.
   *
   * @param {{ scenario: string } | { snapshot: string }} source The text of the file.
   * @param {{ signal?: AbortSignal }} [options]
   * @returns {Promise<{ checksum: string, file: Blob }>} The dataset as a tar archive.
   */
  static async record(source, { signal } = {}) {
    const [[kind, text] = [], ...others] = Object.entries(source ?? {});
    if (!["scenario", "snapshot"].includes(kind) || typeof text !== "string" || others.length > 0) {
      throw wrong("record needs either { scenario } or { snapshot }, with the text of the file");
    }
    const recorder = new Program(new Worker(new URL("./recorder.js", import.meta.url), { type: "module" }));
    try {
      const { answer } = await recorder.ask({ id: recorder.nextId(), [kind]: text }, signal);
      return answer;
    } finally {
      recorder.close();
    }
  }

  /**
   * Calls a method that has one answer, such as "Hello".
   *
   * @param {string} method
   * @param {Uint8Array} [request] A message of control.proto.
   * @returns {Promise<Uint8Array>} The octets of the answer.
   */
  async call(method, request = new Uint8Array()) {
    checkCall(method, request);
    const { answer } = await this.#program.ask({ action: "call", id: this.#program.nextId(), method, request });
    return answer;
  }

  /**
   * Calls a method that has a stream of answers, such as "StreamEvents". The core makes each answer
   * when the page asks for it, so a slow page costs nothing.
   *
   * @param {string} method
   * @param {Uint8Array} [request] A message of control.proto.
   * @param {{ signal?: AbortSignal }} [options] Ends the stream, also while it waits for something new.
   * @returns {AsyncGenerator<Uint8Array>} The octets of each answer.
   */
  async *stream(method, request = new Uint8Array(), { signal } = {}) {
    checkCall(method, request);
    const id = this.#program.nextId();
    try {
      await this.#program.ask({ action: "subscribe", id, method, request }, signal);
      while (true) {
        const { answer, done } = await this.#program.ask({ action: "read", id }, signal);
        if (done) return;
        yield answer;
      }
    } finally {
      this.#program.tell({ action: "cancel", id });
    }
  }

  /** Ends the core with all its runs. */
  close() {
    this.#program.close();
  }
}
