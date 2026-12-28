// Opens a dataset. This runs in a worker, so that the page stays usable meanwhile.
import { derive, Glimpses, unclearReports } from "./derive.ts";
import type { Dataset } from "./files.ts";
import { copied, members } from "./json.ts";
import { openJsonl } from "./jsonl.ts";
import { type Manifest, readManifest, SCHEMA } from "./manifest.ts";
import { only } from "./only.ts";
import { openParquet } from "./parquet.ts";
import { MOST_SITES, type Numbers, radioOf, type Site, siteOf } from "./radio.ts";
import { kindNumber, LIMIT, type Run, SEARCHED, TableBuilder } from "./run.ts";
import type { Source, Span } from "./source.ts";

/** One of a real run has a few thousand octets. */
const LARGEST_MANIFEST = 1 << 20;
/** What the console says itself is much shorter. */
const LONGEST_MESSAGE = 500;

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
  /** Where the core of a live run is, such as "in this browser". */
  place?: string;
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
      if (dataset.manifest.size > LARGEST_MANIFEST) throw new Error("It is too large.");
      manifest = readManifest(await dataset.manifest.text());
    } catch {
      notes.push("manifest.json cannot be read, so the recording was probably cut short.");
    }
  }
  const table = format === "Parquet" ? "parquet" : "jsonl";
  const octets = manifest?.octets?.[table];
  if (octets !== undefined && octets !== dataset[table]?.size) {
    notes.push("The table of events does not have the size that manifest.json says, so it was cut short or changed.");
  }
  if (manifest?.isNewer || (source.schema ?? 0) > SCHEMA) {
    notes.push("A newer version of Rusty Core wrote this, so what the console shows can be wrong.");
  }
  const about = { name: dataset.name, format, events, isExact, end, notes, ...(manifest && { manifest }) };
  return { about, source };
}

async function openTable({ parquet, jsonl }: Dataset, notes: string[]): Promise<Source> {
  if (parquet?.size === 0) {
    // It gets its rows only when the recording ends.
    const empty = `${parquet.name} is still empty, so the recording goes on or was cut short`;
    if (!jsonl) throw new Error(`${empty}.`);
    notes.push(`${empty}. This comes from ${jsonl.name}.`);
  } else if (parquet) {
    try {
      return await openParquet(parquet);
    } catch (error) {
      if (!jsonl) throw error;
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
  const { numbers, sites, ...loaded } = await loadRows(source, part, progress, limit, searched);
  loaded.run.radio = await radioOf(loaded.run, source, numbers, sites);
  return loaded;
}

/** With what only the first event of each node says, wherever it is. */
interface Rows extends Loaded {
  numbers: Numbers;
  sites: Site[];
}

async function loadRows(
  source: Source,
  part: Part,
  progress: (share: number) => void,
  limit: number,
  searched: number,
): Promise<Rows> {
  const { span, phones } = part;
  const tooMany = `Phones can be looked up in up to ${searched.toLocaleString("en")} events, and this run has more. Open a span of time instead.`;
  if (phones && source.isExact && source.events > searched) throw new Error(tooMany);
  if (!span && !phones) return read(source, undefined, limit, progress);

  if (source.events <= searched) {
    const whole = await read(source, undefined, searched, progress);
    if (!whole.isCut) {
      if (span) return within(whole, span, source.end, limit);
      const { found, missing } = find(whole.run, phones ?? []);
      const names = missing.join(", ");
      if (found.size === 0) throw new Error(`There is no phone ${names} in this run.`);
      const notes = missing.length > 0 ? [`There is no phone ${names} in it.`] : [];
      return { ...whole, ...only(whole.run, { phones: found }, limit), notes: [...whole.notes, ...notes] };
    }
  }
  if (!span) throw new Error(tooMany);
  const loaded = await read(source, span, limit, progress);
  if (span.from > 0) {
    loaded.notes.push(
      "The run is too large to look at what came before. So what began there can lack its phone and procedure, and is then missing from the list of the phone.",
    );
  }
  return loaded;
}

function within(whole: Rows, span: Span, end: number, limit: number): Rows {
  const part = only(whole.run, { span }, limit);
  if (part.run.count === 0) throw new Error(NOTHING);
  part.run.goesOn ||= span.to < end;
  return { ...whole, ...part };
}

const NOTHING = "There is no event in this part of the run.";

async function read(
  source: Source,
  span: Span | undefined,
  limit: number,
  progress: (share: number) => void,
): Promise<Rows> {
  const table = new TableBuilder();
  const earlier = new Glimpses();
  let isCut = false;
  const { isCutShort } = await source.read(
    span ?? { from: 0, to: Number.POSITIVE_INFINITY },
    {
      before: (row) => earlier.see(row),
      add: (row) => {
        if (table.count === limit) {
          isCut = true;
          return false;
        }
        table.add(row);
        return true;
      },
    },
    progress,
  );
  if (table.count === 0) throw new Error(span ? NOTHING : "There is no event in this run.");
  const notes = isCutShort ? ["The last line of the table is not complete, so the recording was cut short there."] : [];
  const run = derive(
    table.finish(),
    earlier,
    isCut || source.goesOn === true || (span !== undefined && span.to < source.end),
  );
  const { numbers, sites } = await startsOf(run, source, earlier);
  await nameByNumber(run, source, numbers);
  return { run, isCut, notes, numbers, sites };
}

/** Finds phones by their names in any spelling, because the user typed them. */
function find(run: Run, typed: string[]): { found: Set<number>; missing: string[] } {
  const found = new Set<number>();
  const missing = typed.filter((name) => {
    const same = run.phones.filter(({ node }) => run.nodes[node]?.toLowerCase() === name.toLowerCase());
    for (const { node } of same) found.add(node);
    return same.length === 0;
  });
  return { found, missing };
}

/** What the first event of each phone and gNB says: its number, and for a gNB also its place. */
async function startsOf(run: Run, source: Source, earlier: Glimpses): Promise<Pick<Rows, "numbers" | "sites">> {
  const isOnRadio = run.roles.map((role) => role === "phone" || role === "gnb");
  const starts = new Map<number, number>();
  for (const [node, name] of run.nodes.entries()) {
    const place = isOnRadio[node] ? earlier.starts.get(name) : undefined;
    if (place !== undefined) starts.set(place, node);
  }
  for (let row = 0; row < run.count; row++) {
    const node = run.node[row] as number;
    if (run.kind[row] === kindNumber.started && isOnRadio[node]) starts.set(run.place[row] as number, node);
  }
  const places = [...starts.keys()].sort((a, b) => a - b);
  // As text, because the numbers need more digits than JavaScript has.
  const numbers = new Map<string, number>();
  const sites = new Map<number, Site>();
  for (const [at, data] of (await source.data(places)).entries()) {
    const node = starts.get(places[at] as number) as number;
    const number = data && members(data).get("number");
    // No number of 64 bits is longer.
    if (number && number.length <= 20) numbers.set(copied(number), node);
    const site = data && run.roles[node] === "gnb" && siteOf(node, data);
    if (site) sites.set(node, site);
  }
  // There is no map of more, and a million of them would stop the page that gets them.
  return { numbers, sites: sites.size > MOST_SITES ? [] : [...sites.values()] };
}

/** Finds the phone of reports that only say it by its number. */
async function nameByNumber(run: Run, source: Source, numbers: Numbers): Promise<void> {
  const reports = unclearReports(run);
  const found = await source.data(reports.map((row) => run.place[row] as number));
  for (const [at, data] of found.entries()) {
    const number = data && members(data).get("phone");
    const phone = number && numbers.get(number);
    if (phone !== undefined && phone !== "") run.phone[reports[at] as number] = phone;
  }
}

export function messageOf(error: unknown): string {
  const message = error instanceof Error ? error.message : String(error);
  // It can quote the file, and the page would need minutes for a word with millions of characters.
  return message.length > LONGEST_MESSAGE ? `${copied(message.slice(0, LONGEST_MESSAGE))}…` : message;
}
