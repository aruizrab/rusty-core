// How large the network is drawn, so that all of it is in sight.
import { besideOf, type Mark, type Network } from "./network.ts";

export interface View {
  x: number;
  y: number;
  zoom: number;
}

/** With less height for the network, it gets that of the legend too. */
const LOW = 160;

/** What a card above the network and the legend below it leave of the height. */
export function roomFor(height: number, card: number, legend: number): { height: number; hasLegend: boolean } {
  const hasLegend = card === 0 || height - card - legend >= LOW;
  return { height: height - card - (hasLegend ? legend : 0), hasLegend };
}

/** The size of words in the drawing, so that they stay readable when it is small. */
export const wordsAt = (zoom: number) => 13 / Math.min(zoom, 1);

/** Everything, with the box next to the map. That grows with its words, and those with everything that has to fit. */
export function fitWithWords(net: Network, marks: Mark[], room: { width: number; height: number }): View {
  const { plot } = net;
  if (!plot) return fit(net.marks, marks, room);
  const home = [...net.marks, { x: plot.left, y: plot.top }, { x: plot.right, y: plot.bottom }];
  let view = fit(home, marks, room);
  for (let round = 0; round < 4; round++) {
    const box = besideOf(net.marks, wordsAt(view.zoom));
    if (!box) break;
    // `fit` leaves room around marks, which the box has inside.
    view = fit([...home, { x: box.left + 70, y: box.top + 60 }], marks, room);
  }
  return view;
}

export function fit(
  home: { x: number; y: number }[],
  marks: Mark[],
  { width, height }: { width: number; height: number },
): View {
  const all = marks.length > 0 ? [...marks, ...home] : [{ x: 0, y: 0 }];
  const left = Math.min(...all.map(({ x }) => x)) - 80;
  const right = Math.max(...all.map(({ x }) => x)) + 80;
  const top = Math.min(...all.map(({ y }) => y)) - 68; // Room for the words above a mark.
  const bottom = Math.max(...all.map(({ y }) => y)) + 86;
  // The buttons are at the right edge.
  const wide = Math.max(width - 50, 1);
  const zoom = Math.min(1.4, wide / (right - left), height / (bottom - top)) || 1;
  return { x: (wide - (left + right) * zoom) / 2, y: (height - (top + bottom) * zoom) / 2, zoom };
}
