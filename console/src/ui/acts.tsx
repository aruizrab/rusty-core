// What somebody did in a live run, and the way back.
import { actionsOf, hasTaken, rowOf } from "../core/history.ts";
import type { Run } from "../run/run.ts";
import { acts, choose, isActing, refusal, undo } from "../state.ts";
import { count, seconds } from "../text.ts";

/** Of more actions, only the last ones fit. */
const MOST = 4;

export function Acts({ run }: { run: Run }) {
  const { lists, at } = acts.value;
  if (lists.length === 1 && !isActing.value && refusal.value === undefined) return null;
  const actions = actionsOf(acts.value);
  const last = actions.slice(-MOST);
  return (
    <section class="done" aria-label="What you did">
      <p role="status">
        {isActing.value && "The core makes the run again. "}
        {refusal.value !== undefined && (
          <>
            <b class="bad">Nothing changed.</b> The core says: {refusal.value}.{" "}
          </>
        )}
        {actions.length > 0 ? "You did: " : "You did nothing in this run. "}
        {actions.length > last.length && `${count(actions.length - last.length, "action")} before, `}
        {last.map((action) => (
          <button
            key={action.event}
            type="button"
            class="link"
            title="Go there"
            onClick={() => choose(rowOf(run, action))}
          >
            {action.title} at <span class="mono">{seconds(run.time[action.events] as number)} s</span>
          </button>
        ))}
        {hasTaken(acts.value) && " What you did later went away, because this is before it. Undo brings it back."}
      </p>
      <button type="button" disabled={at === 0 || isActing.value} title="Undo (Ctrl+Z)" onClick={() => void undo()}>
        Undo
      </button>
      <button
        type="button"
        disabled={at === lists.length - 1 || isActing.value}
        title="Do it again (Ctrl+Shift+Z)"
        onClick={() => void undo(1)}
      >
        Redo
      </button>
    </section>
  );
}

/** Undo and redo with the keys. Returns if it was one of them. */
export function undoKey(event: KeyboardEvent): boolean {
  if (!(event.ctrlKey || event.metaKey) || event.altKey || event.defaultPrevented) return false;
  if ((event.target as Element).closest?.("input:not([type=range]), textarea, dialog")) return false;
  const key = event.key.toLowerCase();
  if (key !== "z" && key !== "y") return false;
  event.preventDefault();
  void undo(key === "y" || event.shiftKey ? 1 : -1);
  return true;
}
