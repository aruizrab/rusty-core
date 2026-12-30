import { useSignal } from "@preact/signals";
import { Fragment } from "preact";
import { useRef } from "preact/hooks";
import { LINES, partsIn } from "../run/parts.ts";
import { kindNumber as kinds, type Run } from "../run/run.ts";
import { Icon, Mark } from "./marks.tsx";

function Sample({ isDashed = false }) {
  return (
    <svg width="26" height="8" aria-hidden="true">
      <path class={isDashed ? "sample dashed" : "sample"} d="M0 4H26" />
    </svg>
  );
}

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
          // The focus goes to "Close" at the end, and the dialog keeps its place from the last time.
          dialog.current?.focus({ preventScroll: true });
          dialog.current?.scrollTo(0, 0);
        }}
      >
        What is what
      </button>
      <dialog ref={dialog} class="legends" tabIndex={-1} aria-label="What is what">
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
        <div class="columns">
          <section>
            <h2>The lines between them</h2>
            <dl>
              {LINES.map(({ group, names, does }) => (
                <Fragment key={group}>
                  <dt data-group={group}>
                    <Sample /> {names}
                  </dt>
                  <dd>{does}.</dd>
                </Fragment>
              ))}
              <dt data-group="Commands">
                <Sample /> command
              </dt>
              <dd>The timeline of the scenario with phones and gNBs.</dd>
              <dt>
                <Sample isDashed /> dashed
              </dt>
              <dd>
                In the network, a handover to that gNB. In the list, radio, Xn and N6, to tell them from the line of the
                same color.
              </dd>
            </dl>
          </section>
          <section>
            <h2>Signs</h2>
            <dl>
              <dt>
                <svg class="mark" width="20" height="18" viewBox="-7 -11 20 18" aria-hidden="true">
                  <circle class="shape" cx="6" cy="-4" r="5.5" />
                  <circle class="shape" cx="3" cy="-2" r="5.5" />
                  <circle class="shape" r="5.5" />
                </svg>{" "}
                × 9
              </dt>
              <dd>Many phones as one mark. Choose it to search in them. gNBs and functions can be one mark too.</dd>
              <dt>
                <Icon kind={kinds.reported} />
              </dt>
              <dd>In the list, something that happened at one part, without a message.</dd>
              <dt>
                <Icon kind={kinds.timer_expired} />
              </dt>
              <dd>In the list, a timer that ran out.</dd>
              <dt class="good">✓</dt>
              <dd>Registered, connected or in a session.</dd>
              <dt>…</dt>
              <dd>Something goes on, such as a registration.</dd>
              <dt class="bad">✕</dt>
              <dd>
                Refused, not connected, or a message that never arrived. In the list, the rest of its way is faded.
              </dd>
              <dt class="bad">⚡&#xFE0E;</dt>
              <dd>
                A fault struck here. In a dashed circle: one that you set waits here for messages, or still strikes
                them.
              </dd>
              <dt>
                <b>Bold</b>
              </dt>
              <dd>
                In the network, what led to the chosen event. The rest is faded. While the run plays, what happens now
                glows.
              </dd>
            </dl>
          </section>
        </div>
        <form method="dialog">
          <button type="submit" class="main">
            Close
          </button>
        </form>
      </dialog>
    </>
  );
}
