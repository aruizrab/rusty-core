// Which of the files that somebody chose are a dataset, see docs/datasets.md.

/** The files of one run that the console reads. */
export interface Dataset {
  /** The name of its directory, or of the file if it was chosen alone. */
  name: string;
  parquet?: File;
  jsonl?: File;
  manifest?: File;
}

/** A file, and where it was found: "runs/first/events.jsonl". */
export interface Found {
  path: string;
  file: File;
}

/** Every dataset among the files, by name. */
export function datasetsIn(files: Found[]): Dataset[] {
  const directories = new Map<string, Found[]>();
  for (const found of files) {
    const directory = found.path.slice(0, Math.max(found.path.lastIndexOf("/"), 0));
    const inside = directories.get(directory);
    if (inside) inside.push(found);
    else directories.set(directory, [found]);
  }
  const datasets: Dataset[] = [];
  for (const [directory, inside] of directories) {
    const parquet = pick(inside, "events.parquet", ".parquet");
    const jsonl = pick(inside, "events.jsonl", ".jsonl");
    const manifest = pick(inside, "manifest.json", "manifest.json");
    const table = parquet ?? jsonl;
    if (!table) continue;
    datasets.push({
      name: directory || table.name,
      ...(parquet && { parquet }),
      ...(jsonl && { jsonl }),
      ...(manifest && { manifest }),
    });
  }
  const { compare } = new Intl.Collator("en", { numeric: true });
  return datasets.sort((a, b) => compare(a.name, b.name));
}

/** The file with this name, or the only one with this ending, because browsers rename what they download twice. */
function pick(files: Found[], name: string, ending: string): File | undefined {
  const named = files.find(({ file }) => file.name === name);
  if (named) return named.file;
  // The table of phones is next to that of events and has the same endings.
  const similar = files.filter(({ file }) => file.name.endsWith(ending) && !file.name.startsWith("phones"));
  return similar.length === 1 ? similar[0]?.file : undefined;
}
