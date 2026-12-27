import { useSignal } from "@preact/signals";
import type { Run } from "../run/run.ts";
import { follow, phone } from "../state.ts";
import { count } from "../text.ts";
import { Mark } from "./marks.tsx";

/** More than this nobody reads, so the search has to find the rest. */
const MOST = 200;

export function Phones({ run }: { run: Run }) {
  const search = useSignal("");
  const onlyStruck = useSignal(false);
  // On a narrow screen, the list is folded away until somebody wants another phone.
  const isOpen = useSignal(false);
  const words = search.value.trim().toLowerCase();
  const found = run.phones.filter(
    ({ node, faults }) =>
      (run.nodes[node] as string).toLowerCase().includes(words) && (faults > 0 || !onlyStruck.value),
  );
  const pick = (node: number | undefined) => {
    follow(node);
    isOpen.value = false;
  };
  const current = phone.value === undefined ? "Whole network" : run.nodes[phone.value];
  const hasFaults = run.phones.some(({ faults }) => faults > 0);
  return (
    <nav class={isOpen.value ? "phones open" : "phones"} aria-label="Phones">
      <button
        type="button"
        class="current"
        aria-expanded={isOpen.value}
        onClick={() => {
          isOpen.value = !isOpen.value;
        }}
      >
        <Mark of={phone.value === undefined ? "function" : "phone"} /> {current}
      </button>
      <div class="inside">
        <button type="button" class="entry" aria-current={phone.value === undefined} onClick={() => pick(undefined)}>
          <Mark of="function" />
          <span class="name">Whole network</span>
        </button>
        <h2>{count(run.phones.length, "phone")}</h2>
        {run.phones.length > 8 && (
          <input
            type="search"
            placeholder="Find a phone"
            aria-label="Find a phone"
            value={search}
            onInput={({ currentTarget }) => {
              search.value = currentTarget.value;
            }}
          />
        )}
        {hasFaults && (
          <label class="check">
            <input
              type="checkbox"
              checked={onlyStruck}
              onChange={({ currentTarget }) => {
                onlyStruck.value = currentTarget.checked;
              }}
            />{" "}
            Only with faults
          </label>
        )}
        <ul>
          {found.slice(0, MOST).map(({ node, messages, faults }) => (
            <li key={node}>
              <button type="button" class="entry" aria-current={phone.value === node} onClick={() => pick(node)}>
                <Mark of="phone" />
                <span class="name">{run.nodes[node]}</span>
                {faults > 0 && (
                  <span class="struck" title={count(faults, "fault")}>
                    <span aria-hidden="true">⚡{faults.toLocaleString("en")}</span>
                    <span class="unseen">{count(faults, "fault")}</span>
                  </span>
                )}
                <span class="number" title={count(messages, "message")}>
                  {messages.toLocaleString("en")}
                  <span class="unseen"> messages</span>
                </span>
              </button>
            </li>
          ))}
        </ul>
        {found.length === 0 && run.phones.length > 0 && <p class="soft">No phone is called that.</p>}
        {run.phones.length === 0 && (
          <p class="soft">No phone is named in this run. Phones outside of the program are only seen by the core.</p>
        )}
        {found.length > MOST && (
          <p class="soft">And {(found.length - MOST).toLocaleString("en")} more. Search for one.</p>
        )}
      </div>
    </nav>
  );
}
