// A run that goes on while somebody looks at it. The view leads: the core stays a little ahead of what is
// shown, and stands still when that is enough.
import {
  Capability,
  ControlService,
  type Run as CoreRun,
  type HelloResponse,
  RunState,
} from "../generated/rusty_core/control/v1alpha1/control_pb.js";
import type { Appended } from "../run/live.ts";
import type { Manifest } from "../run/manifest.ts";
import { Client, type Transport } from "./client.ts";

/** How many new events to get at least, and which part of all that there are, so that reading them again and again stays cheap. */
const FEWEST = 500;
const SHARE = 0.25;
/** The core keeps only so many octets of events, so it waits when this many of them were not read yet. */
const UNREAD = 50_000;
/** The first step into the run in nanoseconds of virtual time. Later ones follow from how much happens. */
const FIRST = 1e9;
/** How often to ask whether the core is there, in milliseconds. */
const ASK = 15;

/** The code of an error that says that an event was there already (gRPC's `OUT_OF_RANGE`). */
const PASSED = 11;

/** How many events to do before they are read. */
const PIECE = 5_000;

const { method } = ControlService;

/** An action that has not happened yet. */
export type Plan = Pick<Action, "title" | "node" | "line" | "change">;

/** What a run is made from: a scenario, or a run that was saved with all that people did in it. */
export type Origin = { scenario: string } | { snapshot: string };

const made = (client: Client, origin: Origin): Promise<CoreRun> =>
  "snapshot" in origin ? client.call(method.restoreRun, origin) : client.call(method.createRun, origin);

/** Takes the events of a run, one answer after the other. */
export interface Sink {
  append(answer: Uint8Array): Promise<Appended>;
  /** Forgets all but the first events, because the run goes on in another way from there. */
  cut(events: number): void | Promise<void>;
}

/** Something that people did in a run. The scenario and all of these make the same run again. */
export interface Action {
  /** What it did, for people. */
  readonly title: string;
  /** To whom, if it strikes a node. */
  readonly node?: string;
  /** Where, if it strikes messages: between which nodes, and how many of them or for how long, if it ends before the run. */
  readonly line?: {
    readonly nodes: readonly [string, string];
    readonly strikes: number | undefined;
    readonly seconds: number | undefined;
  };
  /** A piece of a scenario, whose times count from the moment of the action. */
  readonly change: string;
  /** The number of the event after which it happened. Without one, it happened at the start. */
  readonly after: number | undefined;
  /** How many events the run had before it. */
  readonly events: number;
  /** The number of the event that stands for it. What follows from it goes back to that one. */
  readonly event: number;
}

export class Live {
  readonly #client: Client;
  readonly #sink: Sink;
  readonly #origin: Origin;
  /** How many events it had when it was made. Before that, nothing can be done in it. */
  since = 0;
  /** The same as a time in nanoseconds, if it was made from a saved run. */
  saved: number | undefined;
  /** Ends when nobody follows the run any more. */
  #followed = new AbortController();
  /** The answer that the sink takes now. */
  #taking: Promise<unknown> = Promise.resolve();
  /** If the core can change a run that goes on. */
  readonly canChange: boolean;
  /** After how many events the last change of `actions` made it another run. */
  firstOther = 0;
  /** What people did in it until now, in this order. */
  actions: readonly Action[] = [];
  #run: CoreRun;
  #got = 0;
  /** How far the core went the last time that it was asked to go on. */
  #step = FIRST;
  /** Why no more events come. */
  #broken: Error | undefined;
  #onEvents = () => {};
  /** Gets the virtual time of the core while it goes on. */
  onTime: (time: number) => void = () => {};
  /** How many events the core forgot before they were read. */
  dropped = 0;
  readonly manifest: Manifest;
  /** Where the core is, to follow "a core". */
  readonly place: string;

  static async start(transport: Transport, origin: Origin, sink: Sink): Promise<Live> {
    const client = new Client(transport);
    const hello = await client.call(method.hello, {});
    const live = new Live(client, transport.place, hello, origin, await made(client, origin), sink);
    // To read its events while it is on its way, because the core forgets them when nobody does.
    live.#run = await live.#wait(live.#run);
    if ("snapshot" in origin) {
      live.since = Number(live.#run.events);
      live.saved = Number(live.#run.timeNs);
    }
    await live.#read();
    return live;
  }

  private constructor(client: Client, place: string, hello: HelloResponse, origin: Origin, run: CoreRun, sink: Sink) {
    this.#client = client;
    this.place = place;
    this.#run = run;
    this.canChange = hello.capabilities.includes(Capability.CHANGE);
    this.#origin = origin;
    this.#sink = sink;
    const { version } = hello;
    const commit = version.split("+")[1];
    this.manifest = {
      version,
      ...(commit !== undefined && { commit }),
      scenario: run.scenarioSha256,
      seed: String(run.seed),
      isNewer: false,
      repeatable: true,
      replacedIdentities: false,
      hiddenUserPackets: false,
      isFork: false,
      wasStopped: false,
    };
    void this.#follow(0);
  }

  /** The virtual time at which the scenario ends. */
  get end(): number {
    return Number(this.#run.endNs);
  }

  /** If nothing can happen in it any more. */
  get isOver(): boolean {
    return this.#run.state === RunState.ENDED || this.#run.state === RunState.FAILED;
  }

  /** Why the core gave up on the run, if it did. */
  get problem(): string | undefined {
    return this.#run.problem || undefined;
  }

  /** Lets the core go on until there are enough new events, or the run is over. All of them were read then. */
  async goOn(): Promise<void> {
    const wanted = this.#got + Math.max(FEWEST, this.#got * SHARE);
    while (!this.isOver && this.#got < wanted) {
      const before = this.#got;
      const until = Math.min(Number(this.#run.timeNs) + this.#step, this.end);
      await this.#to(until, wanted);
      await this.#read();
      // A quiet network needs longer steps, and a busy one shorter ones.
      const share = (this.#got - before) / (wanted - before);
      if (share < 0.5) this.#step *= 2;
      else if (share > 2) this.#step = Math.max(this.#step / 2, 1e6);
    }
  }

  /**
   * Does something right after an event, or at the start of the run. From there on it is another run, so what the core
   * did after that event is gone, with later actions. If the core refuses, everything stays as it was.
   */
  async act(plan: Plan, event: number | undefined): Promise<void> {
    const kept = this.actions.filter((action) => event !== undefined && action.event <= event);
    await this.#replace(kept, async (start) => {
      const place = await this.#stepTo(start, event);
      const done = await this.#client.call(method.changeRun, { run: place.run, change: plan.change });
      const action = { ...plan, after: event, events: Number(place.events), event: Number(done.event) };
      return { run: done.run ?? place, events: action.events, actions: [...kept, action] };
    });
  }

  /** Does these actions instead, which come from an earlier state of `actions`. Everything before the first other one stays. */
  async repeat(actions: readonly Action[]): Promise<void> {
    const same = actions.findIndex((action, at) => action !== this.actions[at]);
    const kept = same < 0 ? actions : actions.slice(0, same);
    const others = [actions[kept.length], this.actions[kept.length]].filter((action) => action !== undefined);
    const [first] = others.sort((one, other) => one.events - other.events);
    if (!first) return;
    await this.#replace(kept, async (start) => {
      const run = await this.#stepTo(start, first.after);
      return { run, events: Number(run.events), actions: kept };
    });
    for (const action of actions.slice(kept.length)) {
      const last = action.after ?? 0;
      // The core forgets events that nobody reads for too long.
      for (let next = this.#got; next < last; ) {
        next = Math.min(next + PIECE, last);
        this.#run = await this.#stepTo(this.#run, next);
        await this.#read();
      }
      const { run } = await this.#client.call(method.changeRun, { run: this.#run.run, change: action.change });
      this.#run = run ?? this.#run;
      this.actions = [...this.actions, action];
    }
    await this.#read();
  }

  /** The run as a file, with all that was done in it. The same version of the core makes the same run from it. */
  async save(): Promise<string> {
    const { snapshot } = await this.#client.call(method.saveRun, { run: this.#run.run });
    return snapshot;
  }

  /** Makes a new run with some of the actions, and takes it instead of this one once `prepare` is done with it. */
  async #replace(
    kept: readonly Action[],
    prepare: (run: CoreRun) => Promise<{ run: CoreRun; events: number; actions: readonly Action[] }>,
  ): Promise<void> {
    if (this.dropped > 0)
      throw new Error("The core forgot a part of this run, so nothing can be changed in it any more.");
    let run = await made(this.#client, this.#origin);
    const { run: name } = run;
    try {
      run = await this.#wait(run);
      for (const { change, after } of kept) {
        run = await this.#stepTo(run, after);
        run = (await this.#client.call(method.changeRun, { run: name, change })).run ?? run;
      }
      const next = await prepare(run);
      this.#followed.abort();
      await this.#taking;
      await this.#sink.cut(next.events);
      const before = this.#run.run;
      this.#run = next.run;
      this.#got = next.events;
      this.actions = next.actions;
      this.firstOther = next.events;
      this.#followed = new AbortController();
      void this.#follow(next.events);
      await this.#client.call(method.deleteRun, { run: before });
    } catch (error) {
      if (this.#run.run !== name) await this.#client.call(method.deleteRun, { run: name });
      throw error;
    }
    await this.#read();
  }

  /** Lets a run go on until an event has happened, with all that happens in the same step. */
  async #stepTo(run: CoreRun, event: number | undefined): Promise<CoreRun> {
    if (event === undefined) return run;
    try {
      const to = { case: "event", value: BigInt(event) } as const;
      return await this.#wait(await this.#client.call(method.step, { run: run.run, to }));
    } catch (error) {
      // It came with the last action.
      if ((error as { code?: unknown }).code === PASSED) return run;
      throw error;
    }
  }

  async #wait(run: CoreRun): Promise<CoreRun> {
    let now = run;
    while (now.state === RunState.PLAYING || now.state === RunState.RESTORING) {
      await new Promise((resolve) => setTimeout(resolve, ASK));
      now = await this.#client.call(method.getRun, { run: run.run });
    }
    if (now.problem) throw new Error(now.problem);
    return now;
  }

  close(): void {
    this.#followed.abort();
    this.#client.close();
  }

  /** Plays to a virtual time, or less far if that is far more than what is wanted or can be read in time. */
  async #to(until: number, wanted: number): Promise<void> {
    const { run } = this.#run;
    this.#run = await this.#client.call(method.play, { run, untilNs: BigInt(Math.round(until)) });
    while (this.#run.state === RunState.PLAYING) {
      await new Promise((resolve) => setTimeout(resolve, ASK));
      const events = Number(this.#run.events);
      const isEnough = events > wanted * 2 || events - this.#got > UNREAD;
      this.#run = await (isEnough
        ? this.#client.call(method.pause, { run })
        : this.#client.call(method.getRun, { run }));
      this.onTime(Number(this.#run.timeNs));
    }
  }

  /** Waits for all events that there are. */
  async #read(): Promise<void> {
    const all = Number(this.#run.events);
    while (this.#got < all) {
      if (this.#broken) throw this.#broken;
      await new Promise<void>((resolve) => {
        this.#onEvents = resolve;
      });
    }
  }

  async #follow(after: number): Promise<void> {
    const { signal } = this.#followed;
    try {
      const request = { run: this.#run.run, after: BigInt(after) };
      for await (const answer of this.#client.stream(method.streamEvents, request, signal)) {
        if (signal.aborted) return;
        const taking = this.#sink.append(answer);
        this.#taking = taking.catch(() => {});
        const { cursor, dropped } = await taking;
        if (signal.aborted) return;
        this.#got = cursor;
        this.dropped += dropped;
        this.#onEvents();
      }
    } catch (error) {
      if (signal.aborted) return;
      this.#broken = error instanceof Error ? error : new Error(String(error));
      this.#onEvents();
    }
  }
}
