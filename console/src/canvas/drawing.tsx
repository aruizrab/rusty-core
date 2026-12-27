import { useComputed, useSignal } from "@preact/signals";
import { useLayoutEffect, useMemo, useRef } from "preact/hooks";
import { kindNumber as kinds, NONE, type Run } from "../run/run.ts";
import { causesOf, lostBefore } from "../run/view.ts";
import { duration, nameOf } from "../text.ts";
import { Card } from "./card.tsx";
import { type Point, pinch } from "./fingers.ts";
import { linesNow, linksOfPhones, strikesNow } from "./lines.ts";
import { MarkOf, Now, nameAt, Struck, Wire } from "./marks.tsx";
import { type Link, linkKey, type Mark, type Network, network, plan } from "./network.ts";
import { changesOf, Past, type Status, statusOf } from "./past.ts";
import type { Play } from "./play.ts";
import { Sign } from "./sign.tsx";

interface View {
  x: number;
  y: number;
  zoom: number;
}

export interface NetworkProps {
  play: Play;
  /** The node of the phone that is followed. */
  phone: number | undefined;
  onFollow: (node: number | undefined) => void;
  /** The event of which the causes are lit while nothing plays. */
  chosen?: number | undefined;
  onChoose?: (row: number) => void;
  /** On a page with more than this, the wheel and a finger that goes up or down scroll the page. */
  isPart?: boolean;
}

/** The network of a run: where messages travel, what each node is doing, and where something went wrong. */
export function NetworkCanvas({ play, phone, onFollow, chosen, onChoose, isPart = false }: NetworkProps) {
  const { run } = play;
  const plans = useMemo(() => plan(run), [run]);
  const changes = useMemo(() => changesOf(run), [run]);
  const apartGnb = useSignal<number | undefined>(undefined);
  const net = useMemo(() => {
    const apart = [phone, apartGnb.value].filter((node) => node !== undefined);
    return network(run, plans, new Set(apart));
  }, [run, plans, phone, apartGnb.value]);
  const past = useMemo(() => new Past(run, changes, net, phone), [run, changes, net, phone]);
  const seen = play.seen.value;
  past.seek(seen);
  const statuses = useMemo(() => net.marks.map((mark) => statusOf(past, mark)), [net, past, seen]);
  const phoneLinks = useMemo(() => linksOfPhones(net, past.cell), [net, past, seen]);

  const selected = useSignal<string | undefined>(undefined);
  /** Where people moved marks to, by their keys. */
  const moved = useSignal<ReadonlyMap<string, readonly [number, number]>>(new Map());
  const marks = net.marks.map((mark) => {
    const place = moved.value.get(mark.key);
    return place ? { ...mark, x: place[0], y: place[1] } : mark;
  });

  const box = useRef<SVGSVGElement>(null);
  const size = useSignal({ width: 900, height: 420 });
  useLayoutEffect(() => {
    const element = box.current;
    if (!element) return;
    const observer = new ResizeObserver(() => {
      size.value = { width: element.clientWidth, height: element.clientHeight };
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [size]);
  /** Undefined shows everything, whatever the size of the window. */
  const chosenView = useSignal<View | undefined>(undefined);
  const active = marks.find(({ key }) => key === selected.value);
  // The list of a group stands next to the network, if there is room.
  const hasList = active?.isGroup === true && size.value.width > 560;
  // What is known about a single mark stands above the network.
  const above = active && !active.isGroup && size.value.width > 560 ? 40 : 0;
  const room = { width: size.value.width - (hasList ? 285 : 0), height: size.value.height - above };
  const fitting = fit(net.marks, marks, room);
  const view = chosenView.value ?? { ...fitting, y: fitting.y + above };

  const zoom = (by: number, x = size.value.width / 2, y = size.value.height / 2) => {
    const now = chosenView.value ?? view;
    const next = Math.min(Math.max(now.zoom * by, 0.2), 4);
    const share = next / now.zoom;
    chosenView.value = { x: x - (x - now.x) * share, y: y - (y - now.y) * share, zoom: next };
  };
  const pan = (x: number, y: number) => {
    const now = chosenView.value ?? view;
    chosenView.value = { ...now, x: now.x + x, y: now.y + y };
  };
  const move = (key: string, x: number, y: number) => {
    const mark = marks.find((other) => other.key === key);
    if (!mark) return;
    // What fits must not change while something is dragged.
    chosenView.value = view;
    moved.value = new Map(moved.value).set(key, [mark.x + x / view.zoom, mark.y + y / view.zoom]);
  };
  const wheel = useRef((_event: WheelEvent) => {});
  wheel.current = (event) => {
    if (isPart && !event.ctrlKey && !event.metaKey) return;
    event.preventDefault();
    const { left, top } = (event.currentTarget as Element).getBoundingClientRect();
    const lines = event.deltaMode === 0 ? event.deltaY : event.deltaY * 30;
    zoom(Math.exp(-Math.min(Math.max(lines, -100), 100) / 400), event.clientX - left, event.clientY - top);
  };
  useLayoutEffect(() => {
    const element = box.current;
    const listen = (event: WheelEvent) => wheel.current(event);
    // Preact adds passive listeners, which cannot keep the page from scrolling.
    element?.addEventListener("wheel", listen, { passive: false });
    // Two fingers are for the network, also where one scrolls the page.
    const keep = (event: TouchEvent) => {
      if (event.touches.length > 1 && event.cancelable) event.preventDefault();
    };
    element?.addEventListener("touchmove", keep, { passive: false });
    return () => {
      element?.removeEventListener("wheel", listen);
      element?.removeEventListener("touchmove", keep);
    };
  }, []);

  /** Where each finger is, or the mouse while its button is down. */
  const pointers = useRef(new Map<number, Point>());
  const drag = useRef<{ key: string | undefined; from: Point; isMoving: boolean } | undefined>(undefined);
  const wasDragged = useRef(false);
  const onPointerDown = (event: PointerEvent) => {
    if (event.button !== 0 || pointers.current.size > 1) return;
    const from = { x: event.clientX, y: event.clientY };
    pointers.current.set(event.pointerId, from);
    const key = (event.target as Element).closest<SVGElement>("[data-mark]")?.dataset.mark;
    // A second finger moves the view with the first one, and no mark.
    drag.current =
      pointers.current.size > 1 ? { key: undefined, from, isMoving: true } : { key, from, isMoving: false };
  };
  const onPointerMove = (event: PointerEvent & { currentTarget: SVGSVGElement }) => {
    const before = pointers.current.get(event.pointerId);
    if (!drag.current || !before) return;
    const now = { x: event.clientX, y: event.clientY };
    const other = [...pointers.current].find(([id]) => id !== event.pointerId)?.[1];
    if (other) {
      pointers.current.set(event.pointerId, now);
      const { left, top } = event.currentTarget.getBoundingClientRect();
      const { x, y, by } = pinch(other, before, now);
      pan(x, y);
      zoom(by, (other.x + now.x) / 2 - left, (other.y + now.y) / 2 - top);
      return;
    }
    const { key, from, isMoving } = drag.current;
    const x = now.x - from.x;
    const y = now.y - from.y;
    // Less than this is a click that trembled.
    if (!isMoving && Math.hypot(x, y) < 5) return;
    // This is about to scroll the page.
    if (!isMoving && isPart && event.pointerType === "touch" && Math.abs(y) * 1.2 > Math.abs(x)) return;
    if (!isMoving) event.currentTarget.setPointerCapture(event.pointerId);
    pointers.current.set(event.pointerId, now);
    drag.current = { key, from: now, isMoving: true };
    if (key === undefined) pan(x, y);
    else move(key, x, y);
  };
  const onPointerUp = (event: PointerEvent) => {
    if (!pointers.current.delete(event.pointerId)) return;
    wasDragged.current = drag.current?.isMoving ?? false;
    const [left] = pointers.current.values();
    // The finger that stays goes on from where it is.
    drag.current = left && { key: undefined, from: left, isMoving: true };
  };
  const select = (key: string | undefined) => {
    if (wasDragged.current) wasDragged.current = false;
    else selected.value = selected.value === key ? undefined : key;
  };
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Escape" && selected.value !== undefined) {
      event.preventDefault();
      selected.value = undefined;
      return;
    }
    const key = (event.target as Element).closest<SVGElement>("[data-mark]")?.dataset.mark;
    if (key !== undefined && (event.key === "Enter" || event.key === " ")) {
      event.preventDefault();
      event.stopPropagation();
      wasDragged.current = false;
      select(key);
      return;
    }
    const way = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[event.key];
    if (!way || !event.shiftKey) return;
    event.preventDefault();
    event.stopPropagation();
    const [x, y] = way as [number, number];
    if (key === undefined) pan(-x * 40, -y * 40);
    else move(key, x * 20, y * 20);
  };

  // These change with each event and not with each frame.
  const moving = useComputed(() => play.moving.value?.row).value;
  const silence = useComputed(() => (play.moving.value?.is === "silent" ? play.moving.value.length : undefined)).value;
  const row = silence === undefined ? moving : undefined;
  const isStill = !play.isPlaying.value && moving === undefined;
  const lit = useMemo(
    () => (isStill && chosen !== undefined ? chainOf(run, net, chosen) : undefined),
    [run, net, chosen, isStill],
  );
  const ends = row === undefined ? undefined : endsOf(run, net, row);
  const live = ends && ends[0] !== ends[1] ? linkKey(...ends) : undefined;
  const { lines: links, left } = linesNow(net, phoneLinks, live, lit?.links);
  const isLive = (at: number) => ends?.includes(at) ?? false;
  // Words keep their size when the whole network is small, up to where they would cover each other.
  const words = 13 / Math.min(view.zoom, 1);
  // Too small for all words, so only names stay.
  const isFar = view.zoom < 0.6;

  return (
    <section class="canvas" aria-label="Network">
      {/* biome-ignore lint/a11y/useSemanticElements: There is no fieldset in SVG. */}
      <svg
        ref={box}
        class={`sheet${lit ? " lit" : ""}${isFar ? " far" : ""}${isPart ? " part" : ""}`}
        style={{ "--words": `${words}px` }}
        tabindex={0}
        role="group"
        aria-label="The network. Shift and the arrow keys move the view, or the mark that has the focus."
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
        onClick={(event) => {
          if (!(event.target as Element).closest("[data-mark], [data-strike]")) select(undefined);
        }}
        onKeyDown={onKeyDown}
      >
        <g transform={`translate(${view.x} ${view.y}) scale(${view.zoom})`}>
          {links.map((link) => (
            <Wire
              key={link.key}
              link={link}
              from={marks[link.a] as Mark}
              to={marks[link.b] as Mark}
              isLive={link.key === live}
              isLit={lit?.links.has(link.key) ?? false}
            />
          ))}
          {marks.map((mark, at) => (
            <MarkOf
              key={mark.key}
              mark={mark}
              status={statuses[at] as Status}
              isSelected={mark.key === selected.value}
              isLive={isLive(at)}
              isLit={lit?.marks.has(at) ?? false}
              isFar={isFar}
              onSelect={() => select(mark.key)}
            />
          ))}
          {Array.from(strikesNow(net.marks, past.strikes), ([key, strike]) => (
            <Struck
              key={key}
              at={placeOfStrike(marks, links, key)}
              strikes={strike.count}
              name={nameOf(run, strike.row)}
              choose={onChoose && (() => onChoose(strike.row))}
            />
          ))}
          {ends && (
            <Now
              play={play}
              marks={marks}
              ends={ends}
              sight={[-view.x / view.zoom, (size.value.width - view.x) / view.zoom]}
              size={words}
            />
          )}
        </g>
      </svg>
      {silence !== undefined && <p class="quiet">{duration(silence)} pass, and nothing of what is shown happens</p>}
      {left > 0 && <p class="left">{left.toLocaleString("en")} more lines do not fit</p>}
      <div class={hasList ? "tools aside" : "tools"}>
        <button type="button" aria-label="Zoom in" title="Zoom in" onClick={() => zoom(1.25)}>
          <Sign d="M8 3V13M3 8H13" />
        </button>
        <button type="button" aria-label="Zoom out" title="Zoom out" onClick={() => zoom(0.8)}>
          <Sign d="M3 8H13" />
        </button>
        <button
          type="button"
          aria-label="Tidy up"
          title="Tidy up: show everything, at its first place"
          onClick={() => {
            moved.value = new Map();
            chosenView.value = undefined;
          }}
        >
          <Sign d="M2 6V2H6M10 2H14V6M14 10V14H10M6 14H2V10" />
        </button>
      </div>
      {active && (
        <Card
          key={active.key}
          run={run}
          mark={active}
          past={past}
          status={statuses[marks.indexOf(active)] as Status}
          followed={phone}
          play={play}
          onPick={(node) => {
            if (active.role === "gnb") apartGnb.value = node;
            else onFollow(node);
            selected.value = `node ${run.nodes[node]}`;
          }}
          onClose={() => {
            selected.value = undefined;
            box.current?.querySelector<SVGElement>(`[data-mark="${CSS.escape(active.key)}"]`)?.focus();
          }}
        />
      )}
    </section>
  );
}

/** The marks between which a message goes, or the same one twice for anything else. The timeline has no mark. */
function endsOf(run: Run, { markOf }: Network, row: number): [number, number] | undefined {
  const message = run.message[row] as number;
  const sent = run.kind[row] === kinds.fault && message >= 0 ? message : row;
  let from = markOf[run.node[sent] as number] as number;
  let to = run.peer[sent] === NONE ? from : (markOf[run.peer[sent] as number] as number);
  // What arrives has its receiver first in the table.
  if (run.kind[sent] === kinds.received || run.kind[sent] === kinds.lost) [from, to] = [to, from];
  if (from === NONE) from = to;
  if (to === NONE) to = from;
  return from === NONE ? undefined : [from, to];
}

/** Everything that led to an event, as marks and lines. */
function chainOf(run: Run, net: Network, chosen: number): { marks: Set<number>; links: Set<string> } {
  const marks = new Set<number>();
  const links = new Set<string>();
  for (const row of [chosen, ...lostBefore(run, chosen), ...causesOf(run, chosen).rows]) {
    const ends = endsOf(run, net, row);
    if (!ends) continue;
    for (const end of ends) marks.add(end);
    if (ends[0] !== ends[1]) links.add(linkKey(...ends));
  }
  return { marks, links };
}

function fit(home: Mark[], marks: Mark[], { width, height }: { width: number; height: number }): View {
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

/** Next to the name of the line on which faults struck, or at the edge of the mark. */
function placeOfStrike(marks: Mark[], links: Link[], key: string): [number, number] {
  const [a, b] = key.split(" ").map((at) => marks[Number(at)] as Mark) as [Mark, Mark | undefined];
  if (!b) return [a.x + 30, a.y - 26];
  const [x, y] = nameAt(a, b, links.find((link) => link.key === key)?.on ?? []);
  return [x, y - 22];
}
