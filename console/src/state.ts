// What the page knows, in one place. Everything on the screen follows from these signals.
import { batch, computed, effect, signal, untracked } from "@preact/signals";
import { type Draft, isUnsaved, opened } from "./build/drafts.ts";
import { type History, textOf } from "./build/scenario.ts";
import type { Open } from "./canvas/between.ts";
import { comesAfter, nextToFollow, Play } from "./canvas/play.ts";
import type { More } from "./canvas/player.tsx";
import { browserCore } from "./core/browser.ts";
import { newStep } from "./core/faults.ts";
import { type Acts, actionsOf, did, nothingDone, rowOf } from "./core/history.ts";
import { Live, type Origin, type Plan } from "./core/live.ts";
import type { Dataset } from "./run/files.ts";
import { type About, type Loaded, messageOf, type Part } from "./run/load.ts";
import { Reader } from "./run/reader.ts";
import { LIMIT, NONE, type Run } from "./run/run.ts";
import { type Filter, firstToFollow, type Group, show, spanOf } from "./run/view.ts";
import { seconds } from "./text.ts";

export type Screen =
  | { is: "start" }
  /** People change a scenario, which is in `draft`. */
  | { is: "build" }
  | { is: "choose"; datasets: Dataset[] }
  /** Without a share, nobody knows how long it takes. */
  | { is: "reading"; name: string; share?: number }
  | { is: "part"; about: About; tried?: Part }
  /** `isLive` if a core can still add events to it. */
  | ({ is: "run"; about: About; part: Part; isLive?: boolean } & Loaded);

export const screen = signal<Screen>({ is: "start" });
/** The scenarios that people change. They stay while one runs, and the first one is open or was the last. */
export const drafts = signal<readonly Draft[]>([]);
export const draft = computed(() => drafts.value[0]);

/** Something was changed in the open one. */
export function changeDraft(history: History): void {
  const [first, ...others] = drafts.peek();
  if (first) drafts.value = [{ ...first, history }, ...others];
}

/** The scenario that runs now, to change it. */
export const source = signal<{ name: string; text: string } | undefined>(undefined);
/** What people did in the live run that is open. */
export const acts = signal<Acts>(nothingDone);
/** If people can do something in the run that is open. */
export const canAct = signal(false);
/** Why the core did not do the last action. */
export const refusal = signal<string | undefined>(undefined);
/** Why the last attempt to open something failed. */
export const problem = signal<string | undefined>(undefined);

export const phone = signal<number | undefined>(undefined);
/** If somebody chose whom to follow. */
let isOwnChoice = false;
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

/** If more can happen in the span that is shown. Nothing that a live run still does comes before what it did. */
const isGrowing = computed(() => {
  const now = screen.value;
  return now.is === "run" && now.isLive === true && span.value.to >= spanOf(now.run).end;
});

/** What the network canvas plays: the lines of the list, so the filters count for both. */
export const play = computed(() => {
  const now = screen.value;
  const before = lastPlay;
  const isLive = isGrowing.value;
  lastPlay =
    now.is === "run" ? untracked(() => new Play(now.run, linesShown, startShown, { isLive, before })) : undefined;
  return lastPlay;
});
/** That of the same run with fewer events, because a live one grows. */
let lastPlay: Play | undefined;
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

// A playback that got to the last event of a live run goes on once there are more, which makes a new one.
effect(() => {
  const player = play.value;
  untracked(() => player?.resume());
});

// Why something was not done is only of interest there.
effect(() => {
  play.value?.row.value;
  refusal.value = undefined;
});

/** The view needs new events this many steps before the last one, so that it rarely has to wait. */
const AHEAD = 12;
effect(() => {
  const player = play.value;
  if (!player?.isLive || isGoingOn.value || isActing.value) return;
  if (player.wanted.value || (player.isPlaying.value && player.ahead.value < AHEAD)) going = goOn();
});

/** Which parts of an open run are on the screen. */
export const layout = signal<"network" | "both" | "messages">("both");

/** The windows with messages on the canvas. They stay while the list alone is on the screen. */
export const windows = signal<Open[]>([]);

let reader: Reader | undefined;
let live: Live | undefined;
/** While the core plays, and what it did is read. */
const isGoingOn = signal(false);
/** The end of that. */
let going: Promise<void> = Promise.resolve();
/** While the core makes the run again because of an action. */
export const isActing = signal(false);
/** How far the core is in a live run, and where that ends. */
export const reached = signal<{ readonly time: number; readonly end: number } | undefined>(undefined);

/** The text of the scenario or the saved run that is open, which has the names of all its steps. */
let made = "";

/** The run that is open as a file, with all that people did in it. */
export async function savedRun(): Promise<Blob> {
  if (!live) throw new Error("No core is running.");
  await going;
  return new Blob([await live.save()], { type: "application/json" });
}

/** The worker that has the files of the open run. */
export function openReader(): Reader {
  if (!reader) throw new Error("No run is open.");
  return reader;
}

export function close(): void {
  reader?.close();
  reader = undefined;
  live?.close();
  live = undefined;
  isGoingOn.value = false;
  isActing.value = false;
  acts.value = nothingDone;
  canAct.value = false;
  refusal.value = undefined;
  reached.value = undefined;
  problem.value = undefined;
  source.value = undefined;
  screen.value = { is: "start" };
  // It can name the scenario that was open.
  globalThis.history?.replaceState(null, "", location.pathname);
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

/** Opens a scenario to change it. One that was changed here before keeps what it was, and so do the others. */
export function build(name: string, text: string, isFile = false): void {
  close();
  drafts.value = opened(drafts.peek(), name, text, isFile);
  screen.value = { is: "build" };
}

/** What the core said about a scenario that somebody built, when it was run and refused. */
export const refused = signal<{ readonly text: string; readonly message: string } | undefined>(undefined);

/** Runs the scenario that is open. If the core refuses it, it stays open and says why. */
export async function runDraft(): Promise<void> {
  const now = draft.peek();
  if (!now) return;
  const text = textOf(now.history);
  const message = await runScenario(now.name, () => text);
  if (message === undefined) return;
  build(now.name, text);
  refused.value = { text, message };
}

/** The text of the open scenario is in a file now. */
export function savedDraft(): void {
  const [first, ...others] = drafts.peek();
  if (first) drafts.value = [{ ...first, saved: textOf(first.history) }, ...others];
}

// The browser asks before the page is closed or loaded again, while there is something to lose.
const hasUnsaved = computed(() => drafts.value.some(isUnsaved));
effect(() => {
  if (!hasUnsaved.value) return;
  const ask = (event: Event) => event.preventDefault();
  globalThis.addEventListener("beforeunload", ask);
  return () => globalThis.removeEventListener("beforeunload", ask);
});

/** Runs a scenario on a core in this page and shows it from its start. `load` gets its text. Returns why that failed. */
export function runScenario(name: string, load: () => string | Promise<string>): Promise<string | undefined> {
  return runFrom(name, async () => ({ scenario: await load() }));
}

/** Runs what somebody saved, with all that was done in it, and shows it from its start. */
export function runSaved(name: string, load: () => Promise<string>): Promise<string | undefined> {
  return runFrom(name, async () => ({ snapshot: await load() }));
}

async function runFrom(name: string, load: () => Promise<Origin>): Promise<string | undefined> {
  close();
  const own = new Reader();
  reader = own;
  screen.value = { is: "reading", name };
  try {
    const origin = await load();
    if (reader !== own) return;
    const core = await browserCore();
    if (reader !== own) {
      core.close();
      return;
    }
    await own.begin();
    const started = await Live.start(core, origin, own).catch((error) => {
      core.close();
      throw error;
    });
    if (reader !== own) {
      started.close();
      return;
    }
    live = started;
    started.onTime = (time) => {
      if (live === started) reached.value = { time, end: started.end };
    };
    await started.goOn();
    if (reader !== own) return;
    if (started.isOver) await own.finish();
    const loaded = await own.load({}, () => {});
    if (reader !== own) return;
    // A saved run is not a scenario that somebody can change.
    source.value = "scenario" in origin ? { name, text: origin.scenario } : undefined;
    made = Object.values(origin).join();
    canAct.value = started.canChange;
    showRun(aboutLive(name, started, loaded), {}, loaded, !started.isOver);
  } catch (error) {
    if (reader !== own) return;
    fail(error);
    return messageOf(error);
  }
}

/** Lets the core go on, and adds what happens to what is shown. */
async function goOn(): Promise<void> {
  const [own, core] = [reader, live];
  if (!own || !core) return;
  isGoingOn.value = true;
  let broken: string | undefined;
  try {
    await core.goOn();
  } catch (error) {
    // What happened until now is still there.
    broken = `The core stopped: ${messageOf(error)}.`;
  }
  try {
    if (reader !== own) return;
    if (core.isOver || broken) await own.finish();
    const loaded = await own.load({}, () => {});
    const now = screen.peek();
    if (reader !== own || now.is !== "run") return;
    const isOver = core.isOver || broken !== undefined || loaded.isCut;
    const about = aboutLive(now.about.name, core, loaded, broken);
    batch(() => {
      const { from, to } = span.peek();
      // A span that somebody chose stays.
      if (to === spanOf(now.run).end) span.value = { from, to: spanOf(loaded.run).end };
      const player = play.peek();
      const next = isOwnChoice || !player ? undefined : nextToFollow(now.run, loaded.run, player);
      if (next) phone.value = next.node;
      screen.value = { is: "run", about, part: {}, ...loaded, isLive: !isOver };
      isGoingOn.value = false;
    });
  } catch (error) {
    if (reader === own) fail(error);
  }
}

/** Does something at the moment that is shown. `plan` gets a name for its step. */
export function act(plan: (step: string) => Plan): Promise<void> {
  const before = acts.value;
  const action = plan(newStep(made, actionsOf(before)));
  return change(async (core, event) => {
    await core.act(action, event);
    return did(before, core.actions);
  });
}

/** Makes the run as it was before the last action, or as it was before that was undone. */
export function undo(by: 1 | -1 = -1): Promise<void> {
  const next = { ...acts.value, at: acts.value.at + by };
  if (!next.lists[next.at]) return Promise.resolve();
  return change(async (core) => {
    await core.repeat(actionsOf(next));
    return next;
  });
}

/** Changes the run that is open, by something that people did. It gets the event after which it happens. */
async function change(how: (core: Live, event: number | undefined) => Promise<Acts>): Promise<void> {
  const [own, core, player] = [reader, live, play.peek()];
  if (!own || !core || !player || isActing.peek()) return;
  isActing.value = true;
  refusal.value = undefined;
  const { moving } = player;
  // What is on its way arrives first.
  if (moving.value?.is === "event") player.goTo(moving.value.row);
  else player.stop();
  const seen = player.seen.value;
  const event = seen === NONE ? undefined : player.run.id[seen];
  if (seen + 1 < core.since) {
    refusal.value = `This run was saved. It can only be changed after what is in the file, from ${seconds(core.saved ?? 0)} s on.`;
    isActing.value = false;
    return;
  }
  try {
    await going;
    if (reader !== own) return;
    const { actions } = core;
    let next: Acts;
    try {
      next = await how(core, event);
    } catch (error) {
      // Half of another run cannot be shown.
      if (core.actions !== actions) throw error;
      if (reader === own) refusal.value = `The core says: ${messageOf(error)}.`;
      return;
    }
    const same = core.firstOther;
    /** Where to see what was done. */
    let place: number | undefined;
    // So what follows at once is there too.
    await core.goOn();
    if (reader !== own) return;
    if (core.isOver) await own.finish();
    const loaded = await own.load({}, () => {});
    const now = screen.peek();
    if (reader !== own || now.is !== "run") return;
    batch(() => {
      showOther(now.run, loaded.run, same);
      acts.value = next;
      const added = actionsOf(next).find((action) => !actions.includes(action));
      place = added && rowOf(loaded.run, added);
      const about = aboutLive(now.about.name, core, loaded);
      screen.value = { is: "run", about, part: {}, ...loaded, isLive: !core.isOver && !loaded.isCut };
    });
    if (place !== undefined) choose(place);
  } catch (error) {
    if (reader === own) fail(error);
  } finally {
    if (reader === own) isActing.value = false;
  }
}

/** Keeps the view where it was in a run that is another one from an event on. */
function showOther(before: Run, run: Run, same: number): void {
  const last = same - 1;
  const isGone = (play.peek()?.row.peek() ?? NONE) > last;
  trail.value = trail.peek().filter((row) => row <= last);
  if (isGone && last >= 0) choose(last);
  else if (isGone) play.peek()?.goTo(NONE);
  const { from, to } = span.peek();
  const { start, end } = spanOf(run);
  span.value = to === spanOf(before).end || from > end ? { from: from > end ? start : from, to: end } : { from, to };
  // Nodes that came later can have other numbers now.
  if (phone.peek() !== undefined) {
    const name = before.nodes[phone.peek() as number];
    const node = run.nodes.indexOf(name as string);
    phone.value = node < 0 ? undefined : node;
  }
}

function aboutLive(name: string, core: Live, { run }: Loaded, broken?: string): About {
  const notes = broken ? [broken] : [];
  if (core.problem) notes.push(`The core gave up on this run: ${core.problem}.`);
  if (core.dropped > 0)
    notes.push(`The core forgot ${core.dropped.toLocaleString("en")} events before they were read.`);
  if (core.saved !== undefined)
    notes.push(
      `This run was saved. What was done in it is there, and you can do more from ${seconds(core.saved)} s on.`,
    );
  const { end } = spanOf(run);
  const { manifest, place } = core;
  return { name, format: "Live", events: run.count, isExact: true, end, manifest, place, notes };
}

export async function openPart(about: About, part: Part): Promise<void> {
  const own = openReader();
  screen.value = { is: "reading", name: about.name, share: 0 };
  try {
    const loaded = await own.load(part, (share) => {
      if (reader === own) screen.value = { is: "reading", name: about.name, share };
    });
    if (reader !== own) return;
    showRun(about, part, loaded);
  } catch (error) {
    if (reader !== own) return;
    if (about.events <= LIMIT) return fail(error);
    // Another part may work, and the files are still open.
    problem.value = messageOf(error);
    screen.value = { is: "part", about, tried: part };
  }
}

function showRun(about: About, part: Part, loaded: Loaded, isLive = false): void {
  const { run } = loaded;
  const { start, end } = spanOf(run);
  const wanted = part.phones?.[0];
  const found = run.phones.find(({ node }) => run.nodes[node]?.toLowerCase() === wanted?.toLowerCase());
  phone.value = found ? found.node : firstToFollow(run);
  isOwnChoice = found !== undefined;
  windows.value = [];
  groups.value = new Set();
  procedure.value = undefined;
  span.value = { from: start, to: end };
  routine.value = false;
  trail.value = [];
  problem.value = undefined;
  screen.value = { is: "run", about, part, ...loaded, isLive };
}

export function follow(node: number | undefined): void {
  isOwnChoice = true;
  phone.value = node;
  const player = play.value;
  player?.stop();
  // The place in the run stays, but why something happened to another phone is not the question any more.
  if (node !== undefined && player && player.run.phone[chosen.value ?? NONE] !== node) trail.value = [];
  // The new phone may have nothing that these let through.
  groups.value = new Set();
  procedure.value = undefined;
}

/** What a search that has found nothing can leave out: the filters if they hide something like that, and otherwise the phone. */
export const moreToShow = computed<More | undefined>(() => {
  const now = screen.value;
  const player = play.value;
  const until = player?.missing.value;
  if (now.is !== "run" || !player || until === undefined) return undefined;
  // Of a live run, the change can make a new playback.
  const look = (change: () => void) => {
    batch(change);
    play.value?.runUntil(until);
  };
  const whole = spanOf(now.run);
  // Without filters, the search has gone through all of this already.
  const isFiltered =
    groups.value.size > 0 ||
    procedure.value !== undefined ||
    span.value.from > whole.start ||
    span.value.to < whole.end;
  const free = {
    phone: phone.value,
    groups: new Set<Group>(),
    procedure: undefined,
    from: whole.start,
    to: whole.end,
    routine: routine.value,
  };
  if (
    isFiltered &&
    comesAfter(now.run, show(now.run, free).lines, player.moving.value?.row ?? player.row.value, until)
  ) {
    return {
      problem: "The filters let nothing like that through any more.",
      offer: "Look without filters",
      look: () =>
        look(() => {
          groups.value = new Set();
          procedure.value = undefined;
          span.value = { from: whole.start, to: whole.end };
        }),
    };
  }
  if (phone.value === undefined) return undefined;
  return {
    problem: "Nothing like that comes for this phone any more.",
    offer: "Look in the whole network",
    look: () => look(() => follow(undefined)),
  };
});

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
