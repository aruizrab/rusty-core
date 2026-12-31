// The library writes a whole file in one layout. This takes only what is new from that, and the rest from the file as
// somebody wrote it: with its indentation, its aligned comments and its empty lines.

/** More pairs of lines than this take noticeably long to compare. */
const MOST = 10_000_000;

/** How the library has to write what is new so that it fits into this text. */
export function styleOf(text: string) {
  const step = text.match(/^(?:[^\s#-].*:)[ \t]*(?:#.*)?\n(?:[ \t]*(?:#.*)?\n)*( +)[^\s#-]/m)?.[1]?.length;
  return {
    lineWidth: 0,
    indent: step ?? 2,
    flowCollectionPadding: /^[^#]*\{ \S/m.test(text),
  };
}

/** What a file has around its text. The browser drops both when somebody writes, so they are put back at the end. */
export interface Dress {
  readonly hasMark: boolean;
  readonly lineEnd: string;
}

/** Takes the byte order mark away, which some programs write, and gives all lines the same end. */
export function undressed(file: string): { text: string; dress: Dress } {
  const hasMark = file.startsWith("\uFEFF");
  const ends = file.match(/\r\n?|\n/g) ?? [];
  // Whoever mixes them gets the one that is there most.
  const lineEnd = ends.filter((one) => one === "\r\n").length * 2 > ends.length ? "\r\n" : "\n";
  return { text: file.slice(hasMark ? 1 : 0).replace(/\r\n?/g, "\n"), dress: { hasMark, lineEnd } };
}

export const dressed = (text: string, { hasMark, lineEnd }: Dress) =>
  (hasMark ? "\uFEFF" : "") + text.replaceAll("\n", lineEnd);

/**
 * `before` is what somebody wrote, `plain` is the same as the library writes it, and `after` is that with a change.
 * Returns `before` with only that change, or undefined if it cannot tell where that belongs. If it `isFine`, only the
 * words of a line change that are different, which counts for braces that somebody wrote over many lines.
 */
export function keepLayout(before: string, plain: string, after: string, isFine: boolean): string | undefined {
  if (before === plain) return after;
  const [own, old, now] = [before, plain, after].map(marksOf) as [number[], number[], number[]];
  // The library also leaves out marks that nobody needs, such as a comma at the end of a list.
  const isSpare = (at: number) =>
    before[own[at] as number] === "," && "}]".includes(before[own[at + 1] as number] ?? "-");
  const places = matched(own, old, (a, b) => before[a] === plain[b], isSpare);
  const rough = hunksOf(linesOf(plain), linesOf(after));
  if (!places || !rough) return undefined;
  const hunks = rough.flatMap((hunk) => {
    const { from, to, newFrom, newTo } = hunk;
    if (!isFine || from === to || newFrom === newTo) return [hunk];
    return hunksOf(wordsOf(plain, old, from, to), wordsOf(after, now, newFrom, newTo)) ?? [hunk];
  });
  const behind = (all: readonly number[], at: number) => (at === 0 ? 0 : (all[at - 1] as number) + 1);
  // The question mark in front of a key goes with it, and a comma with what was before.
  const placeOf = (at: number) => {
    const place = at === old.length ? own.length : places[at];
    const hasMark =
      place !== undefined && place !== (places[at - 1] ?? -1) + 1 && before[own[place - 1] as number] === "?";
    return hasMark ? place - 1 : place;
  };
  let text = "";
  let done = 0;
  for (const { from, to, newFrom, newTo } of hunks) {
    const [first, last] = [placeOf(from), places[to - 1]];
    let next = placeOf(to);
    if (next === undefined) return undefined;
    // What comes behind a comma that the library leaves out brings one too. That of the file then stays at the end.
    const hasComma = before[own[next - 1] as number] === "," && next - 1 !== places[to - 1];
    if (hasComma && from === to && after[now[newFrom] as number] === ",") next--;
    if (to > from && newTo > newFrom) {
      if (first === undefined || last === undefined) return undefined;
      text += before.slice(done, own[first]) + after.slice(now[newFrom], behind(now, newTo));
      done = behind(own, last + 1);
      continue;
    }
    // Something came or went in between. The empty lines behind it stay.
    const start = to > from ? first : next;
    if (start === undefined) return undefined;
    text += before.slice(done, behind(own, start));
    if (newTo > newFrom) text += after.slice(behind(now, newFrom), behind(now, newTo));
    done = behind(own, next);
  }
  return text + before.slice(done);
}

/** So many marks can be different in one place, and so many must be the same behind it. */
const FAR = 40;
const SURE = 8;

/**
 * For each one of `old`, which one of `own` it is, if there is one. Undefined if the two are too different. Several that
 * are spare can stand too close to each other for the search, so they are left out one by one.
 */
function matched(
  own: readonly number[],
  old: readonly number[],
  isSame: (own: number, old: number) => boolean,
  isSpare: (at: number) => boolean,
): (number | undefined)[] | undefined {
  const found: (number | undefined)[] = [];
  const goesOn = (a: number, b: number) => {
    for (let at = 0; at < SURE; at++) {
      if (a + at === own.length || b + at === old.length) return own.length - a === old.length - b;
      if (!isSame(own[a + at] as number, old[b + at] as number)) return false;
    }
    return true;
  };
  let a = 0;
  for (let b = 0; b < old.length || a < own.length; ) {
    if (a < own.length && b < old.length && isSame(own[a] as number, old[b] as number)) {
      found[b++] = a++;
      continue;
    }
    if (a < own.length && isSpare(a)) {
      a++;
      continue;
    }
    const skip = Array.from({ length: FAR }, (_, more) => more + 1).flatMap((more) =>
      Array.from({ length: more + 1 }, (_, inOld): [number, number] => [more - inOld, inOld]),
    );
    const step = skip.find(([x, y]) => a + x <= own.length && b + y <= old.length && goesOn(a + x, b + y));
    if (!step) return undefined;
    [a, b] = [a + step[0], b + step[1]];
  }
  return found;
}

/** How many lines of a text are gone in another one. */
export function linesGone(before: string, after: string): number {
  const left = new Map<string, number>();
  for (const line of after.split("\n")) left.set(line, (left.get(line) ?? 0) + 1);
  return before.split("\n").filter((line) => {
    const many = left.get(line) ?? 0;
    left.set(line, many - 1);
    return many <= 0;
  }).length;
}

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

/** Between two marks, all that stands without a space, and each bracket and comma for itself. */
function wordsOf(text: string, marks: readonly number[], from: number, to: number): Line[] {
  const found: Line[] = [];
  const isAlone = (at: number) => "{}[],".includes(text[marks[at] as number] as string);
  for (let start = from, at = from + 1; at <= to; at++) {
    if (at < to && marks[at] === (marks[at - 1] as number) + 1 && !isAlone(at) && !isAlone(at - 1)) continue;
    found.push({ words: text.slice(marks[start], (marks[at - 1] as number) + 1), from: start, to: at });
    start = at;
  }
  return found;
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
