// What a visitor breaks: faults in the scenario, as docs/scenarios.md describes them.

/** The names that the scenario has for interfaces. Calls between core functions are all `sbi`. */
const INTERFACES = { n1: "radio", radio: "radio", n2: "n2", n3: "n3", n4: "n4", n6: "n6", xn: "xn" };

/** Whether an event is no message for a fault: what a gNB knows about phones that only listen. */
const isUnseen = ({ name }) => /^(Listen|StopListening|N2Lost)$/.test(name);

const milliseconds = (time) => Math.floor(time / 1e6);

/** Whether a message goes over the line between two nodes. */
export const isBetween = ({ from, to }, [one, other]) =>
  (from === one && to === other) || (from === other && to === one);

/**
 * The next message on a line that can be lost, or nothing. After the end of the run, it is the first
 * one from the start.
 *
 * @param {import("./run.js").Run} run
 * @param {number} played How many steps were played.
 */
export function nextOn(run, played, line) {
  const isOver = played === run.steps.length;
  const fits = (step) => step.kind === "message" && !step.lost && isBetween(step, line);
  return run.steps.slice(isOver ? 0 : played).find(fits);
}

/** The fault that loses the message of a step, and only that one. */
export function losing(run, { index, time, from, to, on }) {
  const at = milliseconds(time);
  const nameOf = (event) => INTERFACES[event.interface] ?? "sbi";
  const strikes = (event) =>
    event.kind === "sent" && event.time >= at * 1e6 && event.node === from && event.peer === to &&
    event.interface !== "command" && !isUnseen(event) && nameOf(event) === (INTERFACES[on] ?? "sbi");
  // Often many messages have the same time, so those before it have to pass.
  const before = run.events.slice(0, index).filter(strikes).length;
  const skip = before > 0 ? { skip: before } : {};
  // For one millisecond only, so that it does not wait for another message if a fault before it
  // leads to another run.
  return { at, for: "1ms", do: "drop", interface: INTERFACES[on] ?? "sbi", from, to, ...skip, count: 1 };
}

/** The fault that restarts a node once everything of the current moment has happened. */
export function restarting(run, played, node) {
  const isOver = played === 0 || played === run.steps.length;
  // Two seconds after the start, the phone has its data session.
  const time = isOver ? 3e9 : run.steps[played - 1].time;
  return { at: milliseconds(time) + 1, do: "restart", node };
}

/** The step that a fault struck, by its place among the faults, or nothing if it met no message. */
export function struckBy(run, index) {
  const is = ({ kind, data }) => kind === "fault" && data?.fault === nameOfFault(index);
  const { cause, id } = run.events.find(is) ?? {};
  return id === undefined ? undefined : run.steps.find((step) => step.id === cause);
}

const nameOfFault = (index) => `fault-${index + 1}`;

/** The scenario with faults, whose text otherwise stays as it is. */
export function withFaults(scenario, faults) {
  if (faults.length === 0) return scenario;
  const lines = faults.map((fault, index) => {
    const keys = Object.entries({ ...fault, at: `${fault.at}ms` }).map(([key, value]) => `${key}: ${value}`);
    return `  ${nameOfFault(index)}: {${keys.join(", ")}}\n`;
  });
  return scenario.replace(/^capture:/m, `faults:\n${lines.join("")}\ncapture:`);
}
