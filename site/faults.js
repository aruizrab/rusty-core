// What a visitor breaks: steps in the scenario that are faults, as docs/scenarios.md describes them.

/** The names that the scenario has for interfaces. Calls between core functions are all `sbi`. */
const INTERFACES = { n1: "radio", radio: "radio", n2: "n2", n3: "n3", n4: "n4", n6: "n6", n9: "n9", xn: "xn" };

/** Whether an event is no message for a fault: what a gNB knows about phones that only listen. */
const isUnseen = ({ name }) => /^(Listen|StopListening|N2Lost)$/.test(name);

const milliseconds = (time) => Math.floor(time / 1e6);

/** Whether these nodes, one or two, are ends of a message. */
export const isAt = ({ from, to }, nodes) => nodes.every((node) => node === from || node === to);

/**
 * The next message between two nodes, or at one, that can be lost, or nothing. After the end of the run, it is the first
 * one from the start.
 *
 * @param {import("./run.js").Run} run
 * @param {number} played How many steps were played.
 */
export function nextOn(run, played, nodes) {
  const isOver = played === run.steps.length;
  const fits = (step) => step.kind === "message" && !step.lost && isAt(step, nodes);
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
  return { at, for: "1ms", who: { interface: INTERFACES[on] ?? "sbi", from, to }, do: "drop", ...skip, count: 1 };
}

/** The fault that restarts a node once everything of the current moment has happened. */
export function restarting(run, played, node) {
  const isOver = played === 0 || played === run.steps.length;
  // Two seconds after the start, the phone has its data session.
  const time = isOver ? 3e9 : run.steps[played - 1].time;
  return { at: milliseconds(time) + 1, who: node, do: "restart" };
}

/** The step that a fault struck, by its place among the faults, or nothing if it met no message. */
export function struckBy(run, index) {
  const is = ({ kind, data }) => kind === "fault" && data?.fault === nameOfFault(index);
  const { cause, id } = run.events.find(is) ?? {};
  return id === undefined ? undefined : run.steps.find((step) => step.id === cause);
}

const nameOfFault = (index) => `fault-${index + 1}`;

/** Text or a number as it is, and what has keys in braces. */
const asYaml = (value) =>
  typeof value === "object"
    ? `{${Object.entries(value).map(([key, value]) => `${key}: ${asYaml(value)}`).join(", ")}}`
    : value;

/** The scenario with faults, whose text otherwise stays as it is. */
export function withFaults(scenario, faults) {
  if (faults.length === 0) return scenario;
  const steps = faults.map((fault, index) => `\n  ${nameOfFault(index)}: ${asYaml({ ...fault, at: `${fault.at}ms` })}`);
  return scenario.replace(/^timeline:/m, `timeline:${steps.join("")}`);
}
