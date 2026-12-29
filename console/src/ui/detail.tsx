import { useSignal } from "@preact/signals";
import type { ComponentChildren } from "preact";
import { useEffect, useLayoutEffect, useMemo, useRef } from "preact/hooks";
import { PROCEDURES } from "../run/derive.ts";
import { indent } from "../run/json.ts";
import { messageOf } from "../run/load.ts";
import { betterAt } from "../run/radio.ts";
import { kindNumber as kinds, NONE, OUTSIDE, type Run } from "../run/run.ts";
import type { Content } from "../run/source.ts";
import { causesOf, effectsOf, groupOf, lostBefore, neverArrived, withoutArrival, withRepeats } from "../run/view.ts";
import { choose, current, follow, openReader, phone, play, trail } from "../state.ts";
import { count, decibels, duration, nameOf, seconds, sentence } from "../text.ts";

/** More text than this only makes the page slow. */
const MOST_TEXT = 100_000;
const MOST_OCTETS = 4096;
/** No message or data of a real run is as long, and to write much more in hexadecimal would freeze the page. */
const MOST_COPIED = 1_000_000;

export function Detail({ run }: { run: Run }) {
  const row = current.value;
  if (play.value?.isPlaying.value) {
    return (
      <aside class="detail empty" aria-label="Chosen event">
        <p>Pause at any moment to see why something happened, what it led to and what it holds.</p>
      </aside>
    );
  }
  if (row === undefined) {
    return (
      <aside class="detail empty" aria-label="Chosen event">
        <p>Choose a line, or play the run, to see why it happened, what it led to and what it holds.</p>
        <p class="soft">With the list in focus, the arrow keys go from one to the next.</p>
      </aside>
    );
  }
  return (
    <aside class="detail" aria-label="Chosen event">
      <header>
        {trail.value.length > 1 && (
          <button
            type="button"
            onClick={() => {
              trail.value = trail.value.slice(0, -1);
            }}
          >
            ← Back
          </button>
        )}
        <span class="number">Event {(run.id[row] as number).toLocaleString("en", { useGrouping: false })}</span>
        <button
          type="button"
          class="close"
          aria-label="Close"
          onClick={() => {
            trail.value = [];
            document.querySelector<HTMLElement>("[role=listbox]")?.focus();
          }}
        >
          ✕
        </button>
      </header>
      {/* A new event starts with its own folds and at its top. */}
      <Event key={row} run={run} row={row} />
    </aside>
  );
}

function Event({ run, row }: { run: Run; row: number }) {
  const about = run.phone[row] as number;
  const procedure = PROCEDURES[run.procedure[row] as number];
  const on = run.interfaces[run.interface[row] as number];
  const label = run.label[row] as number;
  const arrival = run.kind[row] === kinds.sent ? (run.message[row] as number) : NONE;
  const title = useRef<HTMLHeadingElement>(null);
  const better = useMemo(() => reasonOf(run, row), [run, row]);
  // What opened this event is not in the page any more if it was a step or the last "Back". Tab goes on from here.
  useLayoutEffect(() => {
    if (document.activeElement === document.body) title.current?.focus({ preventScroll: true });
    // In a small window it can be below what is in sight.
    title.current?.closest("aside")?.scrollIntoView({ block: "nearest" });
  }, []);
  return (
    <div class="inside">
      <h2 ref={title} tabIndex={-1}>
        {sentence(run, row)}
      </h2>
      {better && <p>{better}</p>}
      <dl>
        <dt>Time</dt>
        <dd class="mono">{seconds(run.time[row] as number, 9)} s</dd>
        {on && (
          <>
            <dt>Interface</dt>
            <dd>{on}</dd>
          </>
        )}
        {arrival >= 0 && run.time[arrival] !== run.time[row] && (
          <>
            <dt>Arrives</dt>
            <dd>{duration((run.time[arrival] as number) - (run.time[row] as number))} later</dd>
          </>
        )}
        {neverArrived(run, row) && (
          <>
            <dt>Arrives</dt>
            <dd class="bad">Never, in this recording</dd>
          </>
        )}
        {arrival === OUTSIDE && (
          <>
            <dt>Arrives</dt>
            <dd>Not in the part that is open</dd>
          </>
        )}
        {procedure && (
          <>
            <dt>Procedure</dt>
            <dd>{procedure}</dd>
          </>
        )}
        {about !== NONE && (
          <>
            <dt>Phone</dt>
            <dd>
              {run.nodes[about]}
              {phone.value !== undefined && phone.value !== about && (
                <button type="button" class="link" onClick={() => follow(about)}>
                  Follow it
                </button>
              )}
            </dd>
          </>
        )}
        {label >= 0 && (
          <>
            <dt>Comes from</dt>
            <dd>
              <Step run={run} row={label} />
            </dd>
          </>
        )}
      </dl>
      <Causes run={run} row={row} />
      <Effects run={run} row={row} />
      <Contents run={run} row={row} />
    </div>
  );
}

/** Why a phone wants another gNB, in words. */
function reasonOf(run: Run, row: number): string | undefined {
  const better = betterAt(run, row);
  if (!better) return undefined;
  const [from, to] = [run.nodes[better.from], run.nodes[better.to]];
  const { before, after } = better;
  const old = before === undefined ? "" : `, which it heard with ${decibels(before)} dBm`;
  // It can be weaker by then, because a phone moves on, and the signal changes with the place.
  const next =
    after === undefined
      ? ""
      : ` At its first measurement there, ${duration(after.time - (run.time[row] as number))} later, it heard ${to} with ${decibels(after.rsrp)} dBm.`;
  return `It heard ${to} clearly better than ${from}${old}.${next}`;
}

/** Another event, which can be opened. */
function Step({ run, row, from }: { run: Run; row: number; from?: number }) {
  const later = from === undefined ? 0 : Math.abs((run.time[from] as number) - (run.time[row] as number));
  const on = run.interfaces[run.interface[row] as number];
  const better = useMemo(() => reasonOf(run, row), [run, row]);
  return (
    <button
      type="button"
      class="step"
      data-row={row}
      data-group={run.kind[row] === kinds.fault ? "Faults" : on ? groupOf(on) : ""}
      onClick={() => choose(row)}
    >
      <span>{sentence(run, row)}</span>
      {better && <small>{better}</small>}
      {later > 0 && (
        <small>
          {duration(later)} {(from as number) > row ? "earlier" : "later"}
        </small>
      )}
    </button>
  );
}

const FIRST_STEPS = 8;
/** More steps than this in a list without an end only make the page slow, and a recording can have millions of them. */
const MOST_STEPS = 30;

function Causes({ run, row }: { run: Run; row: number }) {
  const { rows, isComplete } = useMemo(() => causesOf(run, row), [run, row]);
  const lost = useMemo(() => lostBefore(run, row), [run, row]);
  const most = useSignal(FIRST_STEPS);
  /** The first rows of what repeats and somebody opened. */
  const opened = useSignal<ReadonlySet<number>>(new Set());
  const parts = useMemo(
    () =>
      withRepeats(run, rows).flatMap((part) =>
        opened.value.has(part.rows[0] as number) ? part.rows.map((row) => ({ rows: [row], every: 1 })) : [part],
      ),
    [run, rows, opened.value],
  );
  const isFolded = parts.length > most.value + 1;
  const steps = isFolded ? parts.slice(0, most.value) : parts;
  const first = rows.at(-1);
  /** Of the rest, only why a phone went to another gNB is in sight, and the first cause. */
  const reason = useMemo(
    () =>
      isFolded ? parts.slice(most.value, -1).find(({ rows }) => betterAt(run, rows[0] as number))?.rows[0] : undefined,
    [run, parts, isFolded, most.value],
  );
  const last = rows.indexOf(steps.at(-1)?.rows.at(-1) as number);
  const middle = reason === undefined ? last : rows.indexOf(reason);
  // The button that opens something goes away. The keys go on from what it opened.
  const list = useRef<HTMLOListElement>(null);
  const next = useRef<number | undefined>(undefined);
  useLayoutEffect(() => {
    if (next.current === undefined) return;
    list.current?.querySelector<HTMLElement>(`[data-row="${next.current}"]`)?.focus();
    next.current = undefined;
  });
  const more = (amount: number) =>
    amount > 0 && (
      <li>
        <button
          type="button"
          class="step more"
          onClick={() => {
            next.current = parts[most.value]?.rows[0];
            most.value += 100;
          }}
        >
          {count(amount, "more cause")}
        </button>
      </li>
    );
  return (
    <section>
      <h3>Why it happened</h3>
      {lost.length > 0 && (
        <>
          <p>When this timer was set, this was sent and never arrived:</p>
          <ul class="steps">
            {lost.slice(0, MOST_STEPS).map((other) => (
              <li key={other}>
                <Step run={run} row={other} />
              </li>
            ))}
          </ul>
          {lost.length > MOST_STEPS && <p class="soft">And {count(lost.length - MOST_STEPS, "other message")}.</p>}
          <p>The causes, from the last to the first:</p>
        </>
      )}
      {rows.length === 0 && isComplete && <p>Nothing before it led to this.</p>}
      <ol class="steps" ref={list}>
        {steps.map((part, at) => {
          const [step] = part.rows as [number];
          const from = steps[at - 1]?.rows.at(-1) ?? row;
          return (
            <li key={step}>
              {part.rows.length === 1 ? (
                <Step run={run} row={step} from={from} />
              ) : (
                <button
                  type="button"
                  class="step more"
                  data-row={step}
                  onClick={() => {
                    next.current = step;
                    opened.value = new Set([...opened.value, step]);
                  }}
                >
                  {repeated(run, part)}
                </button>
              )}
            </li>
          );
        })}
        {isFolded && reason !== undefined && (
          <>
            {more(middle - last - 1)}
            <li>
              <Step run={run} row={reason} from={row} />
            </li>
          </>
        )}
        {isFolded && more(rows.length - 2 - middle)}
        {isFolded && first !== undefined && (
          <li>
            <Step run={run} row={first} from={row} />
          </li>
        )}
      </ol>
      {!isComplete && <p class="soft">What came before is not among the open events.</p>}
    </section>
  );
}

/** Such as "The timer Measurement of phone-1 ran out 14 times in 2.6 s", or "smf sends HeartbeatResponse, and what led to it, 9 times in 80 s". */
function repeated(run: Run, { rows, every }: { rows: number[]; every: number }): string {
  const [row, first] = [rows[0], rows.at(-1)] as [number, number];
  const length = duration((run.time[row] as number) - (run.time[first] as number));
  const isTimer = rows
    .slice(0, every)
    .every(
      (other) =>
        (run.kind[other] === kinds.timer_set || run.kind[other] === kinds.timer_expired) &&
        run.node[other] === run.node[row] &&
        run.name[other] === run.name[row],
    );
  if (isTimer) {
    const times = rows.filter((row) => run.kind[row] === kinds.timer_expired).length;
    return `The timer ${nameOf(run, row)} of ${run.nodes[run.node[row] as number]} ran out ${count(times, "time")} in ${length}`;
  }
  return `${sentence(run, row)}${every > 1 ? ", and what led to it," : ""} ${count(Math.ceil(rows.length / every), "time")} in ${length}`;
}

function Effects({ run, row }: { run: Run; row: number }) {
  const { rows, more, isComplete } = useMemo(() => effectsOf(run, row, MOST_STEPS), [run, row]);
  return (
    <section>
      <h3>What it led to</h3>
      {rows.length === 0 && isComplete && <p>Nothing.</p>}
      <ul class="steps">
        {rows.map((step) => (
          <li key={step}>
            <Step run={run} row={step} from={row} />
          </li>
        ))}
      </ul>
      {more > 0 && <p class="soft">And {count(more, "other event")}.</p>}
      {!isComplete && <p class="soft">There can be more outside of the part that is open.</p>}
    </section>
  );
}

/** The row that has the octets and `data` of this one, or `OUTSIDE` if it is not in the open part. */
function rowWithContent(run: Run, row: number): number {
  const place = run.content[row] as number;
  let from = row;
  while (from >= 0 && run.place[from] !== place) from = run.cause[from] as number;
  return from < 0 ? OUTSIDE : from;
}

function Contents({ run, row }: { run: Run; row: number }) {
  const source = rowWithContent(run, row);
  const place = run.content[row] as number;
  const content = useSignal<Content | { error: string } | undefined>(undefined);
  useEffect(() => {
    if (place === OUTSIDE) return;
    let isOpen = true;
    openReader()
      .content(place)
      .catch((error: unknown) => ({ error: messageOf(error) }))
      .then((found) => {
        if (isOpen) content.value = found;
      });
    return () => {
      isOpen = false;
    };
  }, [place, content]);
  const found = content.value;
  if (place === OUTSIDE) return <p class="soft">Its content is outside of the part that is open.</p>;
  if (!found) return null;
  if ("error" in found) {
    return (
      <p class="problem" role="alert">
        <b>Its content cannot be read.</b> {found.error}
      </p>
    );
  }
  const { octets, data, expires } = found;
  return (
    <>
      {expires !== undefined && source === row && (
        <section>
          <h3>Runs out</h3>
          <p class="mono">at {seconds(Number(expires), 9)} s</p>
        </section>
      )}
      {octets && (
        <section>
          <h3>
            {count(octets.length, "octet")} {octets.length <= MOST_COPIED && <Copy text={() => hex(octets)} />}
          </h3>
          {source === OUTSIDE ? (
            <p class="soft">As it was sent, before the part that is open.</p>
          ) : (
            source !== withoutArrival(run, row) && <p class="soft">As in “{sentence(run, source)}”.</p>
          )}
          <pre>{dump(octets.subarray(0, MOST_OCTETS))}</pre>
          {octets.length > MOST_OCTETS && (
            <p class="soft">Only the first {MOST_OCTETS.toLocaleString("en")} are shown.</p>
          )}
        </section>
      )}
      {data !== undefined && (
        <section>
          <h3>Data {data.length <= MOST_COPIED && <Copy text={() => data} />}</h3>
          <pre>{data.length > MOST_TEXT ? data.slice(0, MOST_TEXT) : indent(data)}</pre>
          {data.length > MOST_TEXT && <p class="soft">Only the start is shown.</p>}
        </section>
      )}
      {!octets && data === undefined && run.interface[row] !== NONE && (
        <p class="soft">The table holds no content of {nameOf(run, row)}.</p>
      )}
    </>
  );
}

function hex(octets: Uint8Array): string {
  return Array.from(octets, (octet) => octet.toString(16).padStart(2, "0")).join("");
}

/** Eight octets on each line, after the place of the first one. */
function dump(octets: Uint8Array): string {
  const lines: string[] = [];
  for (let at = 0; at < octets.length; at += 8) {
    const some = octets.subarray(at, at + 8);
    lines.push(`${at.toString(16).padStart(4, "0")}  ${hex(some).replace(/(..)(?=.)/g, "$1 ")}`);
  }
  return lines.join("\n");
}

export function Copy({ text, children = "Copy" }: { text: () => string; children?: ComponentChildren }) {
  const says = useSignal<string | undefined>(undefined);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text());
      says.value = "Copied";
    } catch {
      says.value = "The browser did not allow it";
    }
    setTimeout(() => {
      says.value = undefined;
    }, 1500);
  };
  return (
    <button type="button" class="link" onClick={copy}>
      <span aria-live="polite">{says.value ?? children}</span>
    </button>
  );
}
