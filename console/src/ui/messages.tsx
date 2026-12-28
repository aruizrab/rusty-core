import { useSignal } from "@preact/signals";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { lineHeight } from "../canvas/touch.ts";
import { type Part, partOf } from "../run/parts.ts";
import { kindNumber as kinds, NONE, type Role, type Run } from "../run/run.ts";
import { endOfLost, groupOf, lineOf, neverArrived } from "../run/view.ts";
import { choose, current, phone, play, shown } from "../state.ts";
import { count, duration, nameOf, seconds, sentence } from "../text.ts";
import { Shape } from "./marks.tsx";

/** The names of the nodes, above the lines. The style sheet has this height too. */
const HEAD = 50;
/** Browsers stop at about 17 million pixels. Longer lists scroll faster than their scroll bar. */
const TALLEST = 8_000_000;

/** One vertical line of the diagram: a node, or all nodes of a kind if there are too many. */
interface Lane {
  name: string;
  role: Role | undefined;
  part: Part | undefined;
}

/** From the radio to the data network, as a message travels. */
const ORDER = ["amf", "ausf", "udm", "nssf", "pcf", "smf", "upf"];

function lanesOf(run: Run, lines: Int32Array): { lanes: Lane[]; laneOf: Map<number, number> } {
  const nodes = new Set<number>();
  for (const row of lines) {
    if (row === NONE) continue;
    nodes.add(run.node[row] as number);
    if (run.peer[row] !== NONE) nodes.add(run.peer[row] as number);
  }
  const of = (role: Role) => [...nodes].filter((node) => run.roles[node] === role);
  const place = (node: number) => {
    const at = ORDER.indexOf(run.parts[node] as string);
    return at < 0 ? ORDER.length : at;
  };
  const lanes: Lane[] = [];
  const laneOf = new Map<number, number>();
  const add = (members: number[], most: number, together: string) => {
    for (const node of members) {
      if (members.length > most) laneOf.set(node, lanes.length);
      else {
        laneOf.set(node, lanes.length);
        lanes.push({ name: run.nodes[node] as string, role: run.roles[node], part: partOf(run, node) });
      }
    }
    if (members.length > most)
      lanes.push({ name: together, role: run.roles[members[0] as number], part: partOf(run, members[0] as number) });
  };
  add(of("timeline"), 1, "timeline");
  add(of("phone"), 3, "phones");
  add(of("gnb"), 4, "gNBs");
  add(
    of("function").sort((a, b) => place(a) - place(b)),
    12,
    "core",
  );
  return { lanes, laneOf };
}

export function Messages({ run }: { run: Run }) {
  const { lines, hidden } = shown.value;
  const { lanes, laneOf } = useMemo(() => lanesOf(run, lines), [run, lines]);
  const [lineHigh] = useState(() => lineHeight(30));
  const box = useRef<HTMLDivElement>(null);
  const top = useSignal(0);
  const scrolled = useRef(0);
  const view = useSignal(600);
  const total = lines.length * lineHigh;
  const height = Math.min(total, TALLEST);

  const goTo = (pixels: number) => {
    const element = box.current;
    if (!element) return;
    top.value = Math.min(Math.max(pixels, 0), Math.max(total - view.value, 0));
    const share = total > view.value ? top.value / (total - view.value) : 0;
    scrolled.current = Math.round(share * Math.max(height - view.value, 0));
    element.scrollTop = scrolled.current;
  };
  const onScroll = () => {
    const now = box.current?.scrollTop ?? 0;
    const moved = now - scrolled.current;
    scrolled.current = now;
    const range = Math.max(height - view.value, 1);
    const isShort = height === total;
    // The wheel moves by pixels, and the scroll bar through the whole list.
    const isBar = Math.abs(moved) > view.value * 2 || now <= 0 || now >= range;
    if (isShort) top.value = now;
    else if (isBar) top.value = (now / range) * (total - view.value);
    else top.value = Math.min(Math.max(top.value + moved, 0), total - view.value);
  };

  useLayoutEffect(() => {
    const element = box.current;
    if (!element) return;
    const observer = new ResizeObserver(() => {
      view.value = Math.max(element.clientHeight - HEAD, lineHigh);
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [view]);
  const open = current.value;
  // The place in the run stays in sight when the filters change. Without one, the list starts at its top.
  useLayoutEffect(() => {
    const at = play.value?.at.value ?? NONE;
    const line = at === NONE ? NONE : lineOf(shown.value, play.value?.steps.value[at] as number);
    goTo(line === NONE ? 0 : line * lineHigh - view.value / 3);
  }, [lines]);
  useEffect(() => {
    if (open === undefined) return;
    const line = lineOf(shown.value, open);
    if (line === NONE) return;
    const from = line * lineHigh;
    if (from < top.value + lineHigh || from > top.value + view.value - 2 * lineHigh) goTo(from - view.value / 3);
  }, [open]);

  const step = (by: number) => {
    const current = open === undefined ? NONE : lineOf(shown.value, open);
    const isFar = Math.abs(by) >= lines.length;
    const start = current === NONE && !isFar ? Math.floor(top.value / lineHigh) : current + by;
    let line = Math.min(Math.max(start, 0), lines.length - 1);
    if (lines[line] === NONE) line += by < 0 ? -1 : 1;
    const row = lines[line];
    if (row !== undefined && row !== NONE) choose(row);
  };
  const onKeyDown = (event: KeyboardEvent) => {
    const page = Math.max(Math.floor(view.value / lineHigh) - 2, 1);
    const steps: Record<string, number> = {
      ArrowDown: 1,
      ArrowUp: -1,
      PageDown: page,
      PageUp: -page,
      Home: -lines.length,
      End: lines.length,
    };
    const by = steps[event.key];
    if (by === undefined || event.altKey || event.ctrlKey || event.metaKey) return;
    event.preventDefault();
    step(by);
  };

  const first = Math.max(Math.floor(top.value / lineHigh) - 5, 0);
  // The time stands where it changes, and at the top, so that it is always in sight.
  const firstInSight = Math.ceil(top.value / lineHigh);
  const last = Math.min(Math.ceil((top.value + view.value) / lineHigh) + 5, lines.length);
  const activeLine = open === undefined ? NONE : lineOf(shown.value, open);
  const x = (lane: number) => ((lane + 0.5) / Math.max(lanes.length, 1)) * 100;

  return (
    <section class="messages" aria-label="Messages">
      <div
        ref={box}
        class="scroll"
        style={{ "--line-high": `${lineHigh}px` }}
        role="listbox"
        tabIndex={0}
        aria-label={`What happened ${phone.value === undefined ? "in the network" : `to ${run.nodes[phone.value]}`}`}
        aria-activedescendant={activeLine >= first && activeLine < last ? `line-${activeLine}` : undefined}
        onScroll={onScroll}
        onKeyDown={onKeyDown}
        // A line that is scrolled away is taken out of the page, and a focus on it would be lost.
        onFocusIn={(event) => {
          if (event.target !== event.currentTarget) event.currentTarget.focus({ preventScroll: true });
        }}
      >
        <div class="head" aria-hidden="true">
          <span class="time">Seconds</span>
          <span class="on">On</span>
          <span class="name">What</span>
          <svg class="lanes" width="100%" height="44" aria-hidden="true">
            {lanes.map(({ name, role, part }, lane) => (
              <svg key={name} x={`${x(lane)}%`} overflow="visible" aria-hidden="true">
                <title>{part ? `${name}\n${part.name}. ${part.does}` : name}</title>
                {/* Names of neighbors are at different heights, because they are wider than a lane. */}
                <text y={lane % 2 === 0 ? 11 : 25} text-anchor="middle">
                  {name.length > 12 ? `${name.slice(0, 11)}…` : name}
                </text>
                <g transform="translate(0 36)">
                  <Shape of={role} />
                </g>
              </svg>
            ))}
          </svg>
        </div>
        <div class="all" style={{ height: `${height}px` }}>
          <div class="lines" style={{ transform: `translateY(${scrolled.current - top.value + first * lineHigh}px)` }}>
            {Array.from({ length: last - first }, (_, at) => {
              const line = first + at;
              const row = lines[line] as number;
              if (row === NONE) {
                const before = run.time[lines[line - 1] as number] as number;
                const after = run.time[lines[line + 1] as number] as number;
                return <Silence key={line} length={after - before} hidden={hidden[line] as number} />;
              }
              const previous = lines[line - 1];
              return (
                <Line
                  key={line}
                  run={run}
                  row={row}
                  line={line}
                  of={lines.length}
                  isChosen={row === open}
                  isPlaying={play.value?.isPlaying.value ?? false}
                  hasTime={
                    line === firstInSight ||
                    previous === undefined ||
                    previous === NONE ||
                    run.time[previous] !== run.time[row]
                  }
                  from={x(laneOf.get(run.node[row] as number) ?? 0)}
                  to={run.peer[row] === NONE ? undefined : x(laneOf.get(run.peer[row] as number) ?? 0)}
                  lanes={lanes.length}
                />
              );
            })}
          </div>
        </div>
        {lines.length === 0 && <p class="nothing">Nothing passes the filters.</p>}
      </div>
    </section>
  );
}

function Silence({ length, hidden }: { length: number; hidden: number }) {
  return (
    <div class="silence" role="option" tabIndex={-1} aria-selected="false" aria-disabled="true">
      <span>
        {duration(length)} {hidden === 0 ? "of silence" : `without anything shown, ${count(hidden, "event")} hidden`}
      </span>
    </div>
  );
}

function Line(props: {
  run: Run;
  row: number;
  line: number;
  of: number;
  isChosen: boolean;
  isPlaying: boolean;
  hasTime: boolean;
  /** Where the nodes are, in percent of the width. */
  from: number;
  to: number | undefined;
  lanes: number;
}) {
  const { run, row, line, isChosen, from, to, lanes } = props;
  const kind = run.kind[row];
  const isMessage = run.interface[row] !== NONE && kind !== kinds.fault;
  const isLost = kind === kinds.lost || neverArrived(run, row);
  const what = kind === kinds.fault ? "Faults" : isMessage ? groupOf(run.interfaces[run.interface[row] as number]) : "";
  const text = sentence(run, row);
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: The list has the focus and takes the keys.
    <div
      id={`line-${line}`}
      class={`line${props.hasTime ? " new" : ""}${isChosen && props.isPlaying ? " playing" : ""}`}
      role="option"
      tabIndex={-1}
      aria-selected={isChosen}
      aria-posinset={line + 1}
      aria-setsize={props.of}
      aria-label={`${text}, at ${seconds(run.time[row] as number)} seconds${isLost ? ", never arrives" : ""}`}
      data-group={what}
      data-kind={run.kinds[kind as number]}
      title={text}
      onClick={() => choose(row)}
    >
      <span class="time">{props.hasTime ? seconds(run.time[row] as number) : ""}</span>
      <span class="on">
        {isMessage ? <b>{run.interfaces[run.interface[row] as number]}</b> : <Icon kind={kind as number} />}
      </span>
      <span class="name">
        {nameOf(run, row)}
        {isMessage && (
          <i class="who">
            {run.nodes[run.node[row] as number]} {kind === kinds.sent ? "→" : "←"} {run.nodes[run.peer[row] as number]}
          </i>
        )}
        <Aside run={run} row={row} isLost={isLost} />
      </span>
      <svg class="lanes" width="100%" height="100%" aria-hidden="true">
        {Array.from({ length: lanes }, (_, lane) => {
          const at = `${((lane + 0.5) / lanes) * 100}%`;
          return <line key={lane} class="lane" x1={at} x2={at} y1="0" y2="100%" />;
        })}
        {isMessage && to !== undefined && from !== to ? (
          <Arrow
            from={kind === kinds.sent ? from : to}
            to={kind === kinds.sent ? to : from}
            lane={100 / lanes}
            isLost={isLost}
          />
        ) : (
          <svg x={`${from}%`} y="50%" overflow="visible" aria-hidden="true">
            <Dot kind={kind as number} />
          </svg>
        )}
      </svg>
    </div>
  );
}

/** What is special about a line, in a word. */
function Aside({ run, row, isLost }: { run: Run; row: number; isLost: boolean }) {
  const kind = run.kind[row];
  const node = run.nodes[run.node[row] as number];
  if (isLost) return <i class="bad">never arrives</i>;
  if (kind === kinds.received) return <i>arrives</i>;
  if (kind === kinds.timer_expired) return <i>timer of {node} runs out</i>;
  if (kind === kinds.timer_set) return <i>timer of {node}</i>;
  if (kind === kinds.timer_cancelled) return null;
  if (kind === kinds.sent) {
    const arrival = run.message[row] as number;
    const later = arrival < 0 ? 0 : (run.time[arrival] as number) - (run.time[row] as number);
    return later > 0 ? <i>arrives {duration(later)} later</i> : null;
  }
  if (kind === kinds.fault) {
    const message = run.message[row] as number;
    return (
      <i>
        {message < 0 ? "" : `${nameOf(run, message)} of `}
        {node}
      </i>
    );
  }
  return <i>{node}</i>;
}

function Arrow({ from, to, lane, isLost }: { from: number; to: number; lane: number; isLost: boolean }) {
  const isRight = to > from;
  const end = isLost ? endOfLost(from, to, lane) : to;
  const tip = isRight ? "M0 0-8-4.5V4.5Z" : "M0 0 8-4.5V4.5Z";
  return (
    <>
      <line class="arrow" x1={`${from}%`} x2={`${end}%`} y1="50%" y2="50%" />
      {isLost && (
        <g class="missed">
          <line class="arrow" x1={`${end}%`} x2={`${to}%`} y1="50%" y2="50%" />
        </g>
      )}
      <svg x={`${end}%`} y="50%" overflow="visible" aria-hidden="true">
        {isLost ? <path class="cross" d="M-4-4 4 4M4-4-4 4" /> : <path class="tip" d={tip} />}
      </svg>
      {/* Above the cross, because in a narrow list there is no room for both. */}
      {isLost && (
        <svg class="missed" x={`${to}%`} y="50%" overflow="visible" aria-hidden="true">
          <path class="tip" d={tip} />
        </svg>
      )}
      <svg x={`${from}%`} y="50%" overflow="visible" aria-hidden="true">
        <circle class="tip" r="2.5" />
      </svg>
    </>
  );
}

function Dot({ kind }: { kind: number }) {
  if (kind === kinds.fault) return <path class="bolt" d="M1-8-5 1H-1L-2 8 5-2H1Z" />;
  if (kind === kinds.timer_expired) {
    return (
      <>
        <circle class="clock" r="6" />
        <path class="hand" d="M0-3.5V0H3" />
      </>
    );
  }
  return <circle class="dot" r="3.5" />;
}

function Icon({ kind }: { kind: number }) {
  return (
    <svg width="18" height="18" viewBox="-9 -9 18 18" aria-hidden="true">
      <Dot kind={kind} />
    </svg>
  );
}
