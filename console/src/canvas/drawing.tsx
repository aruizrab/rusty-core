import { type Signal, useSignal } from "@preact/signals";
import { useLayoutEffect, useMemo, useRef } from "preact/hooks";
import type { Capture, Messages } from "../run/capture.ts";
import { kindNumber as kinds, NONE, type Run } from "../run/run.ts";
import { answersLostBefore, causesOf, lostBefore } from "../run/view.ts";
import { duration, nameOf } from "../text.ts";
import { keyOf, type Open, opened } from "./between.ts";
import { Card } from "./card.tsx";
import { Hand } from "./fingers.ts";
import { fitWithWords, roomFor, type View, wordsAt } from "./fit.ts";
import { useFrom } from "./follow.ts";
import { linesNow, linksOfPhones, strikesNow } from "./lines.ts";
import { Aside, Away, Coverage, Crowd, Legend } from "./map.tsx";
import { Grips, MarkOf, Now, nameAt, STILL, Struck, Wire } from "./marks.tsx";
import { nearest } from "./nearest.ts";
import { type Link, linkKey, type Mark, type Network, network, plan } from "./network.ts";
import { changesOf, Past, type Status, statusOf } from "./past.ts";
import type { Play } from "./play.ts";
import { Sign } from "./sign.tsx";
import { isForFingers } from "./touch.ts";
import { phonesOnMap } from "./where.ts";
import { Windows } from "./windows.tsx";

export interface NetworkProps {
  play: Play;
  /** The node of the phone that is followed. */
  phone: number | undefined;
  onFollow: (node: number | undefined) => void;
  /** The event of which the causes are lit while nothing plays. */
  chosen?: number | undefined;
  onChoose?: (row: number) => void;
  /** Goes to the first event of a procedure and shows the rest of it, if the page has a list for that. */
  onProcedure?: (row: number) => void;
  /** Makes a file of messages. Without it, the lines do not open. */
  onSave?: (messages: Messages) => Promise<Capture>;
  /** The open windows, for a page that takes the canvas away for a while. */
  windows?: Signal<Open[]>;
  /** On a page with more than this, the wheel and a finger that goes up or down scroll the page. */
  isPart?: boolean;
}

type Pointed = Pick<MouseEvent, "clientX" | "clientY">;

/** The network of a run: where messages travel, what each node is doing, and where something went wrong. */
export function NetworkCanvas({
  play,
  phone,
  onFollow,
  chosen,
  onChoose,
  onProcedure,
  onSave,
  windows: kept,
  isPart = false,
}: NetworkProps) {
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

  // These change with each event and not with each frame.
  const moving = useFrom(play, (from) => from.moving.value?.row);
  const silence = useFrom(play, (from) => (from.moving.value?.is === "silent" ? from.moving.value.length : undefined));
  const row = silence === undefined ? moving : undefined;
  const isStill = !play.isPlaying.value && moving === undefined;
  /** The place in the run in nanoseconds. While nothing else happens, phones on the map still move. */
  const time = useFrom(play, ({ moving, seen, run: { time } }) => {
    const now = moving.value;
    if (now?.is === "silent" && !STILL.matches) return (time[now.row] as number) - now.length * (1 - now.share);
    return time[Math.max(seen.value, 0)] as number;
  });

  // A phone of a group that does something now gets a mark at its place on the map until the next event.
  const about = row ?? (isStill ? chosen : undefined);
  const speaker = about === undefined ? NONE : (run.phone[about] as number);
  const onMap = useMemo(() => withSpeaker(run, net, speaker), [run, net, speaker]);
  const phoneLinks = useMemo(() => linksOfPhones(onMap, past.cell), [onMap, past, seen]);

  const statuses = useMemo(() => onMap.marks.map((mark) => statusOf(past, mark)), [onMap, past, seen]);

  const selected = useSignal<string | undefined>(undefined);
  /** Where people moved marks to, by their keys. */
  const moved = useSignal<ReadonlyMap<string, readonly [number, number]>>(new Map());
  const marks = onMap.marks.map((mark) => {
    const [first] = mark.nodes;
    const position = mark.isPlaced && mark.role === "phone" ? net.where.at(first as number, time) : undefined;
    if (position && net.plot) {
      const [x, y] = net.plot.at(position);
      return { ...mark, x, y };
    }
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
  const cardHeight = useSignal(0);
  const above = active && !active.isGroup ? cardHeight.value : 0;
  const isNarrow = size.value.width - (hasList ? 285 : 0) < 620;
  // The scale and the colors are below each other if it is narrow.
  const room = roomFor(size.value.height, above, net.plot ? (isNarrow ? 46 : 24) : 0);
  const fitting = fitWithWords(net, marks, { width: size.value.width - (hasList ? 285 : 0), height: room.height });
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
    if (!mark || mark.isPlaced) return;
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

  const hand = useRef(new Hand());
  useLayoutEffect(() => {
    // Wherever it is lifted: what was below a finger can be gone by then, and the mouse can be outside of the canvas.
    const lift = (event: PointerEvent) => hand.current.up(event.pointerId);
    addEventListener("pointerup", lift);
    addEventListener("pointercancel", lift);
    return () => {
      removeEventListener("pointerup", lift);
      removeEventListener("pointercancel", lift);
    };
  }, []);
  const onPointerDown = (event: PointerEvent & { currentTarget: SVGSVGElement }) => {
    if (event.button !== 0) return;
    const key = (event.target as Element).closest<SVGElement>("[data-mark]")?.dataset.mark;
    // What the run says where it is stays there, so this moves the view.
    const free = marks.some((mark) => mark.key === key && !mark.isPlaced) ? key : undefined;
    hand.current.down(event.pointerId, { x: event.clientX, y: event.clientY }, event.isPrimary, free);
    // No click can come of two fingers, which would need the element below them.
    const { pointers } = hand.current;
    if (pointers.length > 1) for (const id of pointers) event.currentTarget.setPointerCapture(id);
  };
  const onPointerMove = (event: PointerEvent & { currentTarget: SVGSVGElement }) => {
    // The mouse was released outside of the window.
    if (event.buttons === 0) hand.current.up(event.pointerId);
    const canScroll = isPart && event.pointerType === "touch";
    const gesture = hand.current.move(event.pointerId, { x: event.clientX, y: event.clientY }, canScroll);
    if (!gesture) return;
    const { x, y } = gesture;
    if (gesture.is === "pinch") {
      const { left, top } = event.currentTarget.getBoundingClientRect();
      pan(x, y);
      zoom(gesture.by, gesture.middle.x - left, gesture.middle.y - top);
      return;
    }
    event.currentTarget.setPointerCapture(event.pointerId);
    if (gesture.key === undefined) pan(x, y);
    else move(gesture.key, x, y);
  };
  const select = (key: string | undefined) => {
    // The click at the end of a movement is none.
    if (hand.current.isMoving) hand.current.isMoving = false;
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
      hand.current.isMoving = false;
      choose(key);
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

  const lit = useMemo(
    () => (isStill && chosen !== undefined ? chainOf(run, onMap, chosen) : undefined),
    [run, onMap, chosen, isStill],
  );
  const ends = row === undefined ? undefined : endsOf(run, onMap, row);
  const live = ends && ends[0] !== ends[1] ? linkKey(...ends) : undefined;
  const { lines: links, left } = linesNow(onMap, phoneLinks, live, lit?.links);
  // A handover that goes on is a second line. A second connection could be one too.
  const next = marks.flatMap((mark) => {
    const [node] = mark.nodes;
    const handover = mark.role === "phone" && !mark.isGroup ? past.handoverOf(node as number) : undefined;
    const to = handover && marks[onMap.markOf[handover.to] as number];
    return to ? [{ key: mark.key, from: mark, to }] : [];
  });
  const phones = phonesOnMap(net, time).filter(({ node }) => node !== speaker);
  /** Chooses the phone on the map that is the closest one to a click. */
  const pickNear = (event: MouseEvent) => {
    event.stopPropagation();
    if (hand.current.isMoving || !box.current) return select(undefined);
    const { left, top } = box.current.getBoundingClientRect();
    const [x, y] = [(event.clientX - left - view.x) / view.zoom, (event.clientY - top - view.y) / view.zoom];
    const far = (phone: { x: number; y: number }) => Math.hypot(phone.x - x, phone.y - y);
    const nearest = phones.reduce((one, other) => (far(other) < far(one) ? other : one));
    pick(nearest.node);
  };
  /** Those that can be chosen. */
  const lines = onChoose && onSave ? links : [];
  const own = useSignal<Open[]>([]);
  const windows = kept ?? own;
  const openLine = ({ a, b }: Link) => {
    if (hand.current.isMoving) {
      hand.current.isMoving = false;
      return;
    }
    windows.value = opened(windows.value, marks[a] as Mark, marks[b] as Mark);
  };
  /** What a click beside the marks means. A finger is less exact than the mouse, and many lines meet at a mark. */
  const meant = ({ clientX, clientY }: Pointed, sheet: SVGSVGElement) => {
    const { left, top } = sheet.getBoundingClientRect();
    const at = { x: (clientX - left - view.x) / view.zoom, y: (clientY - top - view.y) / view.zoom };
    const reach = isForFingers() ? { mark: 22, line: 22 } : { mark: 0, line: 9 };
    return nearest(at, marks, lines, { mark: reach.mark / view.zoom, line: reach.line / view.zoom });
  };
  /** The line that a click would open where the mouse is. */
  const under = useSignal<string | undefined>(undefined);
  /** Where the mouse is on the canvas while no button is down. */
  const mouse = useRef<Pointed | undefined>(undefined);
  const lookAgain = ({ clientX, clientY, pointerType, buttons }: PointerEvent) => {
    mouse.current = pointerType === "mouse" && buttons === 0 ? { clientX, clientY } : undefined;
    lookUnder();
  };
  const lookUnder = () => {
    const [at, sheet] = [mouse.current, box.current];
    const isOnLine = at && document.elementFromPoint(at.clientX, at.clientY)?.closest(".grip");
    under.value = isOnLine && sheet ? meant(at, sheet).link?.key : undefined;
  };
  // Not only the mouse moves: the keys and the wheel move the view, and phones move on the map.
  useLayoutEffect(lookUnder);
  const clickAt = (event: MouseEvent, hit?: Link) => {
    if (hand.current.isMoving || !box.current) return select(undefined);
    // The one of a screen reader is nowhere.
    if (event.detail === 0 && hit) return openLine(hit);
    const { mark, link } = meant(event, box.current);
    if (mark) choose(mark.key);
    else if (link) openLine(link);
    else select(undefined);
  };
  const pick = (node: number) => {
    if (run.roles[node] === "gnb") apartGnb.value = node;
    else onFollow(node);
    selected.value = `node ${run.nodes[node]}`;
  };
  /** With the mouse or the keyboard. A phone that has a mark only while it does something keeps it by being followed. */
  const choose = (key: string) => {
    if (hand.current.isMoving || net.marks.some((mark) => mark.key === key)) select(key);
    else pick(speaker);
  };
  const isLive = (at: number) => ends?.includes(at) ?? false;
  // Phones on the map stand in front of the gNBs.
  const isInFront = ({ isPlaced, role }: Mark) => (isPlaced && role === "phone" ? 1 : 0);
  const order = marks.map((mark, at) => [mark, at] as const).sort(([a], [b]) => isInFront(a) - isInFront(b));
  // Words keep their size when the whole network is small, up to where they would cover each other.
  const words = wordsAt(view.zoom);
  // Too small for all words, so only names stay.
  const isFar = view.zoom < 0.6;
  const hasColumns =
    new Set(marks.flatMap(({ role, isGroup, x }) => (role === "phone" && isGroup ? [x] : []))).size > 1;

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
        onPointerMove={(event) => {
          onPointerMove(event);
          lookAgain(event);
        }}
        onPointerUp={lookAgain}
        onPointerLeave={() => {
          mouse.current = undefined;
          lookUnder();
        }}
        onClick={(event) => {
          if (!(event.target as Element).closest("[data-mark], [data-strike]")) clickAt(event);
        }}
        onKeyDown={onKeyDown}
      >
        <g transform={`translate(${view.x} ${view.y}) scale(${view.zoom})`}>
          {net.plot && <Coverage plot={net.plot} />}
          {net.plot && <Aside marks={marks} words={words} />}
          {lines.length > 0 && (
            <Grips
              links={lines}
              marks={marks}
              under={under.value}
              onOpen={(link, event) => (event ? clickAt(event, link) : openLine(link))}
            />
          )}
          <Crowd phones={phones} net={net} past={past} onPick={pickNear} />
          {next.map(({ key, from, to }) => (
            <line key={key} class="next" x1={from.x} y1={from.y} x2={to.x} y2={to.y} />
          ))}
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
          {order.map(([mark, at]) => (
            <MarkOf
              key={mark.key}
              run={run}
              mark={mark}
              status={statuses[at] as Status}
              isSelected={mark.key === selected.value}
              isLive={isLive(at)}
              isLit={lit?.marks.has(at) ?? false}
              // A single column of groups next to the map has room for the words.
              isFar={isFar && !(net.plot && mark.isGroup && !hasColumns)}
              onSelect={() => choose(mark.key)}
            />
          ))}
          <Away marks={marks} />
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
      {(left > 0 || (net.plot && room.hasLegend)) && (
        <div class={hasList ? "left aside" : "left"}>
          {left > 0 && <p>{left.toLocaleString("en")} more lines do not fit</p>}
          {net.plot && room.hasLegend && <Legend plot={net.plot} zoom={view.zoom} isNarrow={isNarrow} />}
        </div>
      )}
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
          onPick={pick}
          onShow={onProcedure ?? onChoose}
          onHeight={(height) => {
            cardHeight.value = height;
          }}
          onClose={() => {
            selected.value = undefined;
            box.current?.querySelector<SVGElement>(`[data-mark="${CSS.escape(active.key)}"]`)?.focus();
          }}
        />
      )}
      {onChoose && onSave && (
        <Windows
          open={windows}
          run={run}
          seen={seen}
          current={moving ?? play.row.value}
          phone={phone}
          marks={marks}
          room={size.value}
          onChoose={onChoose}
          onSave={onSave}
          onClosed={({ key }) => {
            const line = links.find(({ a, b }) => keyOf(marks[a] as Mark, marks[b] as Mark) === key);
            box.current?.querySelector<SVGElement>(line ? `[data-line="${line.key}"]` : ".grip")?.focus();
          }}
        />
      )}
    </section>
  );
}

/** On a map, a phone of a group is not at the mark of its group. */
function withSpeaker(run: Run, net: Network, node: number): Network {
  if (!net.plot || node === NONE || !net.marks[net.markOf[node] as number]?.isGroup || !net.where.has(node)) return net;
  const name = run.nodes[node] as string;
  const mark: Mark = {
    key: `node ${name}`,
    role: "phone",
    name,
    nodes: [node],
    isGroup: false,
    isPlaced: true,
    x: 0,
    y: 0,
  };
  return { ...net, marks: [...net.marks, mark], markOf: net.markOf.with(node, net.marks.length) };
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
  const lost = [...lostBefore(run, chosen), ...answersLostBefore(run, chosen)];
  for (const row of [chosen, ...lost, ...causesOf(run, chosen).rows]) {
    const ends = endsOf(run, net, row);
    if (!ends) continue;
    for (const end of ends) marks.add(end);
    if (ends[0] !== ends[1]) links.add(linkKey(...ends));
  }
  return { marks, links };
}

/** Next to the name of the line on which faults struck, or at the edge of the mark. */
function placeOfStrike(marks: Mark[], links: Link[], key: string): [number, number] {
  const [a, b] = key.split(" ").map((at) => marks[Number(at)] as Mark) as [Mark, Mark | undefined];
  if (!b) return [a.x + 30, a.y - 26];
  const [x, y] = nameAt(a, b, links.find((link) => link.key === key)?.on ?? []);
  return [x, y - 22];
}
