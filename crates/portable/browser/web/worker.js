// The program of the Web Worker that runs the core. A page does not talk to it itself, but uses
// core.js, which describes the messages.

import init, { Core, Failure, recordScenario, recordSnapshot, tarHeader } from "./rusty_core_browser.js";

/** The core, once it has started. */
let core;

/** The memory of wasm, once it has started. */
let memory;

/** The streams from which the page waits for an answer, by number. */
const waiting = new Set();

/** The next look at the runs that play: a timer, or `true` if it comes right away. */
let next;

// A message to oneself comes after those of the page that are here already, and without the delay
// that browsers add to short timers.
const again = new MessageChannel();
again.port1.onmessage = play;

const actions = {
  call({ id, method, request }) {
    const answer = core.call(method, request, performance.now());
    reply(id, { answer }, [answer.buffer]);
    // It may have started a run, or changed how fast one plays.
    look();
  },
  subscribe({ id, method, request }) {
    core.subscribe(id, method, request);
    reply(id, {});
  },
  read({ id }) {
    waiting.add(id);
    read(id);
  },
  cancel({ id }) {
    waiting.delete(id);
    core.cancel(id);
  },
  // This takes as long as the run needs, so core.js starts another worker for it.
  record({ id, scenario, snapshot }) {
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
  },
};

const started = init().then((wasm) => {
  memory = wasm.memory;
  core = new Core();
});

// Messages that come before the core has started wait here, in their order.
onmessage = async ({ data }) => {
  try {
    await started;
    actions[data.action](data);
  } catch (error) {
    failed(data.id, error);
  }
};

function reply(id, message, transfer = []) {
  postMessage({ id, ...message }, transfer);
}

function failed(id, error) {
  if (error instanceof Failure) {
    reply(id, { error: { code: error.code(), message: error.message() } });
    error.free();
  } else if (!core) {
    // Its file is missing or damaged, or the browser does not know something in it. 14 is UNAVAILABLE.
    postMessage({ stopped: { code: 14, message: `the core cannot start: ${error}` } });
    close();
  } else {
    // Wasm cannot go on after a panic, or when its memory is full, and does not say which it was.
    // 13 is INTERNAL.
    const used = (memory.buffer.byteLength / 2 ** 30).toFixed(1);
    const message = `the core has stopped: ${error}. It used ${used} of at most 4 GiB of memory`;
    postMessage({ stopped: { code: 13, message } });
    close();
  }
}

/** Answers the page if the stream has something new, or is over. */
function read(id) {
  try {
    const reading = core.next(id);
    const answer = reading.answer();
    const done = reading.has_ended();
    reading.free();
    if (!answer && !done) return;
    waiting.delete(id);
    reply(id, { answer, done }, answer ? [answer.buffer] : []);
  } catch (error) {
    waiting.delete(id);
    failed(id, error);
  }
}

function look() {
  if (next === true) return;
  clearTimeout(next);
  next = true;
  again.port2.postMessage(null);
}

/** Lets the runs go on for some milliseconds, and then lets the page have its say. */
function play() {
  next = undefined;
  try {
    const wait = core.advance(performance.now());
    for (const id of waiting) read(id);
    if (wait === undefined) return;
    if (wait < 1) look();
    else next = setTimeout(play, wait);
  } catch (error) {
    failed(undefined, error);
  }
}
