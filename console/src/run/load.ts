// Opens a dataset. This runs in a worker, so that the page stays usable meanwhile.
import { derive, Glimpses, unclearReports } from "./derive.ts";
import type { Dataset } from "./files.ts";
import { members } from "./json.ts";
import { openJsonl } from "./jsonl.ts";
import { type Manifest, readManifest } from "./manifest.ts";
import { only } from "./only.ts";
import { openParquet } from "./parquet.ts";
import { kindNumber, LIMIT, type Run, TableBuilder } from "./run.ts";
import type { Source, Span } from "./source.ts";

/** Only the whole run says which phone an event is about, so all of it is in memory for a while. This many events take about 2 GB. */
const SEARCHED = 16_000_000;

/** What part of a run to open. */
export interface Part {
  span?: Span;
  /** Only what is about these phones, with its causes. */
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
      if (!jsonl) throw new Error(`${parquet.name} is damaged or was cut short (${messageOf(error)}).`);
      // A recording that was cut short has no end, where Parquet keeps what is needed to read it.
      notes.push(`${parquet.name} cannot be read, so this comes from ${jsonl.name}.`);
    }
  }
  if (!jsonl) throw new Error("There is no table of events.");
  return openJsonl(jsonl);
}

export interface Loaded {
  run: Run;
  /** If the limit was reached before the end of the part. */
  isCut: boolean;
  /** What is wrong with this part, in sentences for the user. */
  notes: string[];
}

export async function load(
  source: Source,
  part: Part,
  progress: (share: number) => void,
  limit = LIMIT,
  searched = SEARCHED,
): Promise<Loaded> {
  const tooMany = `Phones can be looked up in up to ${searched.toLocaleString("en")} events, and this run has more. Open a span of time instead.`;
  if (part.phones && source.isExact && source.events > searched) throw new Error(tooMany);
  const table = new TableBuilder();
  const earlier = new Glimpses();
  let isCut = false;
  const { isCutShort } = await source.read(
    part.span ?? { from: 0, to: Number.POSITIVE_INFINITY },
    {
      before: (row) => earlier.see(row),
      add: (row) => {
        if (table.count === (part.phones ? searched : limit)) {
          isCut = true;
          return false;
        }
        table.add(row);
        return true;
      },
    },
    progress,
  );
  if (table.count === 0) throw new Error("There is no event in this part of the run.");
  const notes = isCutShort ? ["The last line of the table is not complete, so the recording was cut short there."] : [];
  const goesOn = isCut || (part.span !== undefined && part.span.to < source.end);
  const run = derive(table.finish(), earlier, goesOn);
  await nameByNumber(run, source, earlier);
  if (!part.phones) return { run, isCut, notes };

  if (isCut) throw new Error(tooMany);
  const { phones, missing } = find(run, part.phones);
  const names = missing.join(", ");
  if (phones.size === 0) throw new Error(`There is no phone ${names} in this run.`);
  if (missing.length > 0) notes.push(`There is no phone ${names} in it.`);
  return { ...only(run, phones, limit), notes };
}

/** Finds phones by their names in any spelling, because the user typed them. */
function find(run: Run, typed: string[]): { phones: Set<number>; missing: string[] } {
  const phones = new Set<number>();
  const missing = typed.filter((name) => {
    const found = run.phones.filter(({ node }) => run.nodes[node]?.toLowerCase() === name.toLowerCase());
    for (const { node } of found) phones.add(node);
    return found.length === 0;
  });
  return { phones, missing };
}

/** Finds the phone of reports that only say it by its number, which its first event has. */
async function nameByNumber(run: Run, source: Source, earlier: Glimpses): Promise<void> {
  const reports = unclearReports(run);
  if (reports.length === 0) return;
  const starts = new Map<number, number>();
  for (const { node } of run.phones) {
    const place = earlier.starts.get(run.nodes[node] as string);
    if (place !== undefined) starts.set(place, node);
  }
  for (let row = 0; row < run.count; row++) {
    const node = run.node[row] as number;
    if (run.kind[row] === kindNumber.started && run.roles[node] === "phone") starts.set(run.place[row] as number, node);
  }
  const places = [...starts.keys()].sort((a, b) => a - b);
  const phones = new Map<string, number>();
  for (const [at, data] of (await source.data(places)).entries()) {
    // As text, because the numbers need more digits than JavaScript has.
    const number = data && members(data).get("number");
    if (number) phones.set(number, starts.get(places[at] as number) as number);
  }
  const found = await source.data(reports.map((row) => run.place[row] as number));
  for (const [at, data] of found.entries()) {
    const number = data && members(data).get("phone");
    const phone = number && phones.get(number);
    if (phone !== undefined && phone !== "") run.phone[reports[at] as number] = phone;
  }
}

export function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
