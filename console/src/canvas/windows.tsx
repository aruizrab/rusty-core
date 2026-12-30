import { type Signal, useSignal } from "@preact/signals";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { type Line, lineBetween, type Wish } from "../core/faults.ts";
import { type Capture, canCapture, endsOfMessage, type Messages, messagesOf } from "../run/capture.ts";
import { messageOf } from "../run/load.ts";
import { NONE, type Run } from "../run/run.ts";
import { groupOf, neverArrived } from "../run/view.ts";
import { count, nameOf, seconds, sentence } from "../text.ts";
import { type Between, countUntil, endsNow, inside, messagesBetween, type Open, sharesWith } from "./between.ts";
import { Break } from "./break.tsx";
import type { Mark } from "./network.ts";
import { saveFile } from "./save.ts";
import { Sign } from "./sign.tsx";
import { lineHeight } from "./touch.ts";

/** Browsers stop at about 17 million pixels. */
const MOST = 500_000;

interface Shared {
  run: Run;
  /** The last row that has happened. */
  seen: number;
  /** The row that the playback is at. Others that happened at the same moment can come after it. */
  current: number;
  /** The phone that is followed. */
  phone: number | undefined;
  /** What is on the canvas now. */
  marks: Mark[];
  /** The size of the canvas. */
  room: { width: number; height: number };
  onChoose: (row: number) => void;
  onSave: (messages: Messages) => Promise<Capture>;
  onBreak: ((line: Line, wish: Wish) => void) | undefined;
}

/** The messages of lines on the canvas, each in a window. */
export function Windows({
  open,
  onClosed,
  ...shared
}: Shared & { open: Signal<Open[]>; onClosed: (window: Open) => void }) {
  const inFront = open.value.at(-1)?.key;
  // Moving one in the page would take the focus and the pointer from it, so only their depth changes.
  const inOrder = [...open.value].sort((a, b) => (a.key < b.key ? -1 : 1));
  const raise = (window: Open) => {
    if (window.key !== inFront) open.value = [...open.value.filter(({ key }) => key !== window.key), window];
  };
  return (
    <>
      {inOrder.map((window) => (
        <MessageWindow
          key={window.key}
          window={window}
          depth={open.value.indexOf(window)}
          isInFront={window.key === inFront}
          onRaise={() => raise(window)}
          onMove={(x, y) => {
            open.value = open.value.map((other) => (other.key === window.key ? { ...other, x, y } : other));
          }}
          onClose={() => {
            open.value = open.value.filter(({ key }) => key !== window.key);
            onClosed(window);
          }}
          {...shared}
        />
      ))}
    </>
  );
}

function MessageWindow(
  props: Shared & {
    window: Open;
    depth: number;
    isInFront: boolean;
    onRaise: () => void;
    onMove: (x: number, y: number) => void;
    onClose: () => void;
  },
) {
  const {
    run,
    seen,
    current,
    phone,
    marks,
    room,
    window,
    depth,
    isInFront,
    onRaise,
    onMove,
    onClose,
    onChoose,
    onSave,
    onBreak,
  } = props;
  const isOnly = useSignal(true);
  const last = useRef<Between>(window);
  last.current = endsNow(last.current, marks);
  const ends = last.current;
  const isBreaking = useSignal(false);
  const all = useMemo(() => messagesBetween(run, ends), [run, ends]);
  const line = useMemo(
    () => (onBreak && all[0] !== undefined ? lineBetween(run, ends.a, ends.b, all[0]) : undefined),
    [run, all, ends, onBreak],
  );
  const ofPhone = useMemo(() => all.filter((row) => run.phone[row] === phone), [run, all, phone]);
  // It does not depend on what there is, because more can come and must not change the rule of an open window.
  const hasChoice = phone !== undefined && sharesWith(run, ends, phone);
  const rows = hasChoice && isOnly.value ? ofPhone : all;

  /** The message that was chosen here, and how far the list went then. It stays that long, to go on in it. */
  const picked = useSignal<{ row: number; until: number } | undefined>(undefined);
  const until = picked.value?.row === current ? Math.max(picked.value.until, seen) : seen;
  const shown = countUntil(rows, until);
  const choose = (row: number) => {
    picked.value = { row, until };
    onChoose(row);
  };

  const element = useRef<HTMLElement>(null);
  useEffect(() => {
    if (!isInFront || element.current?.contains(document.activeElement)) return;
    element.current?.querySelector<HTMLElement>("[role=listbox]")?.focus({ preventScroll: true });
  }, [isInFront]);

  // All of it stays on the canvas, also when its corner is dragged.
  const size = useSignal({ width: 0, height: 0 });
  useLayoutEffect(() => {
    const own = element.current;
    if (!own) return;
    const observer = new ResizeObserver(() => {
      size.value = { width: own.offsetWidth, height: own.offsetHeight };
    });
    observer.observe(own);
    return () => observer.disconnect();
  }, [size]);
  const place = (left: number, top: number) =>
    [inside(left, room.width, size.value.width), inside(top, room.height, size.value.height)] as const;
  const [x, y] = place(window.x, window.y);
  const grip = useRef<{ x: number; y: number } | undefined>(undefined);
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    onClose();
  };
  const moveByKey = (event: KeyboardEvent) => {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    const way = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[event.key];
    if (!way) return;
    event.preventDefault();
    event.stopPropagation();
    const [right, down] = [(way[0] as number) * 20, (way[1] as number) * 20];
    const own = element.current;
    if (!event.shiftKey || !own) return onMove(...place(x + right, y + down));
    // As when its corner is dragged. On a phone, its size is fixed.
    if (getComputedStyle(own).resize === "none") return;
    own.style.width = `${own.offsetWidth + right}px`;
    own.style.height = `${own.offsetHeight + down}px`;
  };
  const title = window.names.join(" – ");
  return (
    <section
      ref={element}
      class="window"
      aria-label={`Messages between ${window.names.join(" and ")}`}
      style={{ "--left": `${x}px`, "--top": `${y}px`, zIndex: depth + 1 }}
      onKeyDown={onKeyDown}
      onPointerDown={onRaise}
      onFocusIn={onRaise}
    >
      <header
        onPointerDown={(event) => {
          if (event.button !== 0 || (event.target as Element).closest(".acts")) return;
          grip.current = { x: event.clientX - x, y: event.clientY - y };
          event.currentTarget.setPointerCapture(event.pointerId);
        }}
        onPointerMove={(event) => {
          if (!grip.current || event.buttons === 0) return;
          onMove(...place(event.clientX - grip.current.x, event.clientY - grip.current.y));
        }}
        onLostPointerCapture={() => {
          grip.current = undefined;
        }}
      >
        <button
          type="button"
          class="title"
          title="Drag it, or use the arrow keys. With Shift, they change the size of the window."
          onKeyDown={moveByKey}
        >
          <b>{title}</b>
        </button>
        <span class="acts">
          <Save run={run} rows={rows.subarray(0, shown)} name={window.names.join("-")} onSave={onSave} />
          <button type="button" aria-label="Close" onClick={onClose}>
            ✕
          </button>
        </span>
      </header>
      <List
        run={run}
        rows={rows}
        shown={shown}
        seen={seen}
        current={current}
        title={title}
        of={hasChoice && isOnly.value ? run.nodes[phone] : undefined}
        onChoose={choose}
      />
      {line && isBreaking.value && (
        <Break
          line={line}
          onBreak={(wish) => {
            isBreaking.value = false;
            onBreak?.(line, wish);
          }}
        />
      )}
      <footer>
        <span>
          {shown === rows.length
            ? count(shown, "message")
            : `${shown.toLocaleString("en")} of ${count(rows.length, "message")}`}
        </span>
        {hasChoice && (
          <label>
            <input
              type="checkbox"
              checked={isOnly.value}
              onChange={({ currentTarget }) => {
                isOnly.value = currentTarget.checked;
              }}
            />
            Only {run.nodes[phone as number]}
          </label>
        )}
        {line && (
          <button
            type="button"
            aria-expanded={isBreaking.value}
            title="Let messages here go wrong"
            onClick={() => {
              isBreaking.value = !isBreaking.value;
            }}
          >
            Break it
          </button>
        )}
      </footer>
    </section>
  );
}

function List(props: {
  run: Run;
  rows: Int32Array;
  /** How many of the rows the list has. */
  shown: number;
  seen: number;
  current: number;
  title: string;
  /** The phone of which it has the messages, if others can have some too. */
  of?: string | undefined;
  onChoose: (row: number) => void;
}) {
  const { run, rows, shown, seen, current, title, of, onChoose } = props;
  const [lineHigh] = useState(() => lineHeight(28));
  const box = useRef<HTMLDivElement>(null);
  const top = useSignal(0);
  const high = useSignal(200);
  // The last ones of a very long list, because they are what happens now.
  const skipped = Math.max(shown - MOST, 0);
  const lines = shown - skipped;
  const at = countUntil(rows, current) - 1;
  const isNow = rows[at] === current;
  const now = isNow ? at : countUntil(rows, seen) - 1;
  useLayoutEffect(() => {
    const element = box.current;
    if (!element) return;
    const observer = new ResizeObserver(() => {
      high.value = element.clientHeight;
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [high]);
  /** If the list goes on with the playback. Whoever scrolls away from there wants to read. */
  const follows = useRef(true);
  /** Where the list was scrolled to by itself. */
  const scrolled = useRef(0);
  const place = Math.max(now - skipped, 0) * lineHigh;
  // The last message that has happened stays in sight.
  useLayoutEffect(() => {
    const element = box.current;
    if (!element || !follows.current) return;
    if (place < element.scrollTop) element.scrollTop = place;
    else if (place + lineHigh > element.scrollTop + element.clientHeight)
      element.scrollTop = place + lineHigh - element.clientHeight;
    scrolled.current = element.scrollTop;
    top.value = element.scrollTop;
  }, [now, rows, skipped, high.value]);
  const first = Math.max(Math.floor(top.value / lineHigh) - 3, 0);
  const last = Math.min(Math.ceil((top.value + high.value) / lineHigh) + 3, lines);
  const id = `messages ${title}`.replace(/\s/g, "-");
  const onKeyDown = (event: KeyboardEvent) => {
    const page = Math.max(Math.floor(high.value / lineHigh) - 1, 1);
    const by = {
      ArrowUp: isNow ? -1 : 0,
      ArrowDown: 1,
      PageUp: -page,
      PageDown: page,
      Home: -rows.length,
      End: rows.length,
    }[event.key];
    if (by === undefined || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    event.preventDefault();
    event.stopPropagation();
    const row = rows[Math.min(Math.max(now + by, 0), shown - 1)];
    follows.current = true;
    if (row !== undefined) onChoose(row);
  };
  return (
    <div
      ref={box}
      class="rows"
      style={{ "--line-high": `${lineHigh}px` }}
      role="listbox"
      tabIndex={0}
      aria-label={`Messages, ${title}`}
      aria-activedescendant={isNow ? `${id}-${now}` : undefined}
      onKeyDown={onKeyDown}
      onScroll={({ currentTarget }) => {
        const { scrollTop, clientHeight } = currentTarget;
        top.value = scrollTop;
        if (scrollTop === scrolled.current) return;
        scrolled.current = scrollTop;
        follows.current = place + lineHigh > scrollTop && place < scrollTop + clientHeight;
      }}
    >
      {lines === 0 && <p>None{of && ` of ${of}`} until now.</p>}
      <div style={{ height: `${lines * lineHigh}px` }}>
        <div style={{ transform: `translateY(${first * lineHigh}px)` }}>
          {Array.from({ length: Math.max(last - first, 0) }, (_, nth) => {
            const line = skipped + first + nth;
            const row = rows[line] as number;
            const [from, to] = endsOfMessage(run, row);
            return (
              // biome-ignore lint/a11y/useKeyWithClickEvents: The list has the focus and takes the keys.
              <div
                key={line}
                id={`${id}-${line}`}
                class={row > seen ? "row later" : "row"}
                role="option"
                tabIndex={-1}
                aria-selected={row === current}
                aria-posinset={line + 1}
                aria-setsize={shown}
                data-group={groupOf(run.interfaces[run.interface[row] as number])}
                title={sentence(run, row)}
                onClick={() => onChoose(row)}
              >
                <span class="mono">{seconds(run.time[row] as number)}</span>
                <span class="what">{nameOf(run, row)}</span>
                {neverArrived(run, row) && <span class="bad">✕ lost</span>}
                <span class="who">
                  {run.nodes[from]} → {to === NONE ? "nobody" : run.nodes[to]}
                </span>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

function Save(props: { run: Run; rows: Int32Array; name: string; onSave: Shared["onSave"] }) {
  const { run, rows, name, onSave } = props;
  const says = useSignal<string | undefined>(undefined);
  const isBusy = useSignal(false);
  const interfaces = useMemo(() => run.interfaces.map(canCapture), [run]);
  // Between functions of the core there are no octets.
  const hasSome = useMemo(
    () => rows.some((row) => interfaces[run.interface[row] as number]),
    [rows.length, run, interfaces],
  );
  if (!hasSome) return null;
  const save = async () => {
    isBusy.value = true;
    says.value = undefined;
    try {
      const { file, messages } = await onSave(messagesOf(run, rows));
      if (messages === 0) {
        says.value = "The run has no bytes of these";
        return;
      }
      saveFile(file, `${name}.pcapng`);
      if (messages < rows.length) says.value = `Saved ${messages.toLocaleString("en")}. The others have no bytes.`;
    } catch (error) {
      says.value = messageOf(error);
    } finally {
      isBusy.value = false;
    }
  };
  return (
    <>
      <button
        type="button"
        title="Save these messages as a capture file for Wireshark"
        aria-label="Save for Wireshark"
        disabled={isBusy.value}
        onClick={save}
      >
        <Sign d="M8 2V10M4.5 7 8 10.5 11.5 7M2.5 13.5H13.5" />
      </button>
      <span class="says" role="status">
        {says.value}
      </span>
    </>
  );
}
