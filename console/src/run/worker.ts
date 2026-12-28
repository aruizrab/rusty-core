// The worker that reads the files. The columns of a run go to the page, which filters them faster
// than it could ask for them. The files stay here.
import type { Dataset } from "./files.ts";
import { type About, type Loaded, load, messageOf, open, type Part } from "./load.ts";
import type { Content, Source } from "./source.ts";

export type Request = { number: number } & (
  | { do: "open"; dataset: Dataset }
  | { do: "load"; part: Part }
  | { do: "content"; place: number }
);
export type Result = About | Loaded | Content;
export type Answer = { number: number } & ({ progress: number } | { result: Result } | { error: string });

const answer = (message: Answer, transfer: Transferable[] = []) => postMessage(message, { transfer });
let source: Source | undefined;

addEventListener("message", async ({ data: request }: MessageEvent<Request>) => {
  const { number } = request;
  try {
    if (request.do === "open") {
      const opened = await open(request.dataset);
      source = opened.source;
      answer({ number, result: opened.about });
    } else if (!source) {
      throw new Error("No run is open.");
    } else if (request.do === "load") {
      const result = await load(source, request.part, (progress) => answer({ number, progress }));
      const columns = [...Object.values(result.run), ...Object.values(result.run.radio?.measured ?? {})].filter(
        (column) => ArrayBuffer.isView(column),
      );
      answer(
        { number, result },
        columns.map((column) => column.buffer as ArrayBuffer),
      );
    } else {
      answer({ number, result: await source.content(request.place) });
    }
  } catch (error) {
    answer({ number, error: messageOf(error) });
  }
});
