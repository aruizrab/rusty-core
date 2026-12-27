import { useSignal } from "@preact/signals";
import { useMemo } from "preact/hooks";
import { PROCEDURES } from "../run/derive.ts";
import type { Run } from "../run/run.ts";
import { type Group, groupsIn, histogram, proceduresIn, spanOf } from "../run/view.ts";
import { filter, groups, layout, phone, procedure, routine, shown, span } from "../state.ts";
import { count, seconds } from "../text.ts";

export function Filters({ run }: { run: Run }) {
  const about = phone.value;
  const possible = useMemo(() => groupsIn(run, about), [run, about]);
  const procedures = useMemo(() => proceduresIn(run, about), [run, about]);
  const isOpen = useSignal(false);
  const toggle = (group: Group) => {
    const next = new Set(groups.value);
    if (!next.delete(group)) next.add(group);
    groups.value = next;
  };
  const { from, to } = span.value;
  const { start, end } = spanOf(run);
  const active = [
    ...groups.value,
    ...(procedure.value === undefined ? [] : [PROCEDURES[procedure.value]]),
    ...(from > start || to < end ? [`${seconds(from)} s to ${seconds(to)} s`] : []),
    ...(routine.value ? ["with routine events"] : []),
  ];
  const isFolded = layout.value !== "messages" && !isOpen.value;
  const fold = layout.value !== "messages" && (
    <button
      type="button"
      aria-expanded={isOpen.value}
      onClick={() => {
        isOpen.value = !isOpen.value;
      }}
    >
      Filters
    </button>
  );
  const amount = <output class="soft">{count(shown.value.events, "event")}</output>;
  if (isFolded) {
    return (
      <section class="filters" aria-label="Filters">
        {fold}
        <span class="active">
          {active.length > 0 ? `Only ${active.join(", ")}`.replace("Only with", "With") : "All but routine events"}
        </span>
        {amount}
      </section>
    );
  }
  return (
    <section class="filters" aria-label="Filters">
      <Times run={run} />
      <fieldset class="chips">
        <legend class="unseen">Show only</legend>
        <button
          type="button"
          class="chip"
          aria-pressed={groups.value.size === 0}
          onClick={() => {
            groups.value = new Set();
          }}
        >
          All
        </button>
        {possible.map((group) => (
          <button
            key={group}
            type="button"
            class="chip"
            data-group={group}
            aria-pressed={groups.value.has(group)}
            onClick={() => toggle(group)}
          >
            {group}
          </button>
        ))}
      </fieldset>
      <label>
        Procedure{" "}
        <select
          value={procedure.value ?? ""}
          onChange={({ currentTarget }) => {
            procedure.value = currentTarget.value === "" ? undefined : Number(currentTarget.value);
          }}
        >
          <option value="">All</option>
          {procedures.map((number) => (
            <option key={number} value={number}>
              {PROCEDURES[number]}
            </option>
          ))}
        </select>
      </label>
      <label class="check" title="Heartbeats, measurements, starts, and timers that are set, cancelled or due anyway">
        <input
          type="checkbox"
          checked={routine}
          onChange={({ currentTarget }) => {
            routine.value = currentTarget.checked;
          }}
        />{" "}
        Show routine events
      </label>
      {fold}
      {amount}
    </section>
  );
}

const BARS = 160;

/** When things happened. Dragging over it, or the two fields, choose a span of time. */
function Times({ run }: { run: Run }) {
  const { start, end } = spanOf(run);
  const { phone: about, groups: on, procedure: of, routine: all } = filter.value;
  const counts = useMemo(
    () => histogram(run, { phone: about, groups: on, procedure: of, routine: all, from: start, to: end }, BARS),
    [run, about, on, of, all, start, end],
  );
  const dragFrom = useSignal<number | undefined>(undefined);
  const length = Math.max(end - start, 1);
  const { from, to } = span.value;
  const isAll = from <= start && to >= end;
  const most = Math.max(...counts, 1);
  const timeAt = (event: PointerEvent & { currentTarget: SVGSVGElement }) => {
    const box = event.currentTarget.getBoundingClientRect();
    return start + Math.min(Math.max((event.clientX - box.left) / box.width, 0), 1) * length;
  };
  const chooseAll = () => {
    span.value = { from: start, to: end };
  };
  return (
    <div class="times">
      <SecondsField
        label="From second"
        end="from"
        first={start}
        latest={end}
        change={(value, width) => ({ from: value, to: Math.max(to, value + width - 1) })}
      />
      <svg
        class="strip"
        viewBox={`0 0 ${BARS} 100`}
        preserveAspectRatio="none"
        aria-hidden="true"
        onPointerDown={(event) => {
          event.currentTarget.setPointerCapture(event.pointerId);
          dragFrom.value = timeAt(event);
        }}
        onPointerMove={(event) => {
          if (dragFrom.value === undefined) return;
          const here = timeAt(event);
          // Less than this is a click that trembled.
          if (Math.abs(here - dragFrom.value) < length / 200) return;
          span.value = { from: Math.min(here, dragFrom.value), to: Math.max(here, dragFrom.value) };
        }}
        onPointerUp={(event) => {
          if (dragFrom.value !== undefined && Math.abs(timeAt(event) - dragFrom.value) < length / 200) chooseAll();
          dragFrom.value = undefined;
        }}
      >
        <title>Drag to choose a span of time. Click for all.</title>
        {Array.from(counts, (events, bar) =>
          events === 0 ? null : (
            // Few events next to many still have to be seen, so the height is not in proportion.
            <rect
              key={bar}
              x={bar + 0.1}
              width="0.8"
              y={100 - 15 - 85 * Math.sqrt(events / most)}
              height={15 + 85 * Math.sqrt(events / most)}
            />
          ),
        )}
        {!isAll && (
          <>
            <rect class="out" x="0" width={((from - start) / length) * BARS} y="0" height="100" />
            <rect
              class="out"
              x={((to - start) / length) * BARS}
              width={(1 - (to - start) / length) * BARS}
              y="0"
              height="100"
            />
          </>
        )}
      </svg>
      <SecondsField
        label="To second"
        end="to"
        first={start}
        latest={end}
        change={(value, width) => ({ from: Math.min(from, value), to: value + width - 1 })}
      />
      <button type="button" class="chip" disabled={isAll} onClick={chooseAll}>
        All times
      </button>
    </div>
  );
}

function SecondsField(props: {
  label: string;
  end: "from" | "to";
  /** When the first event is, and the last one. */
  first: number;
  latest: number;
  /** The span for the time that was typed, which stands for the `width` nanoseconds that start there. */
  change: (value: number, width: number) => { from: number; to: number };
}) {
  const { label, end, first, latest, change } = props;
  const inside = (time: number) => Math.min(Math.max(time, first), latest);
  const text = (time: number) => seconds(time).replaceAll(",", "");
  return (
    <input
      type="text"
      inputMode="decimal"
      class="seconds"
      aria-label={label}
      title={label}
      value={text(span.value[end])}
      onChange={({ currentTarget }) => {
        const typed = currentTarget.value.trim().match(/^(\d+)(?:\.(\d{0,9})\d*)?(?: ?s)?$/);
        if (typed) {
          const digits = typed[2] ?? "";
          // The list shows three digits, so "14.495" means all that is shown with these.
          const width = digits.length > 3 ? 1 : 1e6;
          const { from, to } = change(Number(typed[1]) * 1e9 + Number(digits.padEnd(9, "0")), width);
          // A span outside of the run would only show nothing.
          span.value = { from: inside(from), to: inside(to) };
        }
        currentTarget.value = text(span.value[end]);
      }}
    />
  );
}
