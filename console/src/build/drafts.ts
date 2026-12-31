// The scenarios that people change, while the page is open.
import { type Dress, undressed } from "./layout.ts";
import { begin, type History, textOf } from "./scenario.ts";

/** A scenario that people change, with all that it was before. */
export interface Draft {
  readonly name: string;
  readonly history: History;
  /** What its file has around the text. */
  readonly dress: Dress;
  /** The text that was saved last, or else the one that was opened. */
  readonly saved: string;
}

/** If somebody changed it since it was opened or saved. */
export const isUnsaved = ({ history, saved }: Draft) => textOf(history) !== saved;

/** How many of them stay behind the open one. Each can have many megabytes with all that it was before. */
const MOST = 5;

/**
 * Puts the one with this text first, which makes it the open one. Those that somebody changed stay behind it, so that a new
 * one never takes the place of work that is not saved. What somebody chose as a file is saved with the line ends of that
 * file, and any other text as before.
 */
export function opened(drafts: readonly Draft[], name: string, file: string, isFile = false): readonly Draft[] {
  const { text, dress } = undressed(file);
  const same = drafts.find(({ history }) => textOf(history) === text);
  const others = drafts.filter((one) => one !== same && one.history.texts.length > 1).slice(0, MOST);
  if (same) return [isFile ? { ...same, dress } : same, ...others];
  let free = name;
  for (let number = 2; others.some((one) => one.name === free); number++) {
    free = name.replace(/(\.ya?ml)?$/, ` ${number}$1`);
  }
  return [{ name: free, history: begin(text), saved: text, dress }, ...others];
}
