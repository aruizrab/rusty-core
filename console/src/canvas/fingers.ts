// How two fingers move and zoom the network.
export interface Point {
  x: number;
  y: number;
}

/** What two fingers do to the view when one of them moves: it follows their middle, and grows with the way between them. */
export function pinch(other: Point, before: Point, now: Point): { x: number; y: number; by: number } {
  const apart = (point: Point) => Math.max(Math.hypot(point.x - other.x, point.y - other.y), 20);
  return { x: (now.x - before.x) / 2, y: (now.y - before.y) / 2, by: apart(now) / apart(before) };
}
