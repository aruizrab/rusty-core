// The library writes a whole file in one layout. This takes only what is new from that, and the rest from the file as
// somebody wrote it: with its indentation, its aligned comments and its empty lines.

/** More pairs of lines than this take noticeably long to compare. */
const MOST = 10_000_000;

/** How the library has to write what is new so that it fits into this text. */
export function styleOf(text: string) {
  // In a list, or in a text of several lines, the indentation can be anything.
  const step = text.match(/^(?:[^\s#-].*:)[ \t]*(?:#.*)?\n(?:[ \t]*(?:#.*)?\n)*( +)[^\s#-]/m)?.[1]?.length;
  return {
    lineWidth: 0,
    indent: step ?? 2,
    flowCollectionPadding: /^[^#]*\{ \S/m.test(text),
  };
}

/**
 * `before` is what somebody wrote, `plain` is the same as the library writes it, and `after` is that with a change.
 * Returns `before` with only that change, or undefined if the library changed more than spaces and line ends.
 */
export function keepLayout(before: string, plain: string, after: string): string | undefined {
  if (before === plain) return after;
  const [own, old, now] = [before, plain, after].map(marksOf) as [number[], number[], number[]];
  if (own.length !== old.length || own.some((at, number) => before[at] !== plain[old[number] as number]))
    return undefined;
  const hunks = hunksOf(linesOf(plain), linesOf(after));
  if (!hunks) return undefined;
  const end = before.includes("\r\n") ? "\r\n" : "\n";
  let text = "";
  let done = 0;
  for (const { from, to, newFrom, newTo } of hunks) {
    // What is between the last mark that stays before the change and the first one after it.
    const start = from === 0 ? 0 : (own[from - 1] as number) + 1;
    const stop = own[to] ?? before.length;
    const isChanged = to > from && newTo > newFrom;
    const newStart = newFrom === 0 ? 0 : (now[newFrom - 1] as number) + 1;
    const newStop = now[newTo] ?? after.length;
    text += before.slice(done, isChanged ? own[from] : start);
    if (isChanged) {
      text += after.slice(now[newFrom], (now[newTo - 1] as number) + 1).replaceAll("\n", end);
      done = (own[to - 1] as number) + 1;
      continue;
    }
    // Something came or went in between. The empty lines behind it stay.
    const came = newTo > newFrom ? after.slice(newStart, (now[newTo - 1] as number) + 1) : "";
    const gap = after.slice(newStart + came.length, newStop);
    const plainGap = plain.slice(to === 0 ? 0 : (old[to - 1] as number) + 1, old[to]);
    const isKept = rowsIn(gap) === rowsIn(plainGap);
    text += came.replaceAll("\n", end);
    text += isKept ? before.slice(to === 0 ? 0 : (own[to - 1] as number) + 1, stop) : gap.replaceAll("\n", end);
    done = stop;
  }
  return text + before.slice(done);
}

const rowsIn = (text: string) => text.split("\n").length;

/** The places of all that is no space or line end. */
function marksOf(text: string): number[] {
  const found: number[] = [];
  for (let at = 0; at < text.length; at++) if (text.charCodeAt(at) > 32) found.push(at);
  return found;
}

interface Line {
  readonly words: string;
  /** The number of its first mark, and of the first one of the next line. */
  readonly from: number;
  readonly to: number;
}

/** All lines that are not empty. */
function linesOf(text: string): Line[] {
  let from = 0;
  return text.split("\n").flatMap((words) => {
    const to = from + marksOf(words).length;
    const line = { words, from, to };
    from = to;
    return line.to > line.from ? [line] : [];
  });
}

interface Hunk {
  readonly from: number;
  readonly to: number;
  readonly newFrom: number;
  readonly newTo: number;
}

/** Where two texts differ, by the numbers of the marks, or undefined if that takes too long to find. */
function hunksOf(old: readonly Line[], now: readonly Line[]): Hunk[] | undefined {
  const isSame = (a: number, b: number) => old[a]?.words === now[b]?.words;
  let start = 0;
  while (start < old.length && start < now.length && isSame(start, start)) start++;
  let [a, b] = [old.length, now.length];
  while (a > start && b > start && isSame(a - 1, b - 1)) [a, b] = [a - 1, b - 1];
  const [high, wide] = [a - start, b - start + 1];
  if (high * wide > MOST) return undefined;
  // How many lines can stay from these two on.
  const most = new Uint32Array((high + 1) * wide);
  const stay = (x: number, y: number) => most[(x - start) * wide + y - start] as number;
  for (let x = a - 1; x >= start; x--) {
    for (let y = b - 1; y >= start; y--) {
      most[(x - start) * wide + y - start] = isSame(x, y)
        ? stay(x + 1, y + 1) + 1
        : Math.max(stay(x + 1, y), stay(x, y + 1));
    }
  }
  const startOf = (lines: readonly Line[], at: number) => lines[at]?.from ?? lines.at(-1)?.to ?? 0;
  const hunks: Hunk[] = [];
  let [x, y] = [start, start];
  while (x < a || y < b) {
    if (x < a && y < b && isSame(x, y)) {
      [x, y] = [x + 1, y + 1];
      continue;
    }
    const [from, newFrom] = [x, y];
    while ((x < a || y < b) && !(x < a && y < b && isSame(x, y))) {
      if (y >= b || (x < a && stay(x + 1, y) >= stay(x, y + 1))) x++;
      else y++;
    }
    hunks.push({
      from: startOf(old, from),
      to: startOf(old, x),
      newFrom: startOf(now, newFrom),
      newTo: startOf(now, y),
    });
  }
  return hunks;
}
