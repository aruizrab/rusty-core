// Why something happened, in lines and words that somebody can read.
import { betterAt } from "./run/radio.ts";
import { kindNumber as kinds, type Run } from "./run/run.ts";
import { withRepeats } from "./run/view.ts";
import { count, decibels, duration, nameOf, sentence } from "./text.ts";

/** So many lines of causes are in sight at first, and so many more after each click. */
export const FIRST_LINES = 8;
export const MORE_LINES = 100;

/**
 * Causes that are one line, and the row after which they are. Or so many causes that are not in sight after a row, and
 * `next`, the one from which on somebody reads who asks for them.
 */
export type Line = { rows: number[]; every: number; from: number } | { more: number; after: number; next: number };

/** How many lines have to be in sight once somebody opens what repeats in the line at this place, to see its beginning. */
export function mostWith(most: number, opened: number): number {
  return Math.max(most, opened + FIRST_LINES);
}

/**
 * The causes of a row as lines, from the last to the first. Only the `most` last ones are in sight, and of the others
 * why a phone went to another gNB, and the first cause. What repeats is one line, unless its first row is in `opened`.
 */
export function linesOf(run: Run, row: number, rows: number[], most: number, opened: ReadonlySet<number>): Line[] {
  const parts = withRepeats(run, rows).flatMap((part) =>
    opened.has(part.rows[0] as number) ? part.rows.map((row) => ({ rows: [row], every: 1 })) : [part],
  );
  const lines: Line[] = [];
  let from = row;
  for (const part of parts.length > most + 1 ? parts.slice(0, most) : parts) {
    lines.push({ ...part, from });
    from = part.rows.at(-1) as number;
  }
  if (lines.length === parts.length) return lines;
  const reason = parts.findIndex(
    ({ rows }, at) => at >= most && at < parts.length - 1 && betterAt(run, rows[0] as number) !== undefined,
  );
  const firstOf = (part: number) => parts[part]?.rows[0] as number;
  let shown = rows.indexOf(from);
  let next = firstOf(most);
  for (const place of [...(reason < 0 ? [] : [rows.indexOf(firstOf(reason))]), rows.length - 1]) {
    if (place > shown + 1) lines.push({ more: place - shown - 1, after: rows[shown] as number, next });
    // One click does not always get so far.
    if (reason + 1 < most + MORE_LINES) next = firstOf(reason + 1);
    lines.push({ rows: [rows[place] as number], every: 1, from: row });
    shown = place;
  }
  return lines;
}

/** Why a phone wants another gNB, in words. */
export function reasonOf(run: Run, row: number): string | undefined {
  const better = betterAt(run, row);
  if (!better) return undefined;
  const [from, to] = [run.nodes[better.from], run.nodes[better.to]];
  const { before, after } = better;
  const old = before === undefined ? "" : `, which it heard with ${decibels(before)} dBm`;
  // It can be weaker by then, because a phone moves on, and the signal changes with the place.
  const next =
    after === undefined
      ? ""
      : ` At its first measurement there, ${duration(after.time - (run.time[row] as number))} later, it heard ${to} with ${decibels(after.rsrp)} dBm.`;
  return `It heard ${to} clearly better than ${from}${old}.${next}`;
}

/** Such as "The timer Measurement of phone-1 ran out 14 times in 2.6 s", or "smf sends HeartbeatResponse, and what led to it, 9 times in 80 s". */
export function repeated(run: Run, { rows, every }: { rows: number[]; every: number }): string {
  const [row, first] = [rows[0], rows.at(-1)] as [number, number];
  const length = duration((run.time[row] as number) - (run.time[first] as number));
  const isTimer = rows
    .slice(0, every)
    .every(
      (other) =>
        (run.kind[other] === kinds.timer_set || run.kind[other] === kinds.timer_expired) &&
        run.node[other] === run.node[row] &&
        run.name[other] === run.name[row],
    );
  if (isTimer) {
    const times = rows.filter((row) => run.kind[row] === kinds.timer_expired).length;
    return `The timer ${nameOf(run, row)} of ${run.nodes[run.node[row] as number]} ran out ${count(times, "time")} in ${length}`;
  }
  return `${sentence(run, row)}${every > 1 ? ", and what led to it," : ""} ${count(Math.ceil(rows.length / every), "time")} in ${length}`;
}
