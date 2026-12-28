// What somebody means who clicks between the marks and lines, or on several of them at once.
import type { Link, Mark } from "./network.ts";

interface Point {
  x: number;
  y: number;
}

/** How far away from a mark and from a line a click still counts, in the units of the drawing. */
export interface Reach {
  mark: number;
  line: number;
}

/** The nearest mark in reach, or else the nearest line. Marks go first, because all their lines meet there. */
export function nearest(
  at: Point,
  marks: Mark[],
  links: Link[],
  reach: Reach,
): { mark?: Mark | undefined; link?: Link | undefined } {
  const mark = closest(marks, (one) => Math.hypot(one.x - at.x, one.y - at.y), reach.mark);
  if (mark) return { mark };
  return { link: closest(links, ({ a, b }) => toLine(at, marks[a] as Mark, marks[b] as Mark), reach.line) };
}

function closest<T>(all: T[], farOf: (one: T) => number, reach: number): T | undefined {
  let found: T | undefined;
  let least = reach;
  for (const one of all) {
    const far = farOf(one);
    if (far > least || (far === least && found)) continue;
    found = one;
    least = far;
  }
  return found;
}

/** How far a point is from the nearest one of a line, which ends at both of its marks. */
function toLine(at: Point, from: Point, to: Point): number {
  const [x, y] = [to.x - from.x, to.y - from.y];
  const share = ((at.x - from.x) * x + (at.y - from.y) * y) / (x * x + y * y || 1);
  const on = Math.min(Math.max(share, 0), 1);
  return Math.hypot(from.x + on * x - at.x, from.y + on * y - at.y);
}
