// What a table file has to offer, whichever of the two formats it has.
import type { Row } from "./run.ts";

/** What there is to know about an event apart from the columns in memory. Numbers are text, because they can need 64 bits. */
export interface Content {
  id: string;
  cause?: string;
  label?: string;
  timer?: string;
  expires?: string;
  octets?: Uint8Array;
  /** JSON, as it was written. */
  data?: string;
}

/** A span of time in nanoseconds, both ends included. */
export interface Span {
  from: number;
  to: number;
}

export interface Source {
  format: "Parquet" | "JSONL";
  /** How many events there are, or an estimate. */
  events: number;
  isExact: boolean;
  /** When the last event happened. */
  end: number;
  /** Hands every event of the span to `add`, in order, until that returns false. */
  read(span: Span, add: (row: Row) => boolean, progress: (share: number) => void): Promise<void>;
  content(place: number): Promise<Content>;
}
