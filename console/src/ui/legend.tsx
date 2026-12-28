import { useSignal } from "@preact/signals";
import { Fragment } from "preact";
import { useRef } from "preact/hooks";
import { LINES, partsIn } from "../run/parts.ts";
import type { Run } from "../run/run.ts";
import { Mark } from "./marks.tsx";

/** What the names, shapes and colors of the page mean, for those who do not know 5G well. */
export function Legend({ run }: { run: Run }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const parts = useSignal<ReturnType<typeof partsIn>>([]);
  return (
    <>
      <button
        type="button"
        onClick={() => {
          // A live run can have got more parts since the last time.
          parts.value = partsIn(run);
          dialog.current?.showModal();
        }}
      >
        What is what
      </button>
      <dialog ref={dialog} class="legends" aria-label="What is what">
        <h2>The parts of this network</h2>
        <dl>
          {parts.value.map(({ names, role, part }) => (
            <Fragment key={names}>
              <dt>
                <Mark of={role} /> {names}
              </dt>
              <dd>
                <b>{part.name}.</b> {part.does}
              </dd>
            </Fragment>
          ))}
        </dl>
        <h2>The lines between them</h2>
        <dl>
          {LINES.map(({ group, names, does }) => (
            <Fragment key={group}>
              <dt data-group={group}>
                <svg width="26" height="8" aria-hidden="true">
                  <path class="sample" d="M0 4H26" />
                </svg>{" "}
                {names}
              </dt>
              <dd>{does}.</dd>
            </Fragment>
          ))}
        </dl>
        <h2>Signs</h2>
        <dl>
          <dt class="good">✓</dt>
          <dd>Registered, connected or in a session.</dd>
          <dt>…</dt>
          <dd>Something goes on, such as a registration.</dd>
          <dt class="bad">✕</dt>
          <dd>Refused, not connected, or a message that never arrived.</dd>
          <dt class="bad">⚡&#xFE0E;</dt>
          <dd>A fault of the scenario struck here.</dd>
        </dl>
        <form method="dialog">
          <button type="submit" class="main">
            Close
          </button>
        </form>
      </dialog>
    </>
  );
}
