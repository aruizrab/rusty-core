import { Budget, Foreign, type Group, type Index, type Kinds, type Rows, readColumn, readIndex } from "./pages.ts";
import { LIMIT } from "./run.ts";
import { Damage } from "./snappy.ts";
import { type Content, MOST_TEXT, type Source, TooMuchText } from "./source.ts";

/** Reads something of the file. What the browser says about a damaged one helps nobody. */
async function reading<T>(file: File, read: () => Promise<T>): Promise<T> {
  try {
    return await read();
  } catch (error) {
    if (error instanceof Foreign || error instanceof TooMuchText) throw error;
    const why = error instanceof Damage ? ` (${error.message})` : "";
    throw new Error(`${file.name} is damaged or was cut short${why}.`, { cause: error });
  }
}

export function openParquet(file: File, mostText = MOST_TEXT): Promise<Source> {
  return reading(file, () => open(file, mostText));
}

async function open(file: File, mostText: number): Promise<Source> {
  const index = await readIndex(file);
  const events = index.rows;
  let inGroups = 0;
  for (const { rows } of index.groups) {
    // One group is in memory at a time, and a number costs nothing to write.
    if (rows < 0) throw new Damage(`a part of it has ${rows} rows`);
    if (rows > LIMIT) {
      const [has, most] = [rows, LIMIT].map((rows) => rows.toLocaleString("en"));
      throw new Foreign(`${file.name} has ${has} rows in one part, and the console reads at most ${most}.`);
    }
    inGroups += rows;
  }
  if (events !== inGroups) throw new Damage(`it says that it has ${events} rows, and its parts have ${inGroups}`);
  const column = <K extends keyof Kinds>(group: Group, name: string, kind: K, rows: Rows, budget: Budget) =>
    reading(file, () => readColumn(file, index, group, name, kind, rows, budget));
  /** The text and octets of these places, reading no more groups than it has to. */
  const values = async <K extends "text" | "octets">(name: string, kind: K, places: number[]) => {
    const budget = new Budget(file.name, mostText);
    const found: (Kinds[K] | undefined)[] = [];
    let next = 0;
    for (const { group, start, end } of partsOf(index)) {
      let last = next;
      while (last < places.length && (places[last] as number) < end) last++;
      if (last === next) continue;
      const first = places[next] as number;
      const rows = { from: first - start, to: (places[last - 1] as number) + 1 - start };
      const some = await column(group, name, kind, rows, budget);
      for (; next < last; next++) found.push(some[(places[next] as number) - first] ?? undefined);
    }
    return found;
  };
  const schema = index.notes.get("rusty_core.schema");
  return {
    format: "Parquet",
    ...(schema !== undefined && { schema: Number(schema) }),
    events,
    isExact: true,
    end: await endOf(file, index),
    async read(span, take, progress) {
      for (const { group, start, end } of partsOf(index)) {
        const rows = { from: 0, to: group.rows };
        const budget = new Budget(file.name, mostText);
        const text = (name: string) => column(group, name, "text", rows, budget);
        const number = (name: string) => column(group, name, "number", rows, budget);
        const times = group.chunks.get("time_ns");
        if ((times?.least ?? 0) > span.to) break;
        const isBefore = times?.most !== undefined && times.most < span.from;
        const [node, peer, kind, on, name] = [
          await text("node"),
          await text("peer"),
          await text("kind"),
          await text("interface"),
          await text("name"),
        ];
        const glimpse = (at: number) => ({
          node: node[at] as string,
          peer: peer[at] as string | null,
          kind: kind[at] as string,
          interface: on[at] as string | null,
          name: name[at] as string | null,
          place: start + at,
        });
        if (isBefore) {
          for (let at = 0; at < group.rows; at++) take.before(glimpse(at));
        } else {
          const [id, cause, label, time] = [
            await number("id"),
            await number("cause"),
            await number("label"),
            await number("time_ns"),
          ];
          for (let at = 0; at < group.rows; at++) {
            const row = {
              id: id[at] ?? Number.NaN,
              cause: cause[at] as number | null,
              label: label[at] as number | null,
              time: time[at] ?? Number.NaN,
              ...glimpse(at),
            };
            if (row.time > span.to) return { isCutShort: false };
            if (row.time < span.from) take.before(row);
            else if (!take.add(row)) return { isCutShort: false };
          }
        }
        progress(end / events);
      }
      return { isCutShort: false };
    },
    data: (places) => values("data", "text", places),
    octets: (places) => values("octets", "octets", places),
    content: (place) => reading(file, () => contentOf(file, index, place, new Budget(file.name, mostText))),
  };
}

/** The groups that have rows, with the places of these in the file. */
function* partsOf({ groups }: Index) {
  let start = 0;
  for (const group of groups) {
    const end = start + group.rows;
    if (group.rows > 0) yield { group, start, end };
    start = end;
  }
}

async function endOf(file: File, index: Index): Promise<number> {
  const group = index.groups.findLast(({ rows }) => rows > 0);
  if (!group) return 0;
  const rows = { from: group.rows - 1, to: group.rows };
  const [last] = await readColumn(file, index, group, "time_ns", "number", rows, new Budget(file.name));
  return Number(last);
}

async function contentOf(file: File, index: Index, place: number, budget: Budget): Promise<Content> {
  for (const { group, start, end } of partsOf(index)) {
    if (place >= end) continue;
    const rows = { from: place - start, to: place - start + 1 };
    const content: Content = { id: "" };
    const numbers = { id: "id", cause: "cause", label: "label", timer: "timer", expires: "expires_ns" } as const;
    for (const [key, name] of Object.entries(numbers) as [keyof typeof numbers, string][]) {
      const [value] = await readColumn(file, index, group, name, "exact", rows, budget);
      if (value !== null) content[key] = String(value);
    }
    const [octets] = await readColumn(file, index, group, "octets", "octets", rows, budget);
    const [data] = await readColumn(file, index, group, "data", "text", rows, budget);
    return { ...content, ...(octets && { octets }), ...(typeof data === "string" && { data }) };
  }
  throw new Error("This event is not in the file any more.");
}
