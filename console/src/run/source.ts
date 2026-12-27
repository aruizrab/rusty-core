// What a table of events has to offer, whether it is one of the two kinds of files or comes from a core.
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

/** What an earlier event says about the nodes. */
export type Glimpse = Pick<Row, "node" | "peer" | "kind" | "interface" | "name" | "place">;

/** Gets the events of a table in order. */
export interface Take {
  /** An event before the span. Its nodes can be in the span too, but not say there what they are. */
  before(row: Glimpse): void;
  /** An event of the span. Returns false to get no more. */
  add(row: Row): boolean;
}

export interface Source {
  format: "Parquet" | "JSONL" | "Live";
  /** The version of the columns, if the table itself says it. */
  schema?: number;
  /** How many events there are, or an estimate. */
  events: number;
  isExact: boolean;
  /** If the run is not over and more events can come. */
  goesOn?: boolean;
  /** When the last event happened. */
  end: number;
  read(span: Span, take: Take, progress: (share: number) => void): Promise<{ isCutShort: boolean }>;
  content(place: number): Promise<Content>;
  /** Only `data` of many events, whose places have to rise. */
  data(places: number[]): Promise<(string | undefined)[]>;
  /** The same for `octets`. */
  octets(places: number[]): Promise<(Uint8Array | undefined)[]>;
}
