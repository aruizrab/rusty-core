// The worker that reads the files. The columns of a run go to the page, which filters them faster
// than it could ask for them. The files stay here.
import { type Capture, capture, type Messages } from "./capture.ts";
import type { Dataset } from "./files.ts";
import { type Appended, LiveSource } from "./live.ts";
import { type About, type Loaded, load, messageOf, open, type Part } from "./load.ts";
import type { Content, Source } from "./source.ts";

export type Request = { number: number } & (
  | { do: "open"; dataset: Dataset }
  | { do: "load"; part: Part }
  | { do: "begin" }
  | { do: "append"; answer: Uint8Array }
  | { do: "cut"; events: number }
  | { do: "finish" }
  | { do: "content"; place: number }
  | { do: "capture"; messages: Messages }
);
export type Result = About | Loaded | Content | Capture | Appended | null;
export type Answer = { number: number } & ({ progress: number } | { result: Result } | { error: string });

const answer = (message: Answer, transfer: Transferable[] = []) => postMessage(message, { transfer });
let source: Source | undefined;
/** The same, if the events come from a core. */
let live: LiveSource | undefined;

addEventListener("message", async ({ data: request }: MessageEvent<Request>) => {
  const { number } = request;
  // The page takes a worker that says nothing for a while for one that hangs.
  const goesOn = (progress: number) => answer({ number, progress });
  try {
    if (request.do === "open") {
      const opened = await open(request.dataset);
      source = opened.source;
      answer({ number, result: opened.about });
    } else if (request.do === "begin") {
      live = new LiveSource();
      source = live;
      answer({ number, result: null });
    } else if (!source) {
      throw new Error("No run is open.");
    } else if (request.do === "append") {
      if (!live) throw new Error("No core is connected.");
      answer({ number, result: live.append(request.answer) });
    } else if (request.do === "cut") {
      live?.cut(request.events);
      answer({ number, result: null });
    } else if (request.do === "finish") {
      if (live) live.goesOn = false;
      answer({ number, result: null });
    } else if (request.do === "load") {
      const result = await load(source, request.part, goesOn);
      const columns = [...Object.values(result.run), ...Object.values(result.run.radio?.measured ?? {})].filter(
        (column) => ArrayBuffer.isView(column),
      );
      answer(
        { number, result },
        columns.map((column) => column.buffer as ArrayBuffer),
      );
    } else if (request.do === "capture") {
      answer({ number, result: await capture(source, request.messages, goesOn) });
    } else {
      answer({ number, result: await source.content(request.place) });
    }
  } catch (error) {
    answer({ number, error: messageOf(error) });
  }
});
