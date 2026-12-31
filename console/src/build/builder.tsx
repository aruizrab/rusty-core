import { useSignal } from "@preact/signals";
import { useEffect, useLayoutEffect, useMemo, useRef } from "preact/hooks";
import { Hand } from "../canvas/fingers.ts";
import { fit, wordsAt } from "../canvas/fit.ts";
import { MarkOf, Wire } from "../canvas/marks.tsx";
import type { Mark, Place } from "../canvas/network.ts";
import { saveFile } from "../canvas/save.ts";
import { Sign } from "../canvas/sign.tsx";
import { Tools, useSheet, useView } from "../canvas/view.tsx";
import { browserCore } from "../core/browser.ts";
import { Checker } from "../core/check.ts";
import { changeDraft, refused, runDraft, savedDraft } from "../state.ts";
import {
  type Board,
  boardOf,
  CLOSE,
  gnbAt,
  isClose,
  keyOf,
  type Problem,
  placeAt,
  positionAt,
  problemsIn,
  reachOf,
  scaleOf,
} from "./board.ts";
import type { Draft } from "./drafts.ts";
import { ElementCard } from "./element-card.tsx";
import { Field } from "./field.tsx";
import { dressed } from "./layout.ts";
import {
  addGnb,
  addGroup,
  addPhone,
  addPlaced,
  addUpf,
  type Content,
  changed,
  connect,
  endAt,
  type History,
  type Kind,
  move,
  type Piece,
  read,
  redone,
  textOf,
  undone,
} from "./scenario.ts";

/** Up to so many phones, the core checks each change by itself. Setting up more takes noticeably long. */
const QUICK = 500;
/** With more parts than this, nobody can tell them apart. */
const MOST = 100;
/** Always in sight: where the first gNBs and phones will stand. */
const HOME = [
  { x: -5, y: 215 },
  { x: 260, y: 215 },
];
/** Characters. Reading more than these with each key takes noticeably long. */
const LARGEST = 100_000;
/** So far from the edge, a mark stays in sight. */
const EDGE = 30;
/** Milliseconds. What is typed after such a pause is another step back. */
const PAUSE = 1000;
/** How many phones a new group has. */
const SOME = 20;

const PARTS: readonly { kind: Kind; name: string; words: string }[] = [
  { kind: "gnbs", name: "gNB", words: "A base station" },
  { kind: "phones", name: "Phone", words: "One phone" },
  { kind: "groups", name: "Group", words: "Many phones that are alike" },
  { kind: "upfs", name: "UPF", words: "Forwards the packets of phones" },
];

const NOTHING: Content = {
  pieces: [],
  core: { functions: [], upfs: [], servers: [] },
  hasRadio: false,
  steps: [],
  end: "",
  pieceAt: () => undefined,
};

/** People place gNBs and phones here. Whatever they do changes the text of the scenario, which is next to it. */
export function Builder({ name, history, dress }: Draft) {
  const text = textOf(history);
  /** What went wrong with the last thing that somebody tried. */
  const refusal = useSignal<string | undefined>(undefined);
  const selected = useSignal<string | undefined>(undefined);
  const moved = useSignal<ReadonlyMap<string, Place>>(new Map());
  /** While somebody writes without a pause: what the file was before, and when they last typed. */
  const typing = useRef<{ before: History; last: number }>(undefined);
  /** Where the caret goes in the text after a step back. */
  const caret = useRef<number>(undefined);
  const area = useRef<HTMLTextAreaElement>(null);

  // While somebody writes, the text can make no sense for a while. The drawing then stays as it was.
  const last = useRef(NOTHING);
  const isLarge = text.length > LARGEST;
  const content = useMemo(() => {
    try {
      return isLarge ? NOTHING : read(text);
    } catch {
      return undefined;
    }
  }, [text, isLarge]);
  if (content) last.current = content;
  const { pieces: elements, core, hasRadio: isMap, steps, end } = last.current;

  const set = changeDraft;
  /** Does something to the text. Returns false if that is not possible, and says why. */
  const apply = (work: (text: string) => string): boolean => {
    typing.current = undefined;
    try {
      set(changed(history, work(text)));
      refusal.value = undefined;
      return true;
    } catch (error) {
      refusal.value = error instanceof Error ? error.message : String(error);
      return false;
    }
  };
  const go = (way: typeof undone) => {
    typing.current = undefined;
    refusal.value = undefined;
    const next = way(history);
    caret.current = endOfChange(text, textOf(next));
    set(next);
  };
  // The browser would put it behind the last line.
  useLayoutEffect(() => {
    const at = caret.current;
    caret.current = undefined;
    if (at === undefined || document.activeElement !== area.current) return;
    area.current?.setSelectionRange(at, at);
    // Only this scrolls to it.
    area.current?.blur();
    area.current?.focus();
  }, [text]);
  // Nothing has the focus after a click next to everything, and then the browser would undo what was typed in the text,
  // where other things have changed since.
  const back = useRef(go);
  back.current = go;
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.altKey) return;
      // In a field, the browser undoes what was typed there.
      if ((event.target as Element).closest?.("input:not([type=checkbox])")) return;
      const key = event.key.toLowerCase();
      if (key !== "z" && key !== "y") return;
      event.preventDefault();
      back.current(key === "y" || event.shiftKey ? redone : undone);
    };
    addEventListener("keydown", onKey);
    return () => removeEventListener("keydown", onKey);
  }, []);

  const phones = elements.filter(usesGnb).reduce((sum, { count }) => sum + count, 0);
  const isChecked = !isLarge && phones <= QUICK;
  const problems = useProblems(text, isChecked);
  const byElement = useMemo(() => {
    const found = new Map<string, string[]>();
    for (const { line, words } of problems ?? []) {
      const about = line === undefined ? undefined : content?.pieceAt(line);
      if (about) found.set(keyOf(about), [...(found.get(keyOf(about)) ?? []), words]);
    }
    return found;
  }, [problems, content]);

  // The scale stays while the same things are on the map, or a gNB that somebody moves would move all others.
  const scaleFor = useRef<{ names: string; scale: ReturnType<typeof scaleOf> }>(undefined);
  const names = elements.filter(isGnb).map(keyOf).join();
  if (scaleFor.current?.names !== names) scaleFor.current = { names, scale: scaleOf(elements) };
  const scale = isMap ? scaleFor.current.scale : undefined;

  /** What is dragged now, and where it is. */
  const drag = useSignal<{ key: string; at: Place } | undefined>(undefined);
  const board = useMemo(() => boardOf(elements, core, scale, moved.value), [elements, core, scale, moved.value]);
  const dragged = drag.value;
  const marks = dragged
    ? board.marks.map((mark) => (mark.key === dragged.key ? { ...mark, x: dragged.at[0], y: dragged.at[1] } : mark))
    : board.marks;
  const { box, size } = useSheet();
  const { view, zoom, pan, hold, showAll } = useView(box, size.value, fit([...marks, ...HOME], marks, size.value));
  const toPlace = (x: number, y: number): Place | undefined => {
    const edge = box.current?.getBoundingClientRect();
    if (!edge || x < edge.left || x > edge.right || y < edge.top || y > edge.bottom) return undefined;
    return [(x - edge.left - view.x) / view.zoom, (y - edge.top - view.y) / view.zoom];
  };
  /** The nearest place that people can see. Whatever is dropped elsewhere would be lost for them. */
  const inSight = ([x, y]: Place): Place => {
    const [left, top] = [-view.x / view.zoom, -view.y / view.zoom];
    const near = (at: number, from: number, long: number) =>
      Math.min(Math.max(at, from + EDGE), Math.max(from + long / view.zoom - EDGE, from + EDGE));
    return [near(x, left, size.value.width), near(y, top, size.value.height)];
  };
  const elementOf = (key: string | undefined) => elements.find((element) => keyOf(element) === key);

  const put = (key: string, at: Place) => {
    const element = elementOf(key);
    const [byX, byY] = element ? wayOf(board, { key, at }) : at;
    if (element?.position && scale && (element.ground || Math.hypot(byX, byY) < CLOSE)) {
      // Its mark can be beside its place, so only how far it went counts. But what somebody takes further is where it is
      // dropped.
      const [x, y] = placeAt(scale, element.position);
      const to = positionAt(scale, [x + byX, y + byY], reachOf(element));
      apply((now) => move(now, element.name, to));
      return;
    }
    const gnb = element && !scale && usesGnb(element) ? gnbAt(board, at) : undefined;
    if (element && gnb !== undefined) apply((now) => connect(now, element.name, gnb));
    else if (element && scale && isPlaced(element))
      apply((now) => move(now, element.name, positionAt(scale, at, reachOf(element))));
    else moved.value = new Map(moved.value).set(key, at);
  };

  const add = (kind: Kind, at?: Place) => {
    let name = "";
    const gnbs = elements.filter(isGnb).map((element) => element.name);
    // On a map, phones have a place and use the gNB that they hear best.
    const isOnMap = scale !== undefined && kind !== "upfs";
    const onto = at && usesGnb({ kind }) && !isOnMap ? gnbAt(board, at) : undefined;
    const near = selected.value?.startsWith("gnbs ") ? elementOf(selected.value)?.name : undefined;
    const gnb = onto ?? (at ? nearestGnb(board.marks, at) : near) ?? gnbs.at(-1);
    const spot = at ?? (kind === "gnbs" ? besideAll(board.marks) : beside(board, gnb));
    const position = scale && positionAt(scale, spot, reachOf({ kind }));
    const isDone = apply((now) => {
      const made =
        kind === "gnbs"
          ? addGnb(now, position)
          : kind === "upfs"
            ? addUpf(now)
            : kind === "groups"
              ? addGroup(now, position ? gnbs : [gnb as string], SOME, position)
              : position
                ? addPlaced(now, gnbs, position)
                : addPhone(now, gnb as string);
      name = made.name;
      return made.text;
    });
    if (!isDone) return;
    const key = keyOf({ kind, name });
    if (at && !onto && !isOnMap) moved.value = new Map(moved.value).set(key, at);
    selected.value = key;
  };

  const hand = useRef(new Hand());
  useLayoutEffect(() => {
    const lift = (event: PointerEvent) => {
      hand.current.up(event.pointerId);
      const now = drag.peek();
      drag.value = undefined;
      if (now && event.type === "pointerup") latest.current(now.key, now.at);
    };
    addEventListener("pointerup", lift);
    addEventListener("pointercancel", lift);
    return () => {
      removeEventListener("pointerup", lift);
      removeEventListener("pointercancel", lift);
    };
  }, []);
  // On a narrow page, the start page was scrolled to the button that opens this.
  useLayoutEffect(() => scrollTo(0, 0), []);
  const latest = useRef(put);
  latest.current = put;

  const onPointerMove = (event: PointerEvent & { currentTarget: SVGSVGElement }) => {
    if (event.buttons === 0) hand.current.up(event.pointerId);
    const gesture = hand.current.move(event.pointerId, { x: event.clientX, y: event.clientY }, false);
    if (!gesture) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    const { x, y } = gesture;
    if (gesture.is === "pinch") {
      const { left, top } = event.currentTarget.getBoundingClientRect();
      pan(x, y);
      zoom(gesture.by, gesture.middle.x - left, gesture.middle.y - top);
    } else if (gesture.key === undefined) pan(x, y);
    else {
      const mark = marks.find(({ key }) => key === gesture.key);
      hold();
      if (mark) drag.value = { key: mark.key, at: inSight([mark.x + x / view.zoom, mark.y + y / view.zoom]) };
    }
  };
  const select = (key: string | undefined) => {
    // The click at the end of a movement is none.
    if (hand.current.isMoving) hand.current.isMoving = false;
    else selected.value = selected.value === key ? undefined : key;
  };
  const onKeyDown = (event: KeyboardEvent) => {
    const key = (event.target as Element).closest<SVGElement>("[data-mark]")?.dataset.mark;
    if (event.key === "Escape") selected.value = undefined;
    else if (key !== undefined && (event.key === "Enter" || event.key === " ")) {
      hand.current.isMoving = false;
      select(key);
    } else {
      const way = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[event.key];
      if (!way || !event.shiftKey) return;
      const [x, y] = way as [number, number];
      const mark = marks.find((one) => one.key === key);
      if (mark) {
        hold();
        // Next to a gNB, a phone would be connected and stay where it was. The card does that with the keys.
        const at: Place = [mark.x + x * 20, mark.y + y * 20];
        const element = elementOf(mark.key);
        if (element && !isGnb(element) && !(scale && isPlaced(element)))
          moved.value = new Map(moved.value).set(mark.key, at);
        else put(mark.key, at);
      } else pan(-x * 40, -y * 40);
    }
    event.preventDefault();
    event.stopPropagation();
  };

  const showLine = (line: number) => {
    const lines = text.split("\n");
    const from = lines.slice(0, line - 1).join("\n").length + (line > 1 ? 1 : 0);
    area.current?.focus();
    area.current?.setSelectionRange(from, from + (lines[line - 1]?.length ?? 0));
  };

  const held = dragged && elementOf(dragged.key);
  const target = dragged && held && !scale && usesGnb(held) ? gnbAt(board, dragged.at) : undefined;
  const chosen = elementOf(selected.value);
  const words = wordsAt(view.zoom);
  const isTooMuch = isLarge || elements.length + core.servers.length > MOST;
  return (
    <main class="build">
      <div class="parts">
        <fieldset>
          <legend class="unseen">Add something. Drag it to its place, or press it</legend>
          {PARTS.map((part) => (
            <PartButton
              key={part.kind}
              {...part}
              isDisabled={isLarge || (usesGnb(part) && !elements.some(isGnb))}
              onAdd={(x, y) => {
                const at = x === undefined || y === undefined ? undefined : toPlace(x, y);
                if (x === undefined || at) add(part.kind, at);
              }}
            />
          ))}
        </fieldset>
        <button
          type="button"
          aria-label="Undo"
          title="Undo (Ctrl+Z)"
          disabled={history.at === 0}
          onClick={() => go(undone)}
        >
          <Sign d="M6 3 2.5 6.5 6 10M3 6.5H9.5A3.5 3.5 0 0 1 9.5 13.5H6" />
        </button>
        <button
          type="button"
          aria-label="Redo"
          title="Redo (Ctrl+Y)"
          disabled={history.at === history.texts.length - 1}
          onClick={() => go(redone)}
        >
          <Sign d="M10 3 13.5 6.5 10 10M13 6.5H6.5A3.5 3.5 0 0 0 6.5 13.5H10" />
        </button>
        <span class="gap" />
        {!isLarge && (
          <Field
            label="Ends at"
            title="The run ends then, such as 30s or 2min"
            value={end}
            onDone={(typed) => apply((now) => endAt(now, typed))}
          />
        )}
        <button
          type="button"
          onClick={() => {
            saveFile(new Blob([dressed(text, dress)], { type: "application/yaml" }), fileName(name));
            savedDraft();
          }}
        >
          Save the file
        </button>
        <button type="button" class="main" onClick={() => void runDraft()}>
          <Sign d="M4 2.5 13 8 4 13.5Z" isFull /> Run it
        </button>
      </div>
      <div class="canvas">
        {/* biome-ignore lint/a11y/useSemanticElements: There are no HTML elements for groups in SVG. */}
        <svg
          ref={box}
          class="sheet"
          style={{ "--words": `${words}px` }}
          tabindex={0}
          role="group"
          aria-label="The network. Shift and the arrow keys move the view, or the mark that has the focus."
          onPointerDown={(event) => {
            if (event.button !== 0) return;
            const key = (event.target as Element).closest<SVGElement>("[data-mark]")?.dataset.mark;
            hand.current.down(event.pointerId, { x: event.clientX, y: event.clientY }, event.isPrimary, key);
          }}
          onPointerMove={onPointerMove}
          onClick={(event) => {
            if (!(event.target as Element).closest("[data-mark]")) select(undefined);
          }}
          onKeyDown={onKeyDown}
        >
          <g transform={`translate(${view.x} ${view.y}) scale(${view.zoom})`}>
            {!isTooMuch &&
              board.grounds.map(({ key, is, places }) => {
                if (dragged?.key === key && !elementOf(key)?.ground) return null;
                const [x, y] = dragged?.key === key ? wayOf(board, dragged) : [0, 0];
                const [[ax, ay], [bx, by]] = [places[0] as Place, places.at(-1) as Place];
                const around =
                  is === "area"
                    ? [
                        [ax, ay],
                        [bx, ay],
                        [bx, by],
                        [ax, by],
                        [ax, ay],
                      ]
                    : places;
                return (
                  <polyline
                    key={key}
                    class={key === (dragged?.key ?? selected.value) ? "ground on" : "ground"}
                    transform={`translate(${x} ${y})`}
                    points={around.map((one) => one.join()).join(" ")}
                  />
                );
              })}
            {!isTooMuch &&
              board.links.map((link) => (
                <Wire
                  key={link.key}
                  link={link}
                  from={marks[link.a] as Mark}
                  to={marks[link.b] as Mark}
                  isLive={false}
                  isLit={false}
                />
              ))}
            {!isTooMuch &&
              marks.map((mark) => (
                <MarkOf
                  key={mark.key}
                  mark={mark}
                  status={byElement.has(mark.key) ? { is: "bad", words: "✕ Not right yet" } : { is: "", words: "" }}
                  isSelected={mark.key === selected.value || (mark.role === "gnb" && mark.name === target)}
                  isLive={false}
                  isLit={false}
                  isFar={view.zoom < 0.6}
                  onSelect={() => select(elementOf(mark.key) ? mark.key : undefined)}
                />
              ))}
          </g>
        </svg>
        {!elements.some(({ kind }) => kind !== "upfs") && !isLarge && (
          <p class="hint">Drag a gNB here, or press “gNB” above.</p>
        )}
        {isTooMuch && <p class="hint">Too many parts to draw. Change them in the file.</p>}
        <Tools zoom={zoom}>
          <button
            type="button"
            aria-label="Tidy up"
            title="Tidy up: show everything, at its first place"
            onClick={() => {
              moved.value = new Map();
              scaleFor.current = undefined;
              showAll();
            }}
          >
            <Sign d="M2 6V2H6M10 2H14V6M14 10V14H10M6 14H2V10" />
          </button>
        </Tools>
        {isMap && (
          <p class="left">
            Phones with a place on this map use the gNB that they hear best, which is not always the nearest. A line
            goes from those without a place to the gNB that the file names for them.
          </p>
        )}
        {chosen && (
          <ElementCard
            key={selected.value}
            element={chosen}
            steps={steps.filter(({ who }) => who === chosen.name)}
            gnbs={elements.filter(isGnb).map((element) => element.name)}
            isMap={isMap}
            problems={byElement.get(keyOf(chosen)) ?? []}
            onChange={apply}
            onRename={(next) => {
              const place = moved.value.get(keyOf(chosen));
              const key = keyOf({ kind: chosen.kind, name: next });
              if (place) moved.value = new Map(moved.value).set(key, place);
              selected.value = key;
            }}
            onClose={() => {
              const { value } = selected;
              selected.value = undefined;
              box.current?.querySelector<SVGElement>(`[data-mark="${CSS.escape(value ?? "")}"]`)?.focus();
            }}
          />
        )}
      </div>
      <section class="file" aria-label="The scenario">
        <div class="says" role="status">
          {refusal.value ? (
            <p class="bad">✕ {refusal.value}</p>
          ) : problems === undefined ? (
            <p class="soft">
              {isChecked ? "The core checks it…" : "This is so large that the core only checks it when you run it."}
            </p>
          ) : problems.length === 0 ? (
            <p class="ok">✓ The core can run this</p>
          ) : (
            <Problems all={problems} content={content} onLine={showLine} onSelect={(key) => (selected.value = key)} />
          )}
        </div>
        <label>
          <span>
            The scenario, in{" "}
            <a target="_blank" href="https://github.com/aruizrab/rusty-core/blob/main/docs/scenarios.md" rel="noopener">
              this format
            </a>
          </span>
          <textarea
            ref={area}
            spellcheck={false}
            autocapitalize="off"
            autocorrect="off"
            wrap="off"
            value={text}
            onInput={({ currentTarget }) => {
              refusal.value = undefined;
              // All that is typed in one go is one step back.
              const now = performance.now();
              const { before, last } = typing.current ?? { before: history, last: now };
              typing.current = { before: now - last < PAUSE ? before : history, last: now };
              set(changed(typing.current.before, currentTarget.value));
            }}
            onBeforeInput={(event) => {
              // The browser also has a menu for this, and it comes here from an empty field.
              if (!event.inputType.startsWith("history")) return;
              event.preventDefault();
              go(event.inputType === "historyRedo" ? redone : undone);
            }}
            onBlur={() => {
              typing.current = undefined;
            }}
          />
        </label>
      </section>
    </main>
  );
}

const isGnb = (element: Piece | undefined) => element?.kind === "gnbs";

/** Phones and groups are dropped on the gNB that they use. */
const usesGnb = ({ kind }: Pick<Piece, "kind">) => kind === "phones" || kind === "groups";
const fileName = (name: string) => (/\.ya?ml$/.test(name) ? name : `${name}.yaml`);

/** Where a text that was changed goes on as before. */
function endOfChange(before: string, after: string): number {
  let same = 0;
  const most = Math.min(before.length, after.length);
  while (same < most && before.at(-1 - same) === after.at(-1 - same)) same++;
  return after.length - same;
}

/** What can have a place on a map. */
const isPlaced = ({ kind }: Piece) => kind !== "upfs";

/** How far a mark is from where it was. */
function wayOf({ marks }: Board, { key, at }: { key: string; at: Place }): Place {
  const mark = marks.find((one) => one.key === key) as Mark;
  return [at[0] - mark.x, at[1] - mark.y];
}

function nearestGnb(marks: readonly Mark[], [x, y]: Place): string | undefined {
  const far = (mark: Mark) => Math.hypot(mark.x - x, mark.y - y);
  return marks.filter(({ role }) => role === "gnb").sort((a, b) => far(a) - far(b))[0]?.name;
}

/** Where another gNB stands without covering one. */
function besideAll(marks: readonly Mark[]): Place {
  const gnbs = marks.filter(({ role }) => role === "gnb");
  const lowest = gnbs.sort((a, b) => b.y - a.y)[0];
  return lowest ? [lowest.x, lowest.y + 110] : [60, 215];
}

/** A free place next to a gNB, if there is one, to the left first. */
function beside({ marks }: Board, gnb: string | undefined): Place {
  const mark = marks.find(({ role, name }) => role === "gnb" && name === gnb);
  const [x, y] = mark ? [mark.x, mark.y] : [60, 215];
  for (const far of [110, 200, 290]) {
    for (const turn of [4, 3, 5, 2, 6, 1, 7, 0]) {
      const at: Place = [x + far * Math.cos((turn * Math.PI) / 4), y + far * Math.sin((turn * Math.PI) / 4)];
      if (marks.every(({ x, y }) => !isClose([x, y], at))) return at;
    }
  }
  return [x - 110, y];
}

/** What the core says about the text, once it had time to look. */
function useProblems(text: string, isChecked: boolean): Problem[] | undefined {
  const found = useSignal<{ text: string; problems: Problem[] } | undefined>(undefined);
  const checker = useMemo(() => new Checker(browserCore), []);
  useEffect(() => () => checker.close(), [checker]);
  useEffect(() => {
    if (!isChecked) return;
    let isOld = false;
    const timer = setTimeout(async () => {
      const message = await checker.check(text).catch((error: Error) => error.message);
      if (!isOld) found.value = { text, problems: message === undefined ? [] : problemsIn(message) };
    }, 300);
    return () => {
      isOld = true;
      clearTimeout(timer);
    };
  }, [text, isChecked, checker, found]);
  if (found.value?.text === text) return found.value.problems;
  return refused.value?.text === text ? problemsIn(refused.value.message) : undefined;
}

function Problems(props: {
  all: readonly Problem[];
  content: Content | undefined;
  onLine: (line: number) => void;
  onSelect: (key: string) => void;
}) {
  const { all, content, onLine, onSelect } = props;
  return (
    <ul>
      {all.map(({ words, line }) => {
        const about = line === undefined ? undefined : content?.pieceAt(line);
        return (
          <li key={`${line} ${words}`}>
            <span class="bad">✕</span> {about && <b>{about.name}: </b>}
            {words}{" "}
            {line !== undefined && (
              <button
                type="button"
                class="link"
                onClick={() => {
                  if (about) onSelect(keyOf(about));
                  onLine(line);
                }}
              >
                Line {line}
              </button>
            )}
          </li>
        );
      })}
    </ul>
  );
}

/** Dragged onto the canvas, it adds something there. Pressed, it adds that at a free place. */
function PartButton(props: {
  kind: Kind;
  name: string;
  words: string;
  isDisabled: boolean;
  onAdd: (x?: number, y?: number) => void;
}) {
  const { kind, name, words, isDisabled, onAdd } = props;
  const from = useRef<Place | undefined>(undefined);
  const at = useSignal<Place | undefined>(undefined);
  const wasDragged = useRef(false);
  const shape = {
    gnbs: <path d="M0-9 9 0 0 9-9 0Z" />,
    phones: <circle r="7.5" />,
    groups: (
      <>
        <circle cx="3" cy="-3" r="6" />
        <circle cx="-2" cy="2" r="6" />
      </>
    ),
    upfs: <path d="M0-9.5 8.2-4.7V4.7L0 9.5-8.2 4.7V-4.7Z" />,
  }[kind];
  const drawing = (
    <svg class="shape" viewBox="-11 -11 22 22" width="22" height="22" aria-hidden="true">
      {shape}
    </svg>
  );
  return (
    <button
      type="button"
      class="part"
      title={isDisabled ? "Add a gNB first" : `${words}. Drag it to its place, or press this`}
      disabled={isDisabled}
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        event.currentTarget.setPointerCapture(event.pointerId);
        from.current = [event.clientX, event.clientY];
        wasDragged.current = false;
      }}
      onPointerMove={(event) => {
        if (!from.current) return;
        const [x, y] = from.current;
        if (!at.value && Math.hypot(event.clientX - x, event.clientY - y) < 6) return;
        at.value = [event.clientX, event.clientY];
      }}
      onPointerUp={() => {
        const place = at.value;
        from.current = undefined;
        at.value = undefined;
        wasDragged.current = place !== undefined;
        if (place) onAdd(...place);
      }}
      onPointerCancel={() => {
        from.current = undefined;
        at.value = undefined;
      }}
      onClick={() => {
        // The click at the end of a movement is none.
        if (wasDragged.current) wasDragged.current = false;
        else onAdd();
      }}
    >
      {drawing} {name}
      {at.value && (
        <span class="ghost" style={{ left: `${at.value[0]}px`, top: `${at.value[1]}px` }}>
          {drawing}
        </span>
      )}
    </button>
  );
}
