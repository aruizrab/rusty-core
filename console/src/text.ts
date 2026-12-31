// How the console writes times and events.
import { kindNumber as kinds, NONE, OUTSIDE, type Run } from "./run/run.ts";

/** Hundredths of a decibel, with a real minus sign. */
export function decibels(hundredths: number): string {
  return (hundredths / 100).toFixed(1).replace("-", "\u2212");
}

/** A place in time as seconds, such as "20.050" or, with all digits, "14.495673633". */
export function seconds(nanoseconds: number, digits: 3 | 9 = 3): string {
  const whole = Math.floor(nanoseconds / 1e9);
  const rest = String(Math.floor(nanoseconds % 1e9)).padStart(9, "0");
  return `${whole.toLocaleString("en")}.${digits === 3 ? rest.slice(0, 3) : rest.replace(/(?<=\d{3})0+$/, "")}`;
}

/** A length of time in the unit that fits, such as "29 s" or "1 min 5 s". */
export function duration(nanoseconds: number): string {
  if (nanoseconds < 1e3) return `${nanoseconds} ns`;
  if (nanoseconds < 1e6) return `${round(nanoseconds / 1e3)} µs`;
  if (nanoseconds < 999.5e6) return `${round(nanoseconds / 1e6)} ms`;
  if (nanoseconds < 59.95e9) return `${round(nanoseconds / 1e9)} s`;
  const all = Math.round(nanoseconds / 1e9);
  const parts = [
    [Math.floor(all / 3600), "h"],
    [Math.floor(all / 60) % 60, "min"],
    [all % 60, "s"],
  ] as const;
  return parts.flatMap(([value, unit]) => (value > 0 ? [`${value.toLocaleString("en")} ${unit}`] : [])).join(" ");
}

function round(value: number): string {
  return String(Number(value.toPrecision(3)));
}

export function count(value: number, one: string, many = `${one}s`): string {
  return `${value.toLocaleString("en")} ${value === 1 ? one : many}`;
}

/** What an event is called in a line: the message, the report, the timer or the fault. */
export function nameOf(run: Run, row: number): string {
  const name = run.names[run.name[row] as number];
  if (name !== undefined) return name;
  const on = run.interfaces[run.interface[row] as number];
  // Most of these are encrypted, but one can also be broken.
  if (on === "n1") return "Unreadable message";
  if (on === "n6") return "IP packet";
  if (on !== undefined) return "Message without a name";
  const kind = (run.kinds[run.kind[row] as number] ?? "").replaceAll("_", " ");
  return kind.charAt(0).toUpperCase() + kind.slice(1);
}

/** An event in a few words, such as "amf sends NgSetupResponse to gnb-1". */
export function sentence(run: Run, row: number): string {
  const node = run.nodes[run.node[row] as number] ?? "";
  const peer = run.peer[row] === NONE ? "nobody" : (run.nodes[run.peer[row] as number] ?? "");
  const name = nameOf(run, row);
  switch (run.kind[row]) {
    case kinds.started:
      return `${node} starts`;
    case kinds.sent:
      return `${node} sends ${name} to ${peer}`;
    case kinds.received:
      return `${node} gets ${name} from ${peer}`;
    case kinds.lost:
      return `${name} is for ${node}, which does not exist`;
    case kinds.timer_set:
      return `${node} sets the timer ${name}`;
    case kinds.timer_cancelled:
      return `${node} cancels a timer`;
    case kinds.timer_expired:
      return `The timer ${name} of ${node} runs out`;
    case kinds.reported:
      if (name === "Changed" && run.roles[run.node[row] as number] === "timeline") return "Somebody changes the run";
      return `${node} reports ${name}`;
    case kinds.fault:
      if (run.message[row] === OUTSIDE) return `A fault strikes a message of ${node} outside of the open part: ${name}`;
      return run.message[row] === NONE
        ? `A fault strikes ${node}: ${name}`
        : `A fault strikes ${nameOf(run, run.message[row] as number)} of ${node}: ${name}`;
    case kinds.measured:
      return `${node} is measured: ${name}`;
    case kinds.step:
      // Its name in the scenario is in its data, which is not in memory.
      if (name === "Began") return "A step of the scenario begins";
      if (name === "NeverBegan") return "A step of the scenario does not begin";
      if (name === "CutShort") return "The run ends before a step of the scenario is done";
      return name === "Undone" ? "A step of the scenario is undone" : `A step of the scenario: ${name}`;
    default:
      return `${node}: ${run.kinds[run.kind[row] as number]} ${name}`;
  }
}
