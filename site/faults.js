// What a visitor breaks: faults in the scenario, as docs/scenarios.md describes them.

/** The names that the scenario has for interfaces. Calls between core functions are all `sbi`. */
const INTERFACES = { n1: "radio", radio: "radio", n2: "n2", n3: "n3", n4: "n4", n6: "n6", xn: "xn" };

const milliseconds = (time) => Math.floor(time / 1e6);

/** Whether a message goes over the line between two nodes. */
export const isBetween = ({ from, to }, [one, other]) =>
  (from === one && to === other) || (from === other && to === one);

/**
 * The fault that loses the next message on a line. Messages of one moment cannot be told apart, so
 * it is the first one that goes the same way at that moment, even if it was played already.
 *
 * @param {import("./run.js").Run} run
 * @param {number} played How many steps were played. If nothing comes after them, it starts again.
 */
export function losing(run, played, line) {
  const fits = (step) => step.kind === "message" && !step.lost && isBetween(step, line);
  const next = run.steps.slice(played).find(fits) ?? run.steps.find(fits);
  if (!next) return undefined;
  const { time, from, to, on } = next;
  return { at: milliseconds(time), do: "drop", interface: INTERFACES[on] ?? "sbi", from, to, count: 1 };
}

/** The fault that restarts a node once everything of the current moment has happened. */
export function restarting(run, played, node) {
  const isOver = played === 0 || played === run.steps.length;
  // Two seconds after the start, the phone has its data session.
  const time = isOver ? 3e9 : run.steps[played - 1].time;
  return { at: milliseconds(time) + 1, do: "restart", node };
}

/** The scenario with faults, whose text otherwise stays as it is. */
export function withFaults(scenario, faults) {
  if (faults.length === 0) return scenario;
  const lines = faults.map((fault, index) => {
    const keys = Object.entries({ ...fault, at: `${fault.at}ms` }).map(([key, value]) => `${key}: ${value}`);
    return `  fault-${index + 1}: {${keys.join(", ")}}\n`;
  });
  return scenario.replace(/^capture:/m, `faults:\n${lines.join("")}\ncapture:`);
}
