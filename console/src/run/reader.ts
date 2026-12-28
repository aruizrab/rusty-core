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

/** The dataset or the live run that is open, in a worker of its own. */
export class Reader {
  readonly #worker = new Worker(new URL("worker.js", import.meta.url), { type: "module" });
  readonly #waiting = new Map<number, Waiting>();
  #next = 0;
  /** Why the worker cannot answer any more. */
  #broken: Error | undefined;

  constructor() {
    this.#worker.addEventListener("message", ({ data }: MessageEvent<Answer>) => {
      const waiting = this.#waiting.get(data.number);
      if (!waiting) return;
      if ("progress" in data) return waiting.progress(data.progress);
      this.#waiting.delete(data.number);
      if ("error" in data) waiting.reject(new Error(data.error));
      else waiting.resolve(data.result);
    });
    this.#worker.addEventListener("error", (event) => {
      // Only memory that runs out gets here, because the worker answers with every other error.
      this.#broken = new Error(
        event.message || "The browser stopped reading the run. It may be too large for its memory.",
      );
      for (const waiting of this.#waiting.values()) waiting.reject(this.#broken);
      this.#waiting.clear();
    });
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
