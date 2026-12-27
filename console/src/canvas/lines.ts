// Which lines and faults are drawn when there are more than fit.
import { NONE } from "../run/run.ts";
import { type Link, linkKey, type Mark, MOST, type Network } from "./network.ts";
import type { Past, Strike } from "./past.ts";

/** So many places of faults are marked one by one. It has to be more than there can be marks. */
export const MOST_STRIKES = 64;

/** The lines from phones to the gNBs that they use now, first those of the most phones. */
export function linksOfPhones({ marks, markOf, plot, where }: Network, cells: Past["cell"]): Link[] {
  const found = new Map<string, { link: Link; phones: number }>();
  for (const [a, { role, nodes, isGroup }] of marks.entries()) {
    if (role !== "phone") continue;
    for (const node of nodes) {
      // It is a dot on the map, with a line of its own.
      if (plot && isGroup && where.has(node)) continue;
      const cell = cells[node] as number;
      const b = cell === NONE ? NONE : (markOf[cell] as number);
      if (b === NONE) continue;
      const key = linkKey(a, b);
      const known = found.get(key);
      if (known) known.phones += 1;
      else found.set(key, { link: { key, a, b, on: ["N1"] }, phones: 1 });
    }
  }
  return [...found.values()].sort((one, other) => other.phones - one.phones).map(({ link }) => link);
}

/**
 * The lines to draw, and how many are left out. First come those that show something now, then those of the core,
 * of phones, and between gNBs.
 */
export function linesNow(
  { marks, links }: Network,
  ofPhones: Link[],
  live: string | undefined,
  lit: ReadonlySet<string> | undefined,
): { lines: Link[]; left: number } {
  const known = new Map([...links, ...ofPhones].map((link) => [link.key, link]));
  const now = [...(live ? [live] : []), ...(lit ?? [])].map((key): Link => {
    const [a, b] = key.split(" ").map(Number) as [number, number];
    // A phone can have used another gNB before.
    const isOfPhone = marks[a]?.role === "phone" || marks[b]?.role === "phone";
    return known.get(key) ?? { key, a, b, on: isOfPhone ? ["N1"] : [] };
  });
  const isOfCore = ({ a, b }: Link) => marks[a]?.role === "function" || marks[b]?.role === "function";
  const between = links.filter((link) => !isOfCore(link));
  const all = new Map([...now, ...links.filter(isOfCore), ...ofPhones, ...between].map((link) => [link.key, link]));
  const lines = [...all.values()].slice(0, MOST - marks.length - MOST_STRIKES);
  return { lines, left: all.size - lines.length };
}

/** The faults to draw. When they struck at too many places, those on lines count at one of the two marks. */
export function strikesNow(marks: Mark[], strikes: ReadonlyMap<string, Strike>): ReadonlyMap<string, Strike> {
  if (strikes.size <= MOST_STRIKES) return strikes;
  const merged = new Map<string, Strike>();
  for (const [key, { count, row }] of strikes) {
    const ends = key.split(" ");
    const at = ends.find((end) => marks[Number(end)]?.role === "gnb") ?? (ends[0] as string);
    const known = merged.get(at);
    merged.set(at, { count: count + (known?.count ?? 0), row: Math.max(row, known?.row ?? NONE) });
  }
  return merged;
}
