import { computed } from "@preact/signals";
import { useEffect, useRef } from "preact/hooks";
import { type Hands, NetworkCanvas } from "../canvas/drawing.tsx";
import { Player, playerKey } from "../canvas/player.tsx";
import { armedIn, breakLine, deedsOf } from "../core/faults.ts";
import { actionsOf } from "../core/history.ts";
import type { About, Loaded, Part } from "../run/load.ts";
import { LIMIT } from "../run/run.ts";
import { spanOf } from "../run/view.ts";
import {
  act,
  acts,
  canAct,
  choose,
  chosen,
  follow,
  layout,
  moreToShow,
  openReader,
  phone,
  play,
  problem,
  reached,
  screen,
  showProcedure,
  windows,
} from "../state.ts";
import { duration, seconds } from "../text.ts";
import { Acts, undoKey } from "./acts.tsx";
import { Copy, Detail } from "./detail.tsx";
import { Filters } from "./filters.tsx";
import { Messages } from "./messages.tsx";
import { Phones } from "./phones.tsx";

export function OpenRun({ about, run, part, isCut, notes: problems }: { about: About; part: Part } & Loaded) {
  const { end } = spanOf(run);
  const notes = [...about.notes, ...problems];
  if (part.span)
    notes.push(
      `This is a part of the run, from ${seconds(Math.max(part.span.from, 0))} s to ${seconds(Math.min(part.span.to, about.end))} s.`,
    );
  if (part.phones) {
    const names = run.phones.map(({ node }) => run.nodes[node]).join(", ");
    notes.push(`This is a part of the run: what is about ${names}, with its causes.`);
  }
  if (isCut) {
    notes.push(`Only the first ${LIMIT.toLocaleString("en")} events of it fit. They end at ${seconds(end)} s.`);
  }
  const player = play.value;
  const hasPlayer = layout.value !== "messages" || isLive.value;
  useEffect(() => {
    if (!player) return;
    const onKey = (event: KeyboardEvent) => {
      if (canAct.value && undoKey(event)) return;
      if (layout.value !== "messages" || isLive.value) playerKey(player, event);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [player]);
  return (
    <>
      {problem.value && (
        <p class="notes" role="alert">
          <b class="bad">It did not open.</b> {problem.value}{" "}
          <button
            type="button"
            class="link"
            onClick={() => {
              problem.value = undefined;
            }}
          >
            Close
          </button>
        </p>
      )}
      {notes.length > 0 && (
        <p class="notes" role="status">
          {notes.join(" ")}
        </p>
      )}
      <main class="run">
        <Phones run={run} />
        <div class={`middle ${layout.value}`}>
          {player && layout.value !== "messages" && (
            <NetworkCanvas
              play={player}
              phone={phone.value}
              onFollow={follow}
              chosen={chosen.value}
              onChoose={choose}
              onProcedure={showProcedure}
              onSave={(messages) => openReader().capture(messages)}
              windows={windows}
              hands={canAct.value ? { ...HANDS, armed: armed.value } : undefined}
            />
          )}
          {player && hasPlayer && <Player play={player} more={moreToShow.value} reached={reached} />}
          {canAct.value && <Acts run={run} name={about.name} />}
          <Filters run={run} />
          {layout.value !== "network" && <Messages run={run} />}
        </div>
        <Detail run={run} />
      </main>
    </>
  );
}

/** What people can do in a live run. */
const HANDS: Omit<Hands, "armed"> = {
  deeds: deedsOf,
  onDeed: ({ plan }) => void act(plan),
  onBreak: (line, wish) => void act((step) => breakLine(line, wish, step)),
};
const armed = computed(() => (screen.value.is === "run" ? armedIn(screen.value.run, actionsOf(acts.value)) : []));

const LAYOUTS = [
  ["network", "Network"],
  ["both", "Both"],
  ["messages", "Messages"],
] as const;

/** A live run goes on with its playback, so it needs one next to the list too, also when it is over. */
const isLive = computed(() => screen.value.is === "run" && screen.value.about.format === "Live");

export function Layout() {
  return (
    <fieldset class="layout">
      <legend class="unseen">Show</legend>
      {LAYOUTS.map(([value, name]) => (
        <button
          key={value}
          type="button"
          aria-pressed={layout.value === value}
          onClick={() => {
            if (value === "messages" && !isLive.value) play.value?.stop();
            layout.value = value;
          }}
        >
          {name}
        </button>
      ))}
    </fieldset>
  );
}

/** What it takes to know which run this is, and to run it again. */
export function RunFacts({ about }: { about: About }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const { manifest } = about;
  const canGoOn = screen.value.is === "run" && screen.value.isLive;
  // A run in real time has no scenario and no seed.
  const none = manifest && !manifest.repeatable ? "none" : "unknown";
  return (
    <>
      <dl class="facts">
        <dt>Scenario</dt>
        <dd class="mono">{manifest?.scenario?.slice(0, 8) ?? none}</dd>
        <dt>Seed</dt>
        <dd class="mono">{manifest?.seed ?? none}</dd>
        <dt>Version</dt>
        <dd class="mono">{manifest?.version ?? "unknown"}</dd>
      </dl>
      <button type="button" onClick={() => dialog.current?.showModal()}>
        About this run
      </button>
      <dialog ref={dialog} aria-label="About this run">
        <h2>{about.name}</h2>
        <dl>
          <dt>Scenario hash</dt>
          <Fact value={manifest?.scenario} none={none} />
          <dt>Seed</dt>
          <Fact value={manifest?.seed} none={none} />
          <dt>Version</dt>
          <Fact value={manifest?.version} />
          <dt>Commit</dt>
          <Fact value={manifest?.commit} />
          <dt>Events</dt>
          <dd>
            {about.isExact ? "" : "About "}
            {about.events.toLocaleString("en")} in {duration(about.end)},{" "}
            {about.place ? `${canGoOn ? "until now, " : ""}from a core ${about.place}` : `read from ${about.format}`}
          </dd>
        </dl>
        {!manifest && <p>There was no manifest.json that could be read, so it is not known what ran.</p>}
        {manifest && !manifest.repeatable && <p>Radios outside took part, so this run cannot be repeated.</p>}
        {actionsOf(acts.value).length > 0 && (
          <p>You did something in it, so the scenario and the seed alone give another run.</p>
        )}
        {manifest?.isFork && <p>It is a fork of another run.</p>}
        {manifest?.wasStopped && <p>Somebody stopped it before its scenario ended.</p>}
        {manifest?.replacedIdentities && <p>Permanent identities in it are not the real ones.</p>}
        {manifest?.hiddenUserPackets && <p>The packets of phones in it are zeros.</p>}
        <form method="dialog">
          <button type="submit" class="main">
            Close
          </button>
        </form>
      </dialog>
    </>
  );
}

function Fact({ value, none = "unknown" }: { value: string | undefined; none?: string }) {
  if (value === undefined) return <dd>{none}</dd>;
  return (
    <dd class="mono">
      {value} <Copy text={() => value} />
    </dd>
  );
}
