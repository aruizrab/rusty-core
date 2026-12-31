// What people can make go wrong in a live run, and how a step of a scenario says it (docs/scenarios.md).
import { kindNumber as kinds, NONE, type Run } from "../run/run.ts";
import type { Action, Plan } from "./live.ts";

/** A name for a step that neither the scenario nor an action has. */
export function newStep(scenario: string, actions: readonly Action[]): string {
  const texts = [scenario, ...actions.map(({ change }) => change)];
  for (let number = actions.length + 1; ; number++) {
    const name = `by-hand-${number}`;
    if (!texts.some((text) => text.includes(name))) return name;
  }
}

/** Something that can be done to a node. */
export interface Deed {
  name: string;
  /** What it means. */
  hint: string;
  plan: (step: string) => Plan;
}

/** The core functions that can lose their state and start again. */
const RESTARTED = new Set(["amf", "ausf", "udm", "smf", "nssf", "pcf", "upf"]);

/** What can be done to a node. */
export function deedsOf(run: Pick<Run, "nodes" | "roles" | "parts">, node: number): Deed[] {
  const name = run.nodes[node] as string;
  const isGnb = run.roles[node] === "gnb";
  const deed = (does: string, title: string) => (step: string) => ({
    title: `${name} ${title}`,
    node: name,
    change: timeline([[step, { at: "0s", who: name, do: does }]]),
  });
  if (!isGnb && !(run.roles[node] === "function" && RESTARTED.has(run.parts[node] as string))) return [];
  const hint = "It loses its state and starts again, at the moment that you see. You can undo it";
  const restart = { name: "Restart it now", hint, plan: deed("restart", "restarted") };
  if (!isGnb) return [restart];
  const lost = "Its N2 connection is lost with the messages under way, at the moment that you see. You can undo it";
  return [restart, { name: "Cut its N2 now", hint: lost, plan: deed("disconnect", "cut off from the core") }];
}

/** A line on which messages can go wrong. */
export interface Line {
  interface: string;
  ends: readonly [End, End];
}
interface End {
  /** One of the nodes, to find the line again. */
  node: string;
  /** What to call it, for people. */
  name: string;
  /** If the end is only this node. A step can name one node, or none, which means all. */
  isOne: boolean;
}

export const DOES = {
  drop: "Lose",
  delay: "Delay",
  change: "Damage",
  duplicate: "Repeat",
} as const;
export const WHICH = {
  next: "the next one",
  all: "all",
  half: "each with a chance of 50%",
  tenth: "each with a chance of 10%",
} as const;
/** How long it strikes messages, in seconds. Without one, until the run ends. */
export const LENGTHS = { "1": "1 s", "10": "10 s", "60": "1 min", "": "the rest of the run" } as const;
/** How much later a message comes, or its copy. */
export const LATER = { "100ms": "0.1 s", "1s": "1 s", "10s": "10 s" } as const;

/** What somebody wants to go wrong on a line. */
export interface Wish {
  does: keyof typeof DOES;
  which: keyof typeof WHICH;
  /** From which end it goes: the first, the second or both. */
  way: "there" | "back" | "both";
  length: keyof typeof LENGTHS;
  later: keyof typeof LATER;
}

/** The interfaces of messages as a step calls them, by those in a table. All others between functions are `sbi`. */
const ON: Readonly<Record<string, string>> = {
  radio: "radio",
  n1: "radio",
  n2: "n2",
  n3: "n3",
  n4: "n4",
  n6: "n6",
  xn: "xn",
};

/** The line between two marks, if messages on it can go wrong. `row` is one of its messages. */
export function lineBetween(
  run: Run,
  one: ReadonlySet<number>,
  other: ReadonlySet<number>,
  row: number,
): Line | undefined {
  const name = run.interfaces[run.interface[row] as number];
  // A step cannot name N9, between two UPFs.
  if (name === undefined || name === "command" || name === "n9") return undefined;
  const on = ON[name] ?? "sbi";
  // From the radio to the core, as in the title of its window.
  const order = ["phone", "gnb", "function"];
  const rank = (nodes: ReadonlySet<number>) => order.indexOf(run.roles[firstOf(nodes)] as string);
  const [a, b] = rank(one) <= rank(other) ? [one, other] : [other, one];
  const end = (nodes: ReadonlySet<number>): End => {
    const first = firstOf(nodes);
    const node = run.nodes[first] as string;
    const isOne = nodes.size === 1;
    const kind = { phone: "phone", gnb: "gNB" }[run.roles[first] as string] ?? "function";
    return { node, name: isOne ? node : `any ${kind}`, isOne };
  };
  return { interface: on, ends: [end(a), end(b)] };
}

const firstOf = (nodes: ReadonlySet<number>): number => nodes.values().next().value as number;

/** What can happen to messages there. Those between core functions have no octets that could be damaged. */
export const doesOn = (line: Line): Wish["does"][] =>
  (Object.keys(DOES) as Wish["does"][]).filter((does) => does !== "change" || line.interface !== "sbi");

/** What a wish is in words, such as "all messages from gnb-1 to amf lost for 10 s". */
export function sayWish({ ends: [a, b] }: Line, { does, which, way, length, later }: Wish): string {
  const some = {
    next: "the next message",
    all: "all messages",
    half: "half of the messages",
    tenth: "a tenth of the messages",
  };
  const [from, to] = way === "back" ? [b, a] : [a, b];
  const between = `${which === "next" ? "in each direction " : ""}between ${a.name} and ${b.name}`;
  const what = {
    drop: "lost",
    delay: `${LATER[later]} late`,
    change: "damaged",
    duplicate: `repeated after ${LATER[later]}`,
  };
  const time = which === "next" ? "" : length === "" ? " from now on" : ` for ${LENGTHS[length]}`;
  return `${some[which]} ${way === "both" ? between : `from ${from.name} to ${to.name}`} ${what[does]}${time}`;
}

/** The change that does it. */
export function breakLine(line: Line, wish: Wish, step: string): Plan {
  const { does, which, way, length, later } = wish;
  const fault = (from: End, to: End) => ({
    at: "0s",
    who: { interface: line.interface, ...(from.isOne && { from: from.node }), ...(to.isOne && { to: to.node }) },
    do: does,
    ...(which === "next" ? { count: 1 } : length !== "" && { for: `${length}s` }),
    ...(which === "half" && { chance: "50%" }),
    ...(which === "tenth" && { chance: "10%" }),
    ...((does === "delay" || does === "duplicate") && { by: later }),
  });
  const [a, b] = line.ends;
  const steps: [string, object][] = [];
  if (way !== "back") steps.push([step, fault(a, b)]);
  if (way !== "there") steps.push([way === "both" ? `${step}-back` : step, fault(b, a)]);
  return {
    title: sayWish(line, wish),
    change: timeline(steps),
    line: {
      nodes: [a.node, b.node],
      strikes: which === "next" ? steps.length : undefined,
      seconds: which === "next" || length === "" ? undefined : Number(length),
    },
  };
}

/** JSON is YAML too, and no name can break out of it. */
function timeline(steps: [name: string, step: object][]): string {
  return `timeline:\n${steps.map(([name, step]) => `  ${name}: ${JSON.stringify(step)}\n`).join("")}`;
}

/** A fault that waits for messages on a line. */
export interface Armed {
  title: string;
  /** The nodes at the ends of the line. */
  ends: readonly [number, number];
  /** The row of the action, and the first one after which it strikes nothing more. */
  from: number;
  until: number;
}

/** Where people set faults, and from when to when these strike. */
export function armedIn(run: Run, actions: readonly Action[]): Armed[] {
  return actions.flatMap(({ title, line, events: from }) => {
    if (!line) return [];
    const ends = line.nodes.map((name) => run.nodes.indexOf(name)) as [number, number];
    const end = line.seconds === undefined ? Number.POSITIVE_INFINITY : (run.time[from] as number) + line.seconds * 1e9;
    let left = line.strikes ?? Number.POSITIVE_INFINITY;
    let until = from + 1;
    for (; until < run.count && left > 0 && (run.time[until] as number) < end; until++) {
      const sent = run.kind[until] === kinds.fault ? (run.message[until] as number) : NONE;
      if (sent < 0) continue;
      const struck = [run.node[sent], run.peer[sent]];
      if (ends.every((node) => struck.includes(node))) left -= 1;
    }
    return [{ title, ends, from, until: until === run.count && left > 0 ? Number.POSITIVE_INFINITY : until }];
  });
}
