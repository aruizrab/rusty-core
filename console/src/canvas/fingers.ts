// How fingers and the mouse move and zoom the network, and its marks. It knows nothing of a page.
export interface Point {
  x: number;
  y: number;
}

/** What a pointer does to the network when it moves. */
export type Gesture =
  /** One pointer takes a mark along, or the view if there is no key. */
  | { is: "drag"; key: string | undefined; x: number; y: number }
  /** Two fingers move the view and zoom around their middle. */
  | { is: "pinch"; x: number; y: number; by: number; middle: Point };

/** Less than this is a click that trembled. */
const TREMBLE = 5;
/** A browser that scrolls the page with a finger takes it over once it has seen it this far away. */
const DECIDED = 24;

/** The pointers that are down on the network: one finger or the mouse, or two fingers. */
export class Hand {
  /** Where each one is. */
  readonly #points = new Map<number, Point>();
  #key: string | undefined;
  #from: Point = { x: 0, y: 0 };
  /** If the browser has seen enough to scroll the page with the finger, and may still say so. */
  #isDecided = false;
  /** If this is more than a click. */
  isMoving = false;

  get pointers(): number[] {
    return [...this.#points.keys()];
  }

  /** `isFirst` says that no other pointer of its kind is down. `key` is that of the mark below it. */
  down(id: number, point: Point, isFirst: boolean, key: string | undefined): void {
    // Whatever is left from before was lifted where nobody saw it, such as outside of the window.
    if (isFirst) this.#points.clear();
    if (this.#points.size > 1) return;
    this.#points.set(id, point);
    // A second finger moves the view with the first one, and no mark.
    this.isMoving = this.#points.size > 1;
    this.#key = this.isMoving ? undefined : key;
    this.#from = point;
    this.#isDecided = false;
  }

  /** With `canScroll`, a finger that goes up or down is for the page. */
  move(id: number, now: Point, canScroll: boolean): Gesture | undefined {
    const before = this.#points.get(id);
    if (!before) return undefined;
    const other = [...this.#points].find(([one]) => one !== id)?.[1];
    if (other) {
      this.#points.set(id, now);
      return {
        is: "pinch",
        ...pinch(other, before, now),
        middle: { x: (other.x + now.x) / 2, y: (other.y + now.y) / 2 },
      };
    }
    const x = now.x - this.#from.x;
    const y = now.y - this.#from.y;
    if (!this.isMoving) {
      const far = Math.hypot(x, y);
      if (far < TREMBLE) return undefined;
      // The browser can be late to say that it scrolls, but it never does that for what goes to the side.
      if (canScroll && Math.abs(y) > Math.abs(x)) return undefined;
      if (canScroll && Math.abs(y) * 1.2 > Math.abs(x) && !this.#isDecided) {
        this.#isDecided = far >= DECIDED;
        return undefined;
      }
    }
    this.isMoving = true;
    this.#points.set(id, now);
    this.#from = now;
    return { is: "drag", key: this.#key, x, y };
  }

  up(id: number): void {
    if (!this.#points.delete(id)) return;
    const [left] = this.#points.values();
    // The finger that stays goes on from where it is.
    if (left) this.#from = left;
  }
}

/** What two fingers do to the view when one of them moves: it follows their middle, and grows with the way between them. */
export function pinch(other: Point, before: Point, now: Point): { x: number; y: number; by: number } {
  const apart = (point: Point) => Math.max(Math.hypot(point.x - other.x, point.y - other.y), 20);
  return { x: (now.x - before.x) / 2, y: (now.y - before.y) / 2, by: apart(now) / apart(before) };
}
