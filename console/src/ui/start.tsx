import { useSignal } from "@preact/signals";
import { useEffect, useRef } from "preact/hooks";
import { type Dataset, datasetsIn, type Found } from "../run/files.ts";
import type { About, Part } from "../run/load.ts";
import { LIMIT, SEARCHED } from "../run/run.ts";
import { close, openDataset, openPart, problem, runSaved, screen } from "../state.ts";
import { count, duration } from "../text.ts";
import { Scenarios } from "./scenarios.tsx";

const EXAMPLE = "example";
/** In octets. The core takes no scenario that has more. */
const MOST_SAVED = 1 << 22;

function openFound(files: Found[]): void {
  const [only] = files;
  if (only && files.length === 1 && only.file.name.endsWith(".json") && only.file.name !== "manifest.json") {
    if (only.file.size > MOST_SAVED) problem.value = `${only.file.name} is too large for a saved run.`;
    else void runSaved(only.file.name.replace(/(\.run)?\.json$/, ""), () => only.file.text());
    return;
  }
  const datasets = datasetsIn(files);
  const [first] = datasets;
  if (!first) {
    // What is open stays open.
    if (screen.value.is !== "run") close();
    problem.value =
      "There is no recorded run in it. A run is a directory with events.parquet or events.jsonl, as the command sim writes it.";
  } else if (datasets.length === 1) {
    openDataset(first);
  } else {
    close();
    screen.value = { is: "choose", datasets };
  }
}

async function openExample(): Promise<void> {
  const fetched = await Promise.all(
    ["events.parquet", "manifest.json"].map(async (name) => {
      const answer = await fetch(`${EXAMPLE}/${name}`);
      if (!answer.ok) throw new Error(`${name}: ${answer.status}`);
      return { path: `Example/${name}`, file: new File([await answer.blob()], name) };
    }),
  ).catch(() => undefined);
  if (fetched) openFound(fetched);
  else problem.value = "The example could not be loaded.";
}

/** All files below what was dropped. */
async function filesIn(entry: FileSystemEntry): Promise<Found[]> {
  if (entry.isFile) {
    const file = await new Promise<File>((resolve, reject) => (entry as FileSystemFileEntry).file(resolve, reject));
    return [{ path: entry.fullPath.replace(/^\//, ""), file }];
  }
  const reader = (entry as FileSystemDirectoryEntry).createReader();
  const found: Found[] = [];
  for (;;) {
    // It gives some at a time, and nothing at the end.
    const some = await new Promise<FileSystemEntry[]>((resolve, reject) => reader.readEntries(resolve, reject));
    if (some.length === 0) return found;
    for (const inside of some) found.push(...(await filesIn(inside)));
  }
}

/** Opens what is dropped anywhere on the page. */
export function useDrop(): boolean {
  const isOver = useSignal(false);
  useEffect(() => {
    const over = (event: DragEvent) => {
      if (!event.dataTransfer?.types.includes("Files")) return;
      event.preventDefault();
      isOver.value = true;
    };
    const leave = (event: DragEvent) => {
      if (event.relatedTarget === null) isOver.value = false;
    };
    const drop = async (event: DragEvent) => {
      event.preventDefault();
      isOver.value = false;
      const entries = Array.from(event.dataTransfer?.items ?? [], (item) => item.webkitGetAsEntry());
      try {
        const found = await Promise.all(entries.flatMap((entry) => (entry ? [filesIn(entry)] : [])));
        openFound(found.flat());
      } catch {
        problem.value = "The browser could not read what you dropped.";
      }
    };
    addEventListener("dragover", over);
    addEventListener("dragleave", leave);
    addEventListener("drop", drop);
    return () => {
      removeEventListener("dragover", over);
      removeEventListener("dragleave", leave);
      removeEventListener("drop", drop);
    };
  }, [isOver]);
  return isOver.value;
}

/** A button that lets the user pick files, or one directory with everything in it. */
function Pick({ label, directory }: { label: string; directory?: boolean }) {
  const input = useRef<HTMLInputElement>(null);
  return (
    <>
      <button type="button" onClick={() => input.current?.click()}>
        {label}
      </button>
      <input
        ref={(element) => {
          input.current = element;
          if (element) element.webkitdirectory = directory ?? false;
        }}
        type="file"
        hidden
        multiple
        onChange={({ currentTarget }) => {
          const files = Array.from(currentTarget.files ?? []);
          // Otherwise nothing happens when the same files are chosen again.
          currentTarget.value = "";
          if (files.length > 0) openFound(files.map((file) => ({ path: file.webkitRelativePath || file.name, file })));
        }}
      />
    </>
  );
}

export function Start() {
  return (
    <main class="page">
      {problem.value && (
        <p class="problem" role="alert">
          <b>It did not open.</b> {problem.value}
        </p>
      )}
      <Scenarios />
      <h2>Open a recorded run</h2>
      <p>
        See what happened to a phone, message by message, and why. A run is the directory that the command{" "}
        <code>sim</code> or <code>run</code> writes. You can also drop it here. A run of this page that you saved opens
        again with <i>Choose files</i>.
      </p>
      <div class="choices">
        <Pick label="Choose a directory" directory />
        <Pick label="Choose files" />
        <button type="button" onClick={openExample}>
          Open the example
        </button>
      </div>
      <p class="soft">
        Your browser may call this an upload. It is not: the files are read in this page and never leave your computer.
      </p>
    </main>
  );
}

export function Choose({ datasets }: { datasets: Dataset[] }) {
  return (
    <main class="page">
      <h2>{count(datasets.length, "run")} found</h2>
      <ul class="runs">
        {datasets.slice(0, 1000).map((dataset) => (
          <li key={dataset.name}>
            <button type="button" onClick={() => openDataset(dataset)}>
              {dataset.name}
            </button>
          </li>
        ))}
      </ul>
      {datasets.length > 1000 && <p>Only the first 1,000 are listed. Choose one directory to open another.</p>}
      <button type="button" onClick={close}>
        Back
      </button>
    </main>
  );
}

export function Reading({ name, share }: { name: string; share: number | undefined }) {
  return (
    <main class="page">
      <h2>
        {share === undefined ? "Starting" : "Reading"} {name}
      </h2>
      <progress max="1" {...(share !== undefined && { value: share })} aria-label="How much of the run is read" />
      <button type="button" onClick={close}>
        Cancel
      </button>
    </main>
  );
}

/** Asks for a part of a run that is too large, before anything of it is loaded. */
export function ChoosePart({ about, tried }: { about: About; tried: Part | undefined }) {
  const hasPhones = !about.isExact || about.events <= SEARCHED;
  const by = useSignal<"span" | "phones">(tried?.phones ? "phones" : "span");
  // Less than what fits if the events are spread evenly, because they rarely are.
  const fits = Math.max(Math.floor(((about.end / 1e9) * LIMIT * 0.75) / about.events), 1);
  const from = useSignal(String((tried?.span?.from ?? 0) / 1e9));
  const to = useSignal(String(tried?.span ? tried.span.to / 1e9 : fits));
  const names = useSignal(tried?.phones?.join(" ") ?? "");
  const phones = names.value.split(/[\s,]+/).filter((name) => name !== "");
  const isSpan = Number(from.value) >= 0 && Number(to.value) > Number(from.value);
  const part: Part =
    by.value === "span"
      ? { span: { from: Number(from.value) * 1e9, to: Number(to.value) * 1e9 } }
      : { phones: [...new Set(phones)] };
  return (
    <main class="page">
      <h2>{about.name} is too large to open at once</h2>
      <p>
        It has {about.isExact ? "" : "about "}
        {count(about.events, "event")} in {duration(about.end)}, and the console shows up to{" "}
        {LIMIT.toLocaleString("en")}. Which part do you want to see?
      </p>
      {problem.value && (
        <p class="problem" role="alert">
          <b>It did not open.</b> {problem.value}
        </p>
      )}
      <form
        onSubmit={(event) => {
          event.preventDefault();
          openPart(about, part);
        }}
      >
        <fieldset>
          <legend>
            <label>
              <input type="radio" name="by" checked={by.value === "span"} onChange={() => (by.value = "span")} /> A span
              of time
            </label>
          </legend>
          <label>
            From second{" "}
            <input
              type="number"
              min="0"
              step="any"
              value={from}
              onInput={({ currentTarget }) => {
                by.value = "span";
                from.value = currentTarget.value;
              }}
            />
          </label>{" "}
          <label>
            to second{" "}
            <input
              type="number"
              min="0"
              step="any"
              value={to}
              onInput={({ currentTarget }) => {
                by.value = "span";
                to.value = currentTarget.value;
              }}
            />
          </label>
        </fieldset>
        <fieldset disabled={!hasPhones}>
          <legend>
            <label>
              <input
                type="radio"
                name="by"
                // The label of a group is not a part of what the group disables.
                disabled={!hasPhones}
                checked={by.value === "phones"}
                onChange={() => (by.value = "phones")}
              />{" "}
              Some phones, over the whole run
            </label>
          </legend>
          <label>
            Their names, such as people-7{" "}
            <input
              type="text"
              value={names}
              onInput={({ currentTarget }) => {
                by.value = "phones";
                names.value = currentTarget.value;
              }}
            />
          </label>
          {!hasPhones && <p class="soft">Only for runs of up to {SEARCHED.toLocaleString("en")} events.</p>}
        </fieldset>
        <div class="choices">
          <button type="submit" class="main" disabled={by.value === "span" ? !isSpan : phones.length === 0}>
            Open this part
          </button>
          <button type="button" onClick={close}>
            Cancel
          </button>
        </div>
      </form>
    </main>
  );
}
