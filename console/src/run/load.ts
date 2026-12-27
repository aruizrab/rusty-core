// Opens a dataset. This runs in a worker, so that the page stays usable meanwhile.
import { derive } from "./derive.ts";
import type { Dataset } from "./files.ts";
import { openJsonl } from "./jsonl.ts";
import { type Manifest, readManifest } from "./manifest.ts";
import { openParquet } from "./parquet.ts";
import { LIMIT, type Row, type Run, TableBuilder } from "./run.ts";
import type { Source, Span } from "./source.ts";

/** What part of a run to open. */
export interface Part {
  span?: Span;
  /** Only what these phones do, and what the core does for them. */
  phones?: string[];
}

/** What is known about a run before it is loaded. */
export interface About {
  name: string;
  format: Source["format"];
  events: number;
  isExact: boolean;
  end: number;
  manifest?: Manifest;
  /** What is wrong with the dataset, in sentences for the user. */
  notes: string[];
}

export async function open(dataset: Dataset): Promise<{ about: About; source: Source }> {
  const notes: string[] = [];
  const source = await openTable(dataset, notes);
  const { format, events, isExact, end } = source;
  if (events === 0) throw new Error("There is no event in this run.");
  let manifest: Manifest | undefined;
  if (dataset.manifest) {
    try {
      manifest = readManifest(await dataset.manifest.text());
    } catch {
      notes.push("manifest.json cannot be read, so the recording was probably cut short.");
    }
  }
  const about = { name: dataset.name, format, events, isExact, end, notes, ...(manifest && { manifest }) };
  return { about, source };
}

async function openTable({ parquet, jsonl }: Dataset, notes: string[]): Promise<Source> {
  if (parquet) {
    try {
      return await openParquet(parquet);
    } catch (error) {
      if (!jsonl) throw new Error(`${parquet.name} cannot be read: ${messageOf(error)}`);
      // A recording that was cut short has no end, where Parquet keeps what is needed to read it.
      notes.push(`${parquet.name} cannot be read, so this comes from ${jsonl.name}.`);
    }
  }
  if (!jsonl) throw new Error("There is no table of events.");
  return openJsonl(jsonl);
}

export async function load(
  source: Source,
  part: Part,
  progress: (share: number) => void,
  limit = LIMIT,
): Promise<{ run: Run; isCut: boolean }> {
  const table = new TableBuilder();
  const wanted = part.phones && follow(new Set(part.phones));
  let isCut = false;
  await source.read(
    part.span ?? { from: 0, to: Number.POSITIVE_INFINITY },
    (row) => {
      if (wanted && !wanted(row)) return true;
      if (table.count === limit) {
        isCut = true;
        return false;
      }
      table.add(row);
      return true;
    },
    progress,
  );
  if (table.count === 0) throw new Error("There is no event in this part of the run.");
  return { run: derive(table.finish()), isCut };
}

/** Tells which events are about some phones, while they are read: theirs, and all that these lead to. */
function follow(phones: Set<string>): (row: Row) => boolean {
  // One bit for each number of an event would do, but events of a large run are far apart.
  const events = new Set<number>();
  return (row) => {
    const isTheirs = phones.has(row.node) || (typeof row.peer === "string" && phones.has(row.peer));
    const isOnRadio = row.interface === "n1" || row.interface === "radio";
    const follows = !isOnRadio && row.kind !== "started" && typeof row.cause === "number" && events.has(row.cause);
    if (!isTheirs && !follows) return false;
    events.add(row.id);
    return true;
  };
}

export function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
