import type { Capture, Messages } from "./capture.ts";
import type { Dataset } from "./files.ts";
import type { Appended } from "./live.ts";
import type { About, Loaded, Part } from "./load.ts";
import type { Content } from "./source.ts";
import type { Answer, Request, Result } from "./worker.ts";

type Without<T, Key extends string> = T extends unknown ? Omit<T, Key> : never;
interface Waiting {
  resolve(result: Result): void;
  reject(error: Error): void;
  progress(share: number): void;
}

/** A damaged file can keep the worker busy for hours. The largest runs need a few seconds for a step. */
const PATIENCE = 60;

/**
 * A worker from a file has only the policy that its server sends, and a static page has none to send. One from a blob
 * takes over that of the page (https://www.w3.org/TR/CSP3/#security-inherit-csp), so whatever a file could make it
 * do, it reaches no other server and runs no text. The page has to allow `blob:` for workers.
 */
const START = URL.createObjectURL(
  new Blob([`import ${JSON.stringify(new URL("worker.js", import.meta.url).href)};`], { type: "text/javascript" }),
);

/** The dataset or the live run that is open, in a worker of its own. */
export class Reader {
  readonly #worker = new Worker(START, { type: "module" });
  readonly #waiting = new Map<number, Waiting>();
  #next = 0;
  /** Why the worker cannot answer any more. */
  #broken: Error | undefined;
  /** For how many seconds nothing came from the worker while something waits for it. */
  #silence = 0;
  readonly #clock = setInterval(() => {
    this.#silence = this.#waiting.size > 0 ? this.#silence + 1 : 0;
    if (this.#silence < PATIENCE) return;
    this.#break(new Error(`The browser got nowhere with this run for ${PATIENCE} seconds. Its file may be damaged.`));
  }, 1000);

  constructor() {
    this.#worker.addEventListener("message", ({ data }: MessageEvent<Answer>) => {
      this.#silence = 0;
      const waiting = this.#waiting.get(data.number);
      if (!waiting) return;
      if ("progress" in data) return waiting.progress(data.progress);
      this.#waiting.delete(data.number);
      if ("error" in data) waiting.reject(new Error(data.error));
      else waiting.resolve(data.result);
    });
    this.#worker.addEventListener("error", (event) => {
      // Only memory that runs out gets here, because the worker answers with every other error.
      this.#break(
        new Error(event.message || "The browser stopped reading the run. It may be too large for its memory."),
      );
    });
  }

  #break(error: Error): void {
    this.#broken = error;
    const waiting = [...this.#waiting.values()];
    this.close();
    for (const { reject } of waiting) reject(error);
  }

  open(dataset: Dataset): Promise<About> {
    return this.#ask({ do: "open", dataset }) as Promise<About>;
  }

  /** Gets ready for the events of a core. */
  async begin(): Promise<void> {
    await this.#ask({ do: "begin" });
  }

  /** Takes an answer of the core with events. What comes later is behind them. */
  append(answer: Uint8Array): Promise<Appended> {
    return this.#ask({ do: "append", answer }) as Promise<Appended>;
  }

  /** Forgets all but the first events of a core, because the run goes on in another way from there. */
  async cut(events: number): Promise<void> {
    await this.#ask({ do: "cut", events });
  }

  /** The run is over, so no more events come. */
  async finish(): Promise<void> {
    await this.#ask({ do: "finish" });
  }

  load(part: Part, progress: (share: number) => void): Promise<Loaded> {
    return this.#ask({ do: "load", part }, progress) as Promise<Loaded>;
  }

  content(place: number): Promise<Content> {
    return this.#ask({ do: "content", place }) as Promise<Content>;
  }

  /** Messages as a file for Wireshark. */
  capture(messages: Messages): Promise<Capture> {
    return this.#ask({ do: "capture", messages }) as Promise<Capture>;
  }

  close(): void {
    clearInterval(this.#clock);
    this.#worker.terminate();
    this.#waiting.clear();
  }

  #ask(request: Without<Request, "number">, progress: (share: number) => void = () => {}): Promise<Result> {
    if (this.#broken) return Promise.reject(this.#broken);
    const number = this.#next++;
    return new Promise((resolve, reject) => {
      this.#waiting.set(number, { resolve, reject, progress });
      this.#worker.postMessage({ ...request, number });
    });
  }
}
