// Where UPFs stand that pass packets on to each other, so that every line between them can be seen.

type Place = [x: number, y: number];

/** A line between two marks, by their numbers. */
export interface Line {
  a: number;
  b: number;
  /** If two UPFs pass packets to each other on it. */
  isChain: boolean;
}

/** From one UPF to the next one on the way to a server. The name of the line has room in between. */
const ACROSS = 150;
/** Half of the distance between two rows, so that a line can pass between two marks. */
const DOWN = 59;
/** So close to the middle of a mark, a line runs behind it. */
const BEHIND = 46;
/** So often each one looks for a place. */
const ROUNDS = 3;
/** Two marks this close to each other cover each other's names. */
const ROOM: Place = [96, 92];

/**
 * Moves UPFs and servers: a UPF is the further to the right, the more UPFs are between it and the gNBs, and servers
 * are to the right of all. Each one goes to the nearest place where no line runs behind a mark. `gnbs` and everything
 * that is not in `upfs` or `servers` stay where they are.
 */
export function spread(
  places: readonly Place[],
  { gnbs, upfs, servers }: { gnbs: ReadonlySet<number>; upfs: number[]; servers: number[] },
  lines: Line[],
): Place[] {
  const found = places.map(([x, y]): Place => [x, y]);
  const steps = stepsOf(gnbs, upfs, lines);
  const furthest = Math.max(0, ...steps.values());
  const moving = [
    ...upfs.map((mark) => ({ mark, across: (steps.get(mark) ?? 0) * ACROSS })).sort((a, b) => a.across - b.across),
    ...servers.map((mark) => ({ mark, across: furthest * ACROSS })),
  ];
  const isPlaced = places.map(() => true);
  for (const { mark } of moving) isPlaced[mark] = false;
  const top = Math.min(...moving.map(({ mark }) => (places[mark] as Place)[1]));
  const place = (mark: number, right: number): number => {
    const others = found.filter((_, other) => isPlaced[other] && other !== mark);
    const ends = lines.flatMap(({ a, b }) => {
      const other = a === mark ? b : b === mark ? a : undefined;
      return other !== undefined && isPlaced[other] ? [other] : [];
    });
    const between = lines.filter(({ a, b }) => a !== mark && b !== mark && isPlaced[a] && isPlaced[b]);
    /** How much is hidden, counted up to `most`. Two marks on each other are worse than any lines. */
    const hidden = (at: Place, most: number) => {
      const isCovered = others.some(([x, y]) => Math.abs(x - at[0]) < ROOM[0] && Math.abs(y - at[1]) < ROOM[1]);
      let count = isCovered ? lines.length * places.length * 2 : 0;
      for (const end of ends) {
        const to = found[end] as Place;
        const middle: Place = [(at[0] + to[0]) / 2, (at[1] + to[1]) / 2];
        if (isOnName(middle, at) || isOnName(middle, to)) count += 1;
        for (const other of others) if (isBehind(other, at, to)) count += 1;
        if (count > most) return count;
      }
      for (const { a, b } of between) {
        if (isBehind(at, found[a] as Place, found[b] as Place)) count += 1;
        if (count > most) return count;
      }
      return count;
    };
    // Next to those before it, a chain is a straight line.
    const before = ends.filter((end) => upfs.includes(end)).map((end) => (found[end] as Place)[1]);
    const height = before.length > 0 ? before.reduce((sum, y) => sum + y, 0) / before.length : top;
    let best: { at: Place; hides: number; far: number } | undefined;
    for (let row = 0; row < 2 * moving.length + 4; row++) {
      for (const beside of [0, ACROSS / 2, ACROSS, ACROSS * 1.5]) {
        const at: Place = [right + beside, top + row * DOWN];
        const next = {
          at,
          hides: hidden(at, best?.hides ?? Number.POSITIVE_INFINITY),
          far: Math.abs(at[1] - height) + beside,
        };
        if (!best || next.hides < best.hides || (next.hides === best.hides && next.far < best.far)) best = next;
      }
    }
    if (best) found[mark] = best.at;
    isPlaced[mark] = true;
    return best?.hides ?? 0;
  };
  // The first ones do not know yet where the others will be, so they can go somewhere else later.
  for (let round = 0; round < ROUNDS; round++) {
    const hides = moving.map(({ mark, across }) => place(mark, (places[mark] as Place)[0] + across));
    if (round > 0 && hides.every((count) => count === 0)) break;
  }
  return found;
}

/** How many UPFs are between each UPF and the nearest gNB. */
function stepsOf(gnbs: ReadonlySet<number>, upfs: number[], lines: Line[]): Map<number, number> {
  const atGnb = upfs.filter((upf) =>
    lines.some(({ a, b }) => (a === upf && gnbs.has(b)) || (b === upf && gnbs.has(a))),
  );
  const steps = new Map(atGnb.map((upf) => [upf, 0]));
  // What is added in the loop is visited too.
  for (const [upf, step] of steps) {
    for (const { a, b, isChain } of lines) {
      const next = a === upf ? b : b === upf ? a : undefined;
      if (isChain && next !== undefined && !steps.has(next)) steps.set(next, step + 1);
    }
  }
  return steps;
}

/** If the name of a line, in its middle, would be on the name of a mark, which is below it. */
export function isOnName([x, y]: Place, mark: Place): boolean {
  return Math.abs(x - mark[0]) < 60 && Math.abs(y - mark[1] - 50) < 18;
}

/** If the line from `from` to `to` runs behind a mark that is not one of its ends. */
export function isBehind([x, y]: Place, from: Place, to: Place): boolean {
  const [across, down] = [to[0] - from[0], to[1] - from[1]];
  const length = across ** 2 + down ** 2;
  if ((x === from[0] && y === from[1]) || (x === to[0] && y === to[1]) || length === 0) return false;
  const share = Math.min(Math.max(((x - from[0]) * across + (y - from[1]) * down) / length, 0), 1);
  return Math.hypot(from[0] + across * share - x, from[1] + down * share - y) < BEHIND;
}
