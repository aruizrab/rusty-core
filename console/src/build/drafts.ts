// The scenarios that people change, while the page is open.
import { begin, type History, textOf } from "./scenario.ts";

/** A scenario that people change, with all that it was before. */
export interface Draft {
  readonly name: string;
  readonly history: History;
  /** The text that was saved last. */
  readonly saved?: string;
}

/** If somebody changed it since it was opened or saved. */
export const isUnsaved = ({ history, saved }: Draft) =>
  history.texts.length > 1 && textOf(history) !== (saved ?? history.texts[0]);

/** How many of them stay behind the open one. Each can have many megabytes with all that it was before. */
const MOST = 5;

/**
 * Puts the one with this text first, which makes it the open one. Those that somebody changed stay behind it, so that a new
 * one never takes the place of work that is not saved.
 */
export function opened(drafts: readonly Draft[], name: string, text: string): readonly Draft[] {
  const same = drafts.find(({ history }) => textOf(history) === text);
  const others = drafts.filter((one) => one !== same && one.history.texts.length > 1).slice(0, MOST);
  if (same) return [same, ...others];
  let free = name;
  for (let number = 2; others.some((one) => one.name === free); number++) {
    free = name.replace(/(\.ya?ml)?$/, ` ${number}$1`);
  }
  return [{ name: free, history: begin(text) }, ...others];
}
