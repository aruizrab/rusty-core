// The messages of the control API that this page needs, in protobuf. The definition is
// crates/portable/control/proto/rusty_core/control/v1alpha1/control.proto, and the numbers here are
// those of its fields. Fields that are not listed are skipped, so that the core can add some.
//
// The page has no packages, so it reads the few messages itself. The console generates its code.

const encoder = new TextEncoder();
const decoder = new TextDecoder();

const text = (octets) => decoder.decode(octets);
const plain = (octets) => octets;
const number = Number;

const EVENT = {
  1: ["id", number],
  2: ["cause", number],
  4: ["time", number],
  5: ["node", text],
  6: ["kind", text],
  7: ["peer", text],
  8: ["timer", number],
  10: ["interface", text],
  11: ["name", text],
  12: ["octets", plain],
  13: ["data", (octets) => JSON.parse(text(octets))],
};
const EVENTS = { 1: ["events", (octets) => read(EVENT, octets, { id: 0, time: 0 }), "many"] };
const RUN = { 1: ["run", text], 13: ["problem", text] };
const HELLO = { 1: ["version", text] };

/** Reads one message into an object, which has the values that protobuf leaves out if they are zero. */
function read(known, octets, message = {}) {
  let at = 0;
  const integer = () => {
    let value = 0n;
    for (let shift = 0n; ; shift += 7n) {
      const octet = octets[at++];
      if (octet === undefined) throw new Error("the message ends too early");
      value |= BigInt(octet & 127) << shift;
      if (octet < 128) return value;
    }
  };
  while (at < octets.length) {
    const key = Number(integer());
    let value;
    if (key % 8 === 0) value = integer();
    else if (key % 8 === 1) at += 8;
    else if (key % 8 === 2) {
      const length = Number(integer());
      value = octets.subarray(at, at + length);
      at += length;
    } else if (key % 8 === 5) at += 4;
    else throw new Error(`unknown type of field: ${key % 8}`);
    if (!known[key >> 3]) continue;
    const [name, convert, many] = known[key >> 3];
    if (many) message[name].push(convert(value));
    else message[name] = convert(value);
  }
  return message;
}

function varint(value) {
  const octets = [];
  for (; value > 127; value = Math.floor(value / 128)) octets.push((value % 128) | 128);
  return [...octets, value];
}

/** A message whose fields, by number, are texts or whole numbers. */
export function write(fields) {
  return Uint8Array.from(
    Object.entries(fields).flatMap(([key, value]) => {
      if (typeof value === "number") return [...varint(key * 8), ...varint(value)];
      const octets = encoder.encode(value);
      return [...varint(key * 8 + 2), ...varint(octets.length), ...octets];
    }),
  );
}

export const readEvents = (octets) => read(EVENTS, octets, { events: [] }).events;
export const readRun = (octets) => read(RUN, octets);
export const readHello = (octets) => read(HELLO, octets);

/**
 * Runs a scenario to its end, and returns the answers of StreamLabeledEvents, each as octets.
 *
 * @param {{ call: Function, stream: Function }} core That of core.js.
 * @param {string} scenario The text of the file.
 */
export async function runToEnd(core, scenario) {
  const { run } = readRun(await core.call("CreateRun", write({ 1: scenario })));
  try {
    await core.call("Play", write({ 1: run }));
    const answers = [];
    for await (const answer of core.stream("StreamLabeledEvents", write({ 1: run }))) answers.push(answer);
    const { problem } = readRun(await core.call("GetRun", write({ 1: run })));
    if (problem) throw new Error(problem);
    return answers;
  } finally {
    await core.call("DeleteRun", write({ 1: run }));
  }
}
