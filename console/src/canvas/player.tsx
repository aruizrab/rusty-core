import { type ReadonlySignal, useSignal } from "@preact/signals";
import { useEffect, useMemo } from "preact/hooks";
import { NONE, type Run } from "../run/run.ts";
import { neverArrived } from "../run/view.ts";
import { duration, seconds, sentence } from "../text.ts";
import { useFrom } from "./follow.ts";
import { FASTEST, isTrouble, type Play, SLOWEST, type Until } from "./play.ts";
import { Sign } from "./sign.tsx";

/** The parts of the strip that can show that something went wrong there. */
const PARTS = 240;

/** Lets time pass for a playback as long as something moves. */
export function useClock(play: Play): void {
  const isMoving = useFrom(play, ({ moving }) => moving.value !== undefined);
  useEffect(() => {
    if (!isMoving) return;
    let last = performance.now();
    let frame = requestAnimationFrame(function next(now) {
      // A page in the background gets no frames, and must not jump ahead when it is back.
      play.tick(Math.min(Math.max(now - last, 0), 60));
      last = now;
      frame = requestAnimationFrame(next);
    });
    return () => cancelAnimationFrame(frame);
  }, [play, isMoving]);
}

/** Space plays and pauses, and the arrows to the sides go one step. Tells if the key was one of these. */
export function playerKey(play: Play, event: KeyboardEvent): boolean {
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.defaultPrevented) return false;
  if ((event.target as Element).closest?.("input, select, textarea, dialog")) return false;
  if (event.key === " ") {
    if ((event.target as Element).closest?.("button")) return false;
    if (play.isPlaying.value) play.pause();
    else play.play();
  } else if (event.key === "ArrowRight") play.stepOn();
  else if (event.key === "ArrowLeft") play.stepBack();
  else return false;
  event.preventDefault();
  return true;
}

const UNTIL: [Until & string, string][] = [
  ["trouble", "a fault or a lost message"],
  ["handover", "a handover"],
  ["timer", "a timer runs out"],
  ["report", "a report"],
  ["end", "the end"],
];

/** How the playback can show more than now, if it shows only a part: what the search says that has found nothing, and its offer, which searches again. */
export interface More {
  problem: string;
  offer: string;
  look: () => void;
}

export function Player(props: {
  play: Play;
  more?: More | undefined;
  /** How far the core is in a live run, in virtual time. */
  reached?: ReadonlySignal<{ readonly time: number; readonly end: number } | undefined>;
}) {
  const { play, more, reached } = props;
  useClock(play);
  const { run } = play;
  const steps = play.steps.value;
  const until = useSignal<Until & string>("trouble");
  const isPlaying = play.isPlaying.value;
  const moving = useFrom(play, (from) => from.moving.value?.row);
  const isMoving = moving !== undefined;
  const at = play.at.value;
  const row = moving ?? play.row.value;
  const isWaiting = play.isLive && !isMoving && (play.wanted.value !== undefined || (isPlaying && play.isAtEnd.value));
  const isLast = play.isAtEnd.value && !isMoving;
  const now = row === NONE ? "Before the first event" : `${sentence(run, row)}${ending(run, row)}`;
  const position = isMoving ? at + 1 : at;
  return (
    <section class="player" aria-label="Playback">
      <div class="buttons">
        <button
          type="button"
          aria-label="One step back"
          title="One step back (←)"
          disabled={play.row.value === NONE && !isMoving}
          onClick={() => play.stepBack()}
        >
          <Sign isFull d="M10 3 4 8 10 13ZM3 3V13" />
        </button>
        <button
          type="button"
          class={isPlaying ? "play running" : "play"}
          title={isPlaying ? "Pause (Space)" : "Play (Space)"}
          disabled={steps.length === 0 && !play.isLive}
          onClick={() => (isPlaying ? play.pause() : play.play())}
        >
          <Sign isFull d={isPlaying ? "M5 3V13M11 3V13" : "M5 3 12 8 5 13Z"} /> {isPlaying ? "Pause" : "Play"}
        </button>
        <button
          type="button"
          aria-label="One step on"
          title="One step on (→)"
          disabled={isLast && !play.isLive}
          onClick={() => play.stepOn()}
        >
          <Sign isFull d="M6 3 12 8 6 13ZM13 3V13" />
        </button>
      </div>
      <label class="speed" title="Speed">
        <span class="mono">{play.speed.value}×</span>
        {/* Each step of the slider is the same factor, so that slow speeds have room too. */}
        <input
          type="range"
          aria-label="Speed"
          min={Math.log10(SLOWEST)}
          max={Math.log10(FASTEST).toFixed(1)}
          step="0.1"
          value={Math.log10(play.speed.value)}
          aria-valuetext={`${play.speed.value} times`}
          onInput={({ currentTarget }) => {
            play.speed.value = Number((10 ** Number(currentTarget.value)).toPrecision(2));
          }}
        />
      </label>
      <div class="until">
        <button
          type="button"
          onClick={() => {
            play.runUntil(until.value);
          }}
        >
          Run until
        </button>
        <select
          aria-label="Until what it runs"
          value={until.value}
          onChange={({ currentTarget }) => {
            until.value = UNTIL.find(([value]) => value === currentTarget.value)?.[0] ?? "trouble";
          }}
        >
          {UNTIL.filter(([value]) => value !== "handover" || play.isLive || run.radio?.handovers.length).map(
            ([value, words]) => (
              <option key={value} value={value}>
                {words}
              </option>
            ),
          )}
        </select>
      </div>
      <div class="track">
        <Troubles run={run} steps={steps} />
        <input
          type="range"
          aria-label="Place in the run"
          min="0"
          max={Math.max(steps.length, 1)}
          value={position + 1}
          aria-valuetext={now}
          onInput={({ currentTarget }) => {
            play.goTo(steps[Number(currentTarget.value) - 1] ?? NONE);
          }}
        />
      </div>
      <p class="now" aria-live={isPlaying ? "off" : "polite"}>
        <span class="mono">{row === NONE ? "" : `${seconds(run.time[row] as number)} s`}</span>{" "}
        {play.missing.value === until.value && (
          <>
            {more?.problem ?? "Nothing like that comes after this."}{" "}
            {more && (
              <button type="button" class="link" onClick={more.look}>
                {more.offer}
              </button>
            )}{" "}
          </>
        )}
        {isWaiting && "The core goes on"}
        {isWaiting && <Reached {...{ reached }} />}
        {now}
      </p>
    </section>
  );
}

/** On its own, because it changes all the time. A screen reader would say each change. */
function Reached({
  reached,
}: {
  reached: ReadonlySignal<{ readonly time: number; readonly end: number } | undefined> | undefined;
}) {
  const now = reached?.value;
  const words = (time: number) => (time / 1e9).toFixed(1);
  return <span aria-live="off">{now ? ` and is at ${words(now.time)} of ${words(now.end)} s. ` : ". "}</span>;
}

function ending(run: Run, row: number): string {
  if (neverArrived(run, row)) return ". It never arrives";
  const arrival = run.message[row] as number;
  const later = arrival > row ? (run.time[arrival] as number) - (run.time[row] as number) : 0;
  return later > 0 ? `. It arrives ${duration(later)} later` : "";
}

/** Where on the strip something goes wrong. */
function Troubles({ run, steps }: { run: Run; steps: Int32Array }) {
  const parts = useMemo(() => {
    const found = new Set<number>();
    for (const [at, row] of steps.entries()) {
      if (isTrouble(run, row)) found.add(Math.floor((at / steps.length) * PARTS));
    }
    return [...found];
  }, [run, steps]);
  return (
    <svg class="troubles" viewBox={`0 0 ${PARTS} 6`} preserveAspectRatio="none" aria-hidden="true">
      {parts.map((part) => (
        <rect key={part} x={part} width="1.5" height="6" />
      ))}
    </svg>
  );
}
