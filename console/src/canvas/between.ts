// The messages between two marks of the canvas.
import { kindNumber as kinds, NONE, type Run } from "../run/run.ts";
import type { Mark } from "./network.ts";

/** A line whose messages are open: all that its two ends stand for. */
export interface Between {
  /** Stays the same when the marks get other numbers. */
  key: string;
  names: [string, string];
  /** The keys of its two marks. */
  ends: [string, string];
  /** What the marks stand for. */
  a: ReadonlySet<number>;
  b: ReadonlySet<number>;
}

/** The rows of all messages between the ends, one for each message. */
export function messagesBetween(run: Run, { a, b }: Between, phone?: number): Int32Array {
  const { count, kind, node, peer, cause } = run;
  const rows: number[] = [];
  for (let row = 0; row < count; row++) {
    if (phone !== undefined && run.phone[row] !== phone) continue;
    const own = node[row] as number;
    const other = peer[row] as number;
    if (other < 0 || run.interface[row] === NONE) continue;
    // A radio outside of the program only shows by what arrives from it.
    const isMessage = kind[row] === kinds.sent || (kind[row] === kinds.received && cause[row] === NONE);
    if (isMessage && ((a.has(own) && b.has(other)) || (b.has(own) && a.has(other)))) rows.push(row);
  }
  return Int32Array.from(rows);
}

/** How many of these rows have happened when `row` has. */
export function countUntil(rows: Int32Array, row: number): number {
  let low = 0;
  let high = rows.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if ((rows[middle] as number) <= row) low = middle + 1;
    else high = middle;
  }
  return low;
}

/** If a phone can have messages there next to those of others: between gNBs and functions, and at a group with it. */
export function sharesWith(run: Run, { a, b }: Between, phone: number): boolean {
  const phones = [a, b].find((end) => [...end].some((node) => run.roles[node] === "phone"));
  return !phones || (phones.size > 1 && phones.has(phone));
}

/** A name for the line between two marks that stays when they get other numbers. */
export function keyOf(a: Pick<Mark, "key">, b: Pick<Mark, "key">): string {
  return [a.key, b.key].sort().join(" | ");
}

/** From the radio to the core, as people read it. */
export function namesOf(a: Pick<Mark, "name" | "role">, b: Pick<Mark, "name" | "role">): [string, string] {
  const order = ["phone", "gnb", "function"];
  const by = order.indexOf(a.role) - order.indexOf(b.role) || a.name.localeCompare(b.name, "en", { numeric: true });
  return by <= 0 ? [a.name, b.name] : [b.name, a.name];
}

export function between(a: Mark, b: Mark): Between {
  return { key: keyOf(a, b), names: namesOf(a, b), ends: [a.key, b.key], a: new Set(a.nodes), b: new Set(b.nodes) };
}

/** The same line with what its marks stand for now. A group changes when one of its phones is followed. */
export function endsNow<T extends Between>(line: T, marks: Mark[]): T {
  const [a, b] = line.ends.map((key) => marks.find((mark) => mark.key === key)?.nodes);
  if (!a || !b || (isSame(line.a, a) && isSame(line.b, b))) return line;
  return { ...line, a: new Set(a), b: new Set(b) };
}

const isSame = (before: ReadonlySet<number>, now: number[]) =>
  before.size === now.length && now.every((node) => before.has(node));

/** An open window, and where its corner is. */
export interface Open extends Between {
  x: number;
  y: number;
}

/** So many stay readable. One more closes the oldest. */
export const MOST_WINDOWS = 8;

/** The windows with that of this line in front. The last one is in front of the others. */
export function opened(windows: Open[], a: Mark, b: Mark): Open[] {
  const key = keyOf(a, b);
  const known = windows.find((window) => window.key === key);
  if (known) return [...windows.filter((window) => window !== known), known];
  // Each stands a little lower than the last, as long as there is a free place.
  const isFree = (nth: number) => !windows.some(({ x, y }) => x === placeOf(nth) && y === placeOf(nth));
  let nth = 0;
  while (!isFree(nth)) nth += 1;
  return [...windows, { ...between(a, b), x: placeOf(nth), y: placeOf(nth) }].slice(-MOST_WINDOWS);
}

function placeOf(nth: number): number {
  return 10 + 30 * nth;
}

/** Keeps something of the size `needed` inside of the room, or at its start if it is larger. */
export function inside(at: number, room: number, needed: number): number {
  return Math.max(Math.min(at, room - needed), 0);
}
