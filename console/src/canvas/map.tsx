// The map below the network: how strong each gNB is around it, the phones that are too many for marks of their own, and the scale.
import { useId } from "preact/hooks";
import { NONE } from "../run/run.ts";
import { besideOf, type Mark, type Network } from "./network.ts";
import { type Past, stateOf } from "./past.ts";
import { type Plot, type phonesOnMap, scaleOf } from "./where.ts";

/** Levels between which the color fades, in hundredths of dBm. */
const STRONG = -7000;
const WEAK = -12_000;
/** How much color a level gets. Where it is weak, that is little, because the rest of the network is there too. */
const strength = (rsrp: number) => 0.42 * Math.min(Math.max((rsrp - WEAK) / (STRONG - WEAK), 0), 1) ** 1.4;

/** The average signal around each gNB. Where several are strong, their colors add up. */
export function Coverage({ plot }: { plot: Plot }) {
  const id = useId();
  return (
    <g class="coverage">
      {plot.sites.map((site) => {
        const farthest = site.coverage.at(-1)?.distance;
        if (farthest === undefined) return null;
        const [x, y] = plot.at(site);
        const name = `${id}-${site.node}`;
        const r = farthest * plot.scale;
        return (
          <g key={site.node}>
            <radialGradient id={name} gradientUnits="userSpaceOnUse" cx={x} cy={y} r={r}>
              {site.coverage.map(({ rsrp, distance }) => (
                <stop key={rsrp} offset={distance / farthest} stop-opacity={strength(rsrp)} />
              ))}
            </radialGradient>
            <circle cx={x} cy={y} r={r} fill={`url(#${name})`} />
          </g>
        );
      })}
    </g>
  );
}

/** Phones and groups without a place stand next to the map, where the colors and the scale do not count. */
export function Aside({ marks, words }: { marks: Mark[]; words: number }) {
  const box = besideOf(marks, words);
  if (!box) return null;
  const { left, right, top, bottom } = box;
  return (
    <g class="beside">
      <rect x={left} y={top} width={right - left} height={bottom - top} rx="8" />
      <text x={(left + right) / 2} y={top + words}>
        Not to scale
      </text>
    </g>
  );
}

/** From the mark of a gNB that others leave no room for to where it really is. */
export function Away({ marks }: { marks: Mark[] }) {
  return (
    <g class="away">
      {marks.map(
        ({ key, site, x, y }) =>
          site && (
            <g key={key}>
              <line x1={site[0]} y1={site[1]} x2={x} y2={y} />
              <circle cx={site[0]} cy={site[1]} r="5" />
            </g>
          ),
      )}
    </g>
  );
}

/** What the colors and lengths of the map mean. */
export function Legend({ plot, zoom, isNarrow }: { plot: Plot; zoom: number; isNarrow: boolean }) {
  const { meters, pixels } = scaleOf(plot.scale * 100 * zoom);
  const hasCoverage = plot.sites.some(({ coverage }) => coverage.length > 0);
  return (
    <div class="legend">
      <p>
        <span class="scale" style={{ width: `${pixels}px` }} />
        {meters >= 1000 ? `${(meters / 1000).toLocaleString("en")} km` : `${meters.toLocaleString("en")} m`}
      </p>
      {hasCoverage && (
        <p title="A statistical model (3GPP TR 38.901). What a phone receives in this run also depends on obstacles, which are not drawn.">
          <span class="fade" />−{-STRONG / 100} to −{-WEAK / 100} dBm
          {isNarrow ? ", average" : " on average, without the obstacles of this run"}
        </p>
      )}
    </div>
  );
}

/** One path has all of them, because thousands of elements would not be quick enough (#58). */
export function Crowd(props: {
  phones: ReturnType<typeof phonesOnMap>;
  net: Network;
  past: Past;
  onPick: (event: MouseEvent) => void;
}) {
  const { phones, net, past, onPick } = props;
  if (phones.length === 0) return null;
  let dots = "";
  let lines = "";
  for (const { node, x, y } of phones) {
    const at = `M${x.toFixed(1)} ${y.toFixed(1)}`;
    dots += `${at}h0`;
    const gnb = past.cell[node] as number;
    const mark: Mark | undefined = gnb === NONE ? undefined : net.marks[net.markOf[gnb] as number];
    if (mark && stateOf(past, node) !== "deregistered") lines += `${at}L${mark.x.toFixed(1)} ${mark.y.toFixed(1)}`;
  }
  return (
    // The more there are, the smaller and fainter each one.
    <g class="crowd" style={{ "--dot": `${Math.min(Math.max(160 / Math.sqrt(phones.length), 4), 13)}px` }}>
      <path class="reach" d={lines} opacity={Math.min(0.75, 3 / Math.sqrt(phones.length))} />
      <path class="rim" d={dots} />
      <path class="dots" d={dots} />
      {/* biome-ignore lint/a11y/noStaticElementInteractions lint/a11y/useKeyWithClickEvents: The list of the group does the same with the keyboard. */}
      <path class="grab" data-dots d={dots} onClick={onPick} />
    </g>
  );
}
