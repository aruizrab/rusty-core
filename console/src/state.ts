// What the page knows, in one place. Everything on the screen follows from these signals.
import { batch, computed, effect, signal } from "@preact/signals";
import { Play } from "./canvas/play.ts";
import type { Dataset } from "./run/files.ts";
import { type About, type Loaded, messageOf, type Part } from "./run/load.ts";
import { Reader } from "./run/reader.ts";
import { LIMIT, NONE } from "./run/run.ts";
import { type Filter, type Group, show, spanOf } from "./run/view.ts";

export type Screen =
  | { is: "start" }
  | { is: "choose"; datasets: Dataset[] }
  | { is: "reading"; name: string; share: number }
  | { is: "part"; about: About; tried?: Part }
  | ({ is: "run"; about: About; part: Part } & Loaded);

export const screen = signal<Screen>({ is: "start" });
/** Why the last attempt to open something failed. */
export const problem = signal<string | undefined>(undefined);

export const phone = signal<number | undefined>(undefined);
export const groups = signal<ReadonlySet<Group>>(new Set());
export const procedure = signal<number | undefined>(undefined);
export const span = signal<{ from: number; to: number }>({ from: 0, to: 0 });
export const routine = signal(false);

/** The rows that were chosen, one after the other. The last one is open. */
export const trail = signal<number[]>([]);
export const chosen = computed(() => trail.value.at(-1));

export const filter = computed<Filter>(() => ({
  phone: phone.value,
  groups: groups.value,
  procedure: procedure.value,
  ...span.value,
  routine: routine.value,
}));
export const shown = computed(() =>
  screen.value.is === "run"
    ? show(screen.value.run, filter.value)
    : { lines: new Int32Array(), hidden: new Int32Array(), events: 0 },
);

/** What the network canvas plays: the lines of the list, so the filters count for both. */
export const play = computed(() => {
  const now = screen.value;
  return now.is === "run" ? new Play(now.run, linesShown, startShown) : undefined;
});
const linesShown = computed(() => shown.value.lines);
const startShown = computed(() => span.value.from);

/** The event that the list and the details are at: the one that happens now, or the one that was chosen. */
export const current = computed(() => play.value?.moving.value?.row ?? chosen.value);

// What is chosen is also the place of the playback, whichever of the two changes.
effect(() => {
  const player = play.value;
  if (!player || player.isPlaying.value || player.moving.value) return;
  const row = player.row.value;
  if (row >= 0) choose(row);
  else if (chosen.peek() !== undefined) trail.value = [];
});
effect(() => {
  const row = chosen.value;
  const player = play.peek();
  if (row !== undefined && player && row !== player.row.peek()) player.goTo(row);
});

/** Which parts of an open run are on the screen. */
export const layout = signal<"network" | "both" | "messages">("both");

let reader: Reader | undefined;

/** The worker that has the files of the open run. */
export function openReader(): Reader {
  if (!reader) throw new Error("No run is open.");
  return reader;
}

export function close(): void {
  reader?.close();
  reader = undefined;
  problem.value = undefined;
  screen.value = { is: "start" };
}

function fail(error: unknown): void {
  close();
  problem.value = messageOf(error);
}

export async function openDataset(dataset: Dataset): Promise<void> {
  close();
  const own = new Reader();
  reader = own;
  screen.value = { is: "reading", name: dataset.name, share: 0 };
  try {
    const about = await own.open(dataset);
    if (reader !== own) return;
    if (about.events > LIMIT) screen.value = { is: "part", about };
    else await openPart(about, {});
  } catch (error) {
    if (reader === own) fail(error);
  }
}

export async function openPart(about: About, part: Part): Promise<void> {
  const own = openReader();
  screen.value = { is: "reading", name: about.name, share: 0 };
  try {
    const loaded = await own.load(part, (share) => {
      if (reader === own) screen.value = { is: "reading", name: about.name, share };
    });
    if (reader !== own) return;
    const { run } = loaded;
    const { start, end } = spanOf(run);
    const wanted = part.phones?.[0];
    const first =
      run.phones.find(({ node }) => run.nodes[node]?.toLowerCase() === wanted?.toLowerCase()) ?? run.phones[0];
    phone.value = first?.node;
    groups.value = new Set();
    procedure.value = undefined;
    span.value = { from: start, to: end };
    routine.value = false;
    trail.value = [];
    problem.value = undefined;
    screen.value = { is: "run", about, part, ...loaded };
  } catch (error) {
    if (reader !== own) return;
    if (about.events <= LIMIT) return fail(error);
    // Another part may work, and the files are still open.
    problem.value = messageOf(error);
    screen.value = { is: "part", about, tried: part };
  }
}

export function follow(node: number | undefined): void {
  phone.value = node;
  const player = play.value;
  player?.stop();
  // The place in the run stays, but why something happened to another phone is not the question any more.
  if (node !== undefined && player && player.run.phone[chosen.value ?? NONE] !== node) trail.value = [];
  // The new phone may have nothing that these let through.
  groups.value = new Set();
  procedure.value = undefined;
}

/** Goes to an event of a phone and shows only what belongs to the same procedure. */
export function showProcedure(row: number): void {
  const player = play.peek();
  if (!player) return;
  const { phone: about, procedure: kind } = player.run;
  batch(() => {
    follow(about[row]);
    procedure.value = kind[row];
    choose(row);
  });
}

/** Opens an event and goes there, also if it is the one that was open before a playback went on. */
export function choose(row: number): void {
  batch(() => {
    const player = play.peek();
    if (player && (player.row.peek() !== row || player.moving.peek())) player.goTo(row);
    if (chosen.peek() !== row) trail.value = [...trail.peek().slice(-99), row];
  });
}
