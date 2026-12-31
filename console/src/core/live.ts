// A run that goes on while somebody looks at it. The view leads: the core stays a little ahead of what is
// shown, and stands still when that is enough.
import { ControlService, type Run as CoreRun, RunState } from "../generated/rusty_core/control/v1alpha1/control_pb.js";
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

const { method } = ControlService;

export class Live {
  readonly #client: Client;
  readonly #append: (answer: Uint8Array) => Promise<Appended>;
  readonly #ended = new AbortController();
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

  /** `append` takes each answer with events, one after the other. */
  static async start(
    transport: Transport,
    scenario: string,
    append: (answer: Uint8Array) => Promise<Appended>,
  ): Promise<Live> {
    const client = new Client(transport);
    const { version } = await client.call(method.hello, {});
    return new Live(client, transport.place, version, await client.call(method.createRun, { scenario }), append);
  }

  private constructor(
    client: Client,
    place: string,
    version: string,
    run: CoreRun,
    append: (answer: Uint8Array) => Promise<Appended>,
  ) {
    this.#client = client;
    this.place = place;
    this.#run = run;
    this.#append = append;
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
    void this.#follow();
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

  close(): void {
    this.#ended.abort();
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

  async #follow(): Promise<void> {
    const { signal } = this.#ended;
    try {
      const answers = this.#client.stream(method.streamLabeledEvents, { run: this.#run.run }, signal);
      for await (const answer of answers) {
        const { cursor, dropped } = await this.#append(answer);
        this.#got = cursor;
        this.dropped += dropped;
        this.#onEvents();
      }
    } catch (error) {
      this.#broken = error instanceof Error ? error : new Error(String(error));
      this.#onEvents();
    }
  }
}
