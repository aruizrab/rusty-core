import type { Dataset } from "./files.ts";
import type { About, Part } from "./load.ts";
import type { Run } from "./run.ts";
import type { Content } from "./source.ts";
import type { Answer, Request, Result } from "./worker.ts";

type Without<T, Key extends string> = T extends unknown ? Omit<T, Key> : never;
interface Waiting {
  resolve(result: Result): void;
  reject(error: Error): void;
  progress(share: number): void;
}

/** The dataset that is open, read by a worker of its own. */
export class Reader {
  readonly #worker = new Worker(new URL("worker.js", import.meta.url), { type: "module" });
  readonly #waiting = new Map<number, Waiting>();
  #next = 0;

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
      const error = new Error(
        event.message || "The browser stopped reading the run. It may be too large for its memory.",
      );
      for (const waiting of this.#waiting.values()) waiting.reject(error);
      this.#waiting.clear();
    });
  }

  open(dataset: Dataset): Promise<About> {
    return this.#ask({ do: "open", dataset }) as Promise<About>;
  }

  load(part: Part, progress: (share: number) => void): Promise<{ run: Run; isCut: boolean }> {
    return this.#ask({ do: "load", part }, progress) as Promise<{ run: Run; isCut: boolean }>;
  }

  content(place: number): Promise<Content> {
    return this.#ask({ do: "content", place }) as Promise<Content>;
  }

  close(): void {
    this.#worker.terminate();
    this.#waiting.clear();
  }

  #ask(request: Without<Request, "number">, progress: (share: number) => void = () => {}): Promise<Result> {
    const number = this.#next++;
    return new Promise((resolve, reject) => {
      this.#waiting.set(number, { resolve, reject, progress });
      this.#worker.postMessage({ ...request, number });
    });
  }
}
