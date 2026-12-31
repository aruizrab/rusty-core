// What is on the canvas: marks, lines, faults, and what moves right now.
import { useSignal } from "@preact/signals";
import type { Part } from "../run/parts.ts";
import { kindNumber as kinds, NONE, type Run } from "../run/run.ts";
import { groupOf, neverArrived } from "../run/view.ts";
import { count, duration, nameOf } from "../text.ts";
import { namesOf } from "./between.ts";
import type { Link, Mark } from "./network.ts";
import type { Status } from "./past.ts";
import type { Play } from "./play.ts";

/** For people who do not want things to move. */
export const STILL = matchMedia("(prefers-reduced-motion: reduce)");

export function Wire(props: { link: Link; from: Mark; to: Mark; isLive: boolean; isLit: boolean }) {
  const { link, from, to, isLive, isLit } = props;
  const name = link.on.join(", ");
  const [x, y] = nameAt(from, to, link.on);
  // The phone that is followed stands so close to its gNB that this would lie on the name of its group's line.
  const hasRoom = Math.hypot(from.x - to.x, from.y - to.y) > 170;
  const ends = { x1: from.x, y1: from.y, x2: to.x, y2: to.y };
  return (
    <g class={`wire${isLive ? " live" : ""}${isLit ? " on" : ""}`} data-group={link.on[0]}>
      <line {...ends} />
      {name && (hasRoom || !link.on.includes("N1")) && (
        <text x={x} y={y}>
          {name}
        </text>
      )}
    </g>
  );
}

/**
 * Wide lines that nobody sees, for the pointer and the keys. They are one place in the order of tabs, and the arrow
 * keys go from one to the next.
 */
export function Grips(props: {
  links: Link[];
  marks: Mark[];
  /** The one that a click would open. */
  under: string | undefined;
  onOpen: (link: Link, event?: MouseEvent) => void;
}) {
  const { links, marks, under, onOpen } = props;
  const current = useSignal<string | undefined>(undefined);
  const at = Math.max(
    links.findIndex(({ key }) => key === current.value),
    0,
  );
  const onKeyDown = (event: KeyboardEvent & { currentTarget: SVGGElement }) => {
    if (event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) return;
    const by = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
    const isOpening = event.key === "Enter" || event.key === " ";
    if (by === undefined && !isOpening) return;
    event.preventDefault();
    event.stopPropagation();
    if (isOpening) return onOpen(links[at] as Link);
    const next = links[(at + (by as number) + links.length) % links.length] as Link;
    current.value = next.key;
    event.currentTarget.querySelector<SVGElement>(`[data-line="${next.key}"]`)?.focus();
  };
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: The lines in it have the focus and pass their keys on.
    <g onKeyDown={onKeyDown}>
      {links.map((link, nth) => {
        const [from, to] = [marks[link.a] as Mark, marks[link.b] as Mark];
        const on = link.on.length > 0 ? ` on ${link.on.join(", ")}` : "";
        return (
          // biome-ignore lint/a11y/useSemanticElements: There are no HTML buttons in SVG.
          <line
            key={link.key}
            class={`grip${link.key === under ? " under" : ""}`}
            data-line={link.key}
            role="button"
            tabindex={nth === at ? 0 : -1}
            aria-label={`Messages between ${namesOf(from, to).join(" and ")}${on}`}
            x1={from.x}
            y1={from.y}
            x2={to.x}
            y2={to.y}
            onFocus={() => {
              current.value = link.key;
            }}
            onClick={(event) => {
              event.stopPropagation();
              onOpen(link, event);
            }}
          />
        );
      })}
    </g>
  );
}

/** Phones are circles, gNBs squares on a corner, and core functions hexagons, as in docs/style. */
function Body({ role, name, isSmall }: { role: Mark["role"]; name?: string; isSmall?: boolean }) {
  if (role === "phone") return <circle class={name} r={isSmall ? 12 : 20} />;
  if (role === "gnb") return <path class={name} d="M0-27 27 0 0 27-27 0Z" />;
  return <path class={name} d="M0-36 31.2-18V18L0 36-31.2 18V-18Z" />;
}

export function MarkOf(props: {
  /** What it is, for those who point at it. */
  part?: Part | undefined;
  mark: Mark;
  status: Status;
  isSelected: boolean;
  isLive: boolean;
  isLit: boolean;
  /** Without room next to the name, and without the status, the count of a group stands below. */
  isFar: boolean;
  onSelect: () => void;
}) {
  const { mark, part, status, isSelected, isLive, isLit, isFar, onSelect } = props;
  const { role, name, nodes, isGroup, amount = nodes.length } = mark;
  const isCore = role === "function";
  // On the map, a phone can stand at its gNB, whose name is below.
  const isOnMap = mark.isPlaced && role === "phone";
  const isInside = isCore && !isGroup && name.length < 7;
  const short = name.length > 14 ? `${name.slice(0, 13)}…` : name;
  const label = isGroup ? `${name}, ${count(amount, "node")}` : mark.site ? `${name}, drawn beside its place` : name;
  return (
    // biome-ignore lint/a11y/useSemanticElements: There are no HTML buttons in SVG.
    <g
      class={`node ${role}${isLive ? " live" : ""}${isLit ? " on" : ""}`}
      data-mark={mark.key}
      transform={`translate(${mark.x} ${mark.y})`}
      role="button"
      tabindex={0}
      aria-pressed={isSelected}
      aria-label={status.words ? `${label}, ${status.words.replace(/^[✓✕…] /, "")}` : label}
      onClick={onSelect}
    >
      <title>{part ? `${label}\n${part.name}. ${part.does}` : label}</title>
      {isOnMap ? (
        <circle class="grab" r="20" />
      ) : (
        <rect class="grab" x="-40" y="-36" width="80" height={isCore ? 72 : 96} />
      )}
      {isGroup && !isCore && (
        <>
          <g transform="translate(9 -9)">
            <Body role={role} />
          </g>
          <g transform="translate(4.5 -4.5)">
            <Body role={role} />
          </g>
        </>
      )}
      <Body role={role} name="body" isSmall={isOnMap} />
      <text
        class={isInside ? "name inside" : "name"}
        y={isInside ? 0 : isCore ? 50 : isOnMap ? -24 : role === "gnb" ? 41 : 34}
        dy={isOnMap && status.words && !isFar ? "-1.25em" : undefined}
      >
        {short}
        {isGroup && (
          <tspan class="amount" {...(isFar ? { x: 0, dy: "1.1em" } : {})}>
            {` × ${amount.toLocaleString("en")}`}
          </tspan>
        )}
      </text>
      {status.words && (
        <text
          class={`status ${status.is}`}
          y={isOnMap ? -24 : role === "gnb" ? 41 : 34}
          dy={isOnMap ? undefined : "1.25em"}
        >
          {status.words}
        </text>
      )}
    </g>
  );
}

export function Struck(props: {
  at: [number, number];
  strikes: number;
  name: string;
  choose: (() => void) | undefined;
}) {
  const { at, strikes, name, choose } = props;
  const label = `${count(strikes, "fault")} here so far, the last one: ${name}`;
  return (
    // biome-ignore lint/a11y/useSemanticElements: There are no HTML buttons in SVG.
    <g
      class="strike"
      data-strike
      transform={`translate(${at[0]} ${at[1]})`}
      role="button"
      tabindex={0}
      aria-label={label}
      onClick={choose}
      onKeyDown={(event) => {
        if (event.key !== "Enter" && event.key !== " ") return;
        event.preventDefault();
        event.stopPropagation();
        choose?.();
      }}
    >
      <title>{label}</title>
      <circle r="11" />
      <path d="M1-8-5 1H-1L-2 8 5-2H1Z" />
      {strikes > 1 && <text x="15">{strikes.toLocaleString("en")}</text>}
    </g>
  );
}

/** Where a fault waits for messages. */
export function Trap({ at, title }: { at: [number, number]; title: string }) {
  return (
    <g class="trap" transform={`translate(${at[0]} ${at[1]})`}>
      <title>{`You set a fault here: ${title}`}</title>
      <circle r="16" />
      <path d="M1-8-5 1H-1L-2 8 5-2H1Z" />
    </g>
  );
}

/** What happens right now: a message on its way, or a word at the node where it happens. */
export function Now(props: {
  play: Play;
  marks: Mark[];
  ends: [number, number];
  /** What is in sight, from left to right. */
  sight: [number, number];
  /** The size of words. */
  size: number;
}) {
  const { play, marks, ends, sight, size } = props;
  const { run } = play;
  const moving = play.moving.value;
  if (moving?.is !== "event") return null;
  const { row, share } = moving;
  const [from, to] = ends.map((at) => marks[at]) as [Mark, Mark];
  const kind = run.kind[row];
  if (kind === kinds.fault || from === to || run.interface[row] === NONE) {
    const middle = { x: (from.x + to.x) / 2, y: (from.y + to.y) / 2 };
    return (
      <Bubble
        sight={sight}
        size={size}
        x={middle.x}
        y={middle.y - 50}
        words={wordsOf(run, row)}
        isBad={kind === kinds.fault}
      />
    );
  }
  const isLost = kind === kinds.lost || neverArrived(run, row);
  const arrival = kind === kinds.sent ? (run.message[row] as number) : NONE;
  const isLate = arrival >= 0 && run.time[arrival] !== run.time[row];
  // One that arrives later stops halfway, and goes on from there when it arrives.
  const [start, end] = isLost || isLate ? [0, 0.5] : kind === kinds.received ? [0.5, 1] : [0, 1];
  const eased = share < 0.5 ? 2 * share * share : 1 - (2 - 2 * share) ** 2 / 2;
  const place = STILL.matches ? (isLost || isLate ? 0.5 : 0.62) : start + (end - start) * eased;
  const x = from.x + (to.x - from.x) * place;
  const y = from.y + (to.y - from.y) * place;
  const isBroken = isLost && (share > 0.7 || STILL.matches);
  const late = isLate ? `, arrives ${duration((run.time[arrival] as number) - (run.time[row] as number))} later` : "";
  return (
    <>
      <g class={isBroken ? "letter lost" : "letter"} transform={`translate(${x} ${y})`}>
        <rect x="-14" y="-10" width="28" height="20" rx="2" />
        <path d={isBroken ? "M-6-5 6 5M6-5-6 5" : "M-13-9 0 2 13-9"} />
      </g>
      <Bubble
        sight={sight}
        size={size}
        x={x}
        y={y - 30}
        words={`${wordsOf(run, row)}${isBroken ? " never arrives" : late}`}
        isBad={isBroken}
      />
    </>
  );
}

function wordsOf(run: Run, row: number): string {
  const name = nameOf(run, row);
  const on = run.interfaces[run.interface[row] as number];
  if (run.kind[row] === kinds.fault) return `Fault: ${name}`;
  if (run.kind[row] === kinds.timer_expired) return `Timer ${name} runs out`;
  if (on === "command") return `Command: ${name}`;
  return on !== undefined && groupOf(on) === "N6" ? "IP packet" : name;
}

function Bubble(props: { x: number; y: number; words: string; isBad: boolean; sight: [number, number]; size: number }) {
  const { x, y, words, isBad, sight, size } = props;
  const text = words.length > 60 ? `${words.slice(0, 59)}…` : words;
  // Nearly the width of the words. SVG cannot measure them before they are drawn.
  const width = text.length * 0.56;
  const half = (width / 2 + 0.9) * size;
  const inSight = Math.max(Math.min(x, sight[1] - half), sight[0] + half);
  return (
    <g class={isBad ? "bubble bad" : "bubble"} transform={`translate(${inSight} ${y})`}>
      <rect x={`${-width / 2 - 0.7}em`} y="-0.95em" width={`${width + 1.4}em`} height="1.9em" rx="4" />
      <text>{text}</text>
    </g>
  );
}

/** Where the name of a line is. Lines that cross do so in the middle, and names in a column would cover each other. */
export function nameAt(from: Mark, to: Mark, on: Link["on"]): [number, number] {
  if (from.role !== "gnb" && to.role === "gnb") return nameAt(to, from, on);
  let share = 0.5;
  if (from.role === "gnb" && to.role === "gnb") share = from.y < to.y ? 0.68 : 0.32;
  else if (from.role === "gnb" && to.role === "function") share = on.includes("N3") ? 0.55 : 0.3;
  // Near the gNB, because the phone that is followed stands in the middle.
  else if (from.role === "gnb") share = Math.min(62 / Math.max(from.x - to.x, 1), 0.5);
  return [from.x + (to.x - from.x) * share, from.y + (to.y - from.y) * share];
}
