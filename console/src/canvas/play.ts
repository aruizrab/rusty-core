// Playing a run: which event comes next, what moves now, and how far it is. It knows nothing of a page,
// and gets the time that passes from outside.
import { batch, computed, type ReadonlySignal, type Signal, signal } from "@preact/signals";
import { kindNumber as kinds, NONE, type Run } from "../run/run.ts";
import { firstToFollow, neverArrived } from "../run/view.ts";
import { beginOf } from "./where.ts";

/** How long a message takes to cross the canvas at normal speed, in milliseconds, and how long any other event stays. */
const MESSAGE = 760;
const OTHER = 620;
/** How long a silence is shown, whatever its length is in the run. */
const SILENT = 900;
/** Silence from this length on, in nanoseconds, is shown. */
const NAMED = 1e8;

/** From slow enough to watch one message to fast enough to skim a large run. */
export const SLOWEST = 0.1;
export const FASTEST = 20;

/** What to do as soon as the core has more events: one step, or the next search. */
type Wanted = "step" | { until: Until };

/** What the canvas shows between two events. */
export type Moving =
  /** Nothing happens for this many nanoseconds before the row. */
  | { is: "silent"; row: number; length: number; share: number }
  /** The row happens. The share goes from 0 to 1. */
  | { is: "event"; row: number; share: number };

export type Until = "trouble" | "handover" | "timer" | "report" | "end" | { nodes: ReadonlySet<number> };

export class Play {
  readonly run: Run;
  /** From when on the lines say what happens. A silence before that would be made up. */
  readonly #start: ReadonlySignal<number>;
  /** The rows to play, in order. */
  readonly steps: ReadonlySignal<Int32Array>;
  /** The last event that happened, or `NONE` before the first. It does not have to be a step. */
  readonly row = signal(NONE);
  readonly moving = signal<Moving | undefined>(undefined);
  readonly isPlaying = signal(false);
  readonly speed = signal<number>(1);
  /** If a core can still add events at the end. */
  readonly isLive: boolean;
  /** What waits for them, apart from playing. */
  readonly wanted = signal<Wanted | undefined>(undefined);

  /** The last step that happened, or `NONE`. */
  readonly at = computed(() => stepBefore(this.steps.value, this.row.value + 1));
  readonly isAtEnd = computed(() => this.at.value === this.steps.value.length - 1);
  /** How many steps are left. */
  readonly ahead = computed(() => this.steps.value.length - 1 - this.at.value);
  /** The last row of which everybody can see that it happened: with the last step, also all until the next one at the same moment. */
  readonly seen = computed(() => {
    const moving = this.moving.value;
    if (moving?.is === "event") return moving.row;
    const row = this.row.value;
    if (row === NONE) return NONE;
    const { time, count } = this.run;
    const end = this.steps.value[this.at.value + 1] ?? count;
    let last = row;
    while (last + 1 < end && time[last + 1] === time[row]) last += 1;
    return last;
  });

  /** For what `runUntil` found nothing, as long as the playback stays there and has the same steps. */
  readonly missing = computed(() => {
    const none = this.#none.value;
    if (!none || none.steps !== this.steps.value || this.#place() !== none.from) return undefined;
    // In a silence, the playback goes on already.
    return this.moving.value?.is === "silent" ? undefined : none.until;
  });
  readonly #none = signal<{ until: Until; from: number; steps: Int32Array } | undefined>(undefined);

  /**
   * The lines can have `NONE` for silences between them. For a run that goes on, `before` is the playback of
   * what there was of it until now. This one goes on at the same place.
   */
  constructor(
    run: Run,
    lines: ReadonlySignal<Int32Array>,
    start: ReadonlySignal<number> = signal(run.time[0] ?? 0),
    { isLive = false, before }: { isLive?: boolean; before?: Play | undefined } = {},
  ) {
    this.run = run;
    this.isLive = isLive;
    if (before) {
      for (const key of ["row", "moving", "isPlaying", "speed", "wanted"] as const) {
        (this[key] as Signal<unknown>).value = before[key].peek();
      }
    }
    this.#start = start;
    this.steps = computed(() => lines.value.filter((row) => row !== NONE));
  }

  play(): void {
    if (this.steps.value.length === 0 && !this.isLive) return;
    batch(() => {
      if (this.isAtEnd.value && !this.moving.value && !this.isLive) this.row.value = NONE;
      this.wanted.value = undefined;
      this.isPlaying.value = true;
      if (!this.moving.value && !this.isAtEnd.value) this.#begin(this.at.value + 1);
    });
  }

  /** Does what waited for more events, once there are some or none can come any more. */
  resume(): void {
    if (this.moving.value) return;
    const { value: wanted } = this.wanted;
    batch(() => {
      if (typeof wanted === "object") return this.runUntil(wanted.until);
      if (!this.isAtEnd.value) {
        if (!wanted && !this.isPlaying.value) return;
        this.wanted.value = undefined;
        this.#begin(this.at.value + 1);
      } else if (!this.isLive) {
        this.wanted.value = undefined;
        this.isPlaying.value = false;
      }
    });
  }

  /** What moves now comes to its end first. */
  pause(): void {
    batch(() => {
      this.isPlaying.value = false;
      this.wanted.value = undefined;
      if (this.moving.value?.is === "silent") this.moving.value = undefined;
    });
  }

  /** Stops here, before what moves now has happened. */
  stop(): void {
    batch(() => {
      this.isPlaying.value = false;
      this.wanted.value = undefined;
      this.moving.value = undefined;
    });
  }

  /** Each call is one step, so what still moves arrives at once. While it plays, this ends with the step that moves. */
  stepOn(): void {
    batch(() => {
      const wasPlaying = this.isPlaying.value;
      this.isPlaying.value = false;
      const moving = this.moving.value;
      if (moving) this.#finish(moving.row);
      if (moving && wasPlaying) return;
      if (!this.isAtEnd.value) this.#begin(this.at.value + 1);
      else if (this.isLive) this.wanted.value = "step";
    });
  }

  stepBack(): void {
    batch(() => {
      const wasMoving = this.moving.value !== undefined;
      this.stop();
      if (wasMoving) return;
      const { value: at } = this.at;
      // From an event that the filters hide, back leads to the step before it.
      const isStep = this.steps.value[at] === this.row.value;
      this.row.value = this.steps.value[isStep ? at - 1 : at] ?? NONE;
    });
  }

  /** Everything up to this row has happened. */
  goTo(row: number): void {
    batch(() => {
      this.stop();
      this.row.value = row;
    });
  }

  /** Goes to the next step that fits, and lets only that one play. Without one, everything goes on, and `missing` says so. */
  runUntil(until: Until): void {
    const { value: steps } = this.steps;
    const fits = matcher(this.run, until);
    const from = stepBefore(steps, this.#place() + 1) + 1;
    let at = until === "end" ? Math.max(steps.length - 1, from) : from;
    while (at < steps.length && !fits(steps[at] as number)) at += 1;
    const row = steps[at];
    if (this.isLive && (row === undefined || until === "end")) {
      this.stop();
      this.wanted.value = { until };
      return;
    }
    batch(() => {
      this.#none.value = row === undefined ? { until, from: this.#place(), steps } : undefined;
      if (row === undefined) return;
      this.goTo(steps[at - 1] ?? NONE);
      this.moving.value = { is: "event", row, share: 0 };
    });
  }

  /** Lets this many milliseconds pass. */
  tick(milliseconds: number): void {
    batch(() => {
      let left = milliseconds * this.speed.value;
      while (left > 0) {
        const moving = this.moving.value;
        if (!moving) return;
        const length = moving.is === "silent" ? SILENT : this.run.kind[moving.row] === kinds.sent ? MESSAGE : OTHER;
        const rest = (1 - moving.share) * length;
        if (left < rest) {
          this.moving.value = { ...moving, share: moving.share + left / length };
          return;
        }
        left -= rest;
        if (moving.is === "silent") this.moving.value = { is: "event", row: moving.row, share: 0 };
        else this.#finish(moving.row);
      }
    });
  }

  /** The last event that happened or is happening. What a silence leads to is still to come. */
  #place(): number {
    const moving = this.moving.value;
    return moving?.is === "event" ? moving.row : this.row.value;
  }

  #begin(step: number): void {
    const row = this.steps.value[step] as number;
    const before = this.steps.value[step - 1];
    const { time } = this.run;
    const length = (time[row] as number) - (before === undefined ? this.#start.value : (time[before] as number));
    this.moving.value = length >= NAMED ? { is: "silent", row, length, share: 0 } : { is: "event", row, share: 0 };
  }

  #finish(row: number): void {
    this.row.value = row;
    this.moving.value = undefined;
    if (!this.isPlaying.value) return;
    if (!this.isAtEnd.value) this.#begin(this.at.value + 1);
    else if (!this.isLive) this.isPlaying.value = false;
  }
}

/**
 * Whom to show once a live run has more events, if nobody chose yet: whom the first fault strikes, as in a recording of it.
 * This is only for those who have seen nothing yet or look for faults, because it would surprise anybody else.
 */
export function nextToFollow(before: Run, run: Run, player: Pick<Play, "row" | "moving" | "wanted">) {
  const hasBegun = player.row.peek() !== NONE || player.moving.peek() !== undefined;
  const wanted = player.wanted.peek();
  const looks = typeof wanted === "object" && wanted.until === "trouble";
  const isNew = !before.kind.includes(kinds.fault) && run.kind.includes(kinds.fault);
  return isNew && (looks || !hasBegun) ? { node: firstToFollow(run) } : undefined;
}

/** The last step before a row, or `NONE`. */
export function stepBefore(steps: Int32Array, row: number): number {
  let low = 0;
  let high = steps.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if ((steps[middle] as number) < row) low = middle + 1;
    else high = middle;
  }
  return low - 1;
}

/** If one of these lines after a row is what somebody looks for. */
export function comesAfter(run: Run, lines: Int32Array, row: number, until: Until): boolean {
  const fits = matcher(run, until);
  return lines.some((line) => line !== NONE && line > row && fits(line));
}

/** If something goes wrong in this row that somebody looks for: a fault, or a message that does not arrive. */
export function isTrouble(run: Run, row: number): boolean {
  return run.kind[row] === kinds.fault || run.kind[row] === kinds.lost || neverArrived(run, row);
}

function matcher(run: Run, until: Until): (row: number) => boolean {
  if (typeof until === "object") {
    const { nodes } = until;
    return (row) =>
      run.interface[row] !== NONE && (nodes.has(run.node[row] as number) || nodes.has(run.peer[row] as number));
  }
  switch (until) {
    case "trouble":
      return (row) => isTrouble(run, row);
    case "handover": {
      const begins = new Set(run.radio?.handovers.map(beginOf));
      return (row) => begins.has(row);
    }
    case "timer":
      return (row) => run.kind[row] === kinds.timer_expired;
    case "report":
      return (row) => run.kind[row] === kinds.reported;
    case "end":
      return () => true;
  }
}
