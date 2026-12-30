// What people did in a run, and what it was before each change of that. It knows nothing of a page.
import { kindNumber as kinds, type Run } from "../run/run.ts";
import type { Action, Plan } from "./live.ts";

/** All that the list of actions was, one after the other. */
export interface Acts {
  readonly lists: readonly (readonly Action[])[];
  /** Which of them counts now. */
  readonly at: number;
}

export const nothingDone: Acts = { lists: [[]], at: 0 };

export const actionsOf = ({ lists, at }: Acts): readonly Action[] => lists[at] ?? [];

/** What was undone before is gone then. */
export function did({ lists, at }: Acts, actions: readonly Action[]): Acts {
  return { lists: [...lists.slice(0, at + 1), actions], at: at + 1 };
}

/** If the last action took away later ones, because it was done before them. */
export function hasTaken({ lists, at }: Acts): boolean {
  const [before, now] = [lists[at - 1] ?? [], lists[at] ?? []];
  return before.some((action) => !now.includes(action));
}

/** The row in which an action strikes its node, or the one that stands for the action while that has not happened. */
export function rowOf(run: Run, { node, events }: Pick<Action, "node" | "events">): number {
  const own = run.nodes.indexOf(node);
  for (let row = events + 1; row < run.count; row++) {
    if (run.kind[row] !== kinds.fault || run.node[row] !== own) continue;
    let from = row;
    while (from > events) from = run.cause[from] as number;
    if (from === events) return row;
  }
  return events;
}

/** A name for a step that neither the scenario nor an action has. */
export function newStep(scenario: string, actions: readonly Action[]): string {
  const texts = [scenario, ...actions.map(({ change }) => change)];
  for (let number = actions.length + 1; ; number++) {
    const name = `by-hand-${number}`;
    if (!texts.some((text) => text.includes(name))) return name;
  }
}

/** The core functions that can lose their state and start again, as docs/scenarios.md says. */
const RESTARTED = new Set(["amf", "ausf", "udm", "smf", "nssf", "pcf", "upf"]);

/** If a step can restart a node. `part` is what kind of function it is. */
export const canRestart = (role: string, part: string | undefined): boolean =>
  role === "gnb" || (role === "function" && RESTARTED.has(part ?? ""));

/** A change that restarts a node now. */
export function restart(node: string, step: string): Plan {
  const change = `timeline:\n  ${step}: {at: 0s, who: ${JSON.stringify(node)}, do: restart}\n`;
  return { title: `${node} restarted`, node, change };
}
