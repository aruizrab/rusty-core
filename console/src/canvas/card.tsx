import { useSignal } from "@preact/signals";
import { useEffect, useMemo, useRef } from "preact/hooks";
import type { Run } from "../run/run.ts";
import { count } from "../text.ts";
import type { Mark } from "./network.ts";
import { type Past, type Status, statusOfNode } from "./past.ts";
import type { Play } from "./play.ts";

/** More than this nobody reads, so the search has to find the rest. */
const MOST = 100;

/** What a mark stands for, and what can be done with it. */
export function Card(props: {
  run: Run;
  mark: Mark;
  past: Past;
  status: Status;
  followed: number | undefined;
  play: Play;
  onPick: (node: number) => void;
  onClose: () => void;
}) {
  const { run, mark, past, status, followed, play, onPick, onClose } = props;
  const { nodes, role, isGroup } = mark;
  const search = useSignal("");
  const all = useMemo(() => ({ nodes: new Set(nodes) }), [nodes]);
  const words = search.value.trim().toLowerCase();
  const found = isGroup ? nodes.filter((node) => (run.nodes[node] as string).toLowerCase().includes(words)) : [];
  const own = nodes[0];
  const card = useRef<HTMLDivElement>(null);
  useEffect(() => card.current?.focus({ preventScroll: true }), []);
  const gnb = role === "phone" && !isGroup && own !== undefined ? run.nodes[past.cell[own] as number] : undefined;
  return (
    <section
      ref={card}
      class={isGroup ? "card list" : "card"}
      aria-label={mark.name}
      tabIndex={-1}
      onKeyDown={(event) => {
        if (event.key !== "Escape") return;
        event.stopPropagation();
        onClose();
      }}
    >
      <header>
        <h2>{mark.name}</h2>
        <button type="button" aria-label="Close" onClick={onClose}>
          ✕
        </button>
      </header>
      {isGroup && <p>{count(nodes.length, { phone: "phone", gnb: "gNB" }[role as string] ?? "function")}</p>}
      {status.words && <p class={`status ${status.is}`}>{status.words}</p>}
      {gnb && <p>Uses {gnb}</p>}
      <div class="acts">
        {!isGroup && role === "phone" && own !== undefined && own !== followed && (
          <button type="button" onClick={() => onPick(own)}>
            Follow it
          </button>
        )}
        <button
          type="button"
          onClick={() => {
            play.runUntil(all);
          }}
        >
          Run until its next message
        </button>
      </div>
      {play.missing.value === all && <p role="status">None comes after this, or the filters hide it.</p>}
      {isGroup && nodes.length > 8 && (
        <input
          type="search"
          placeholder="Find one"
          aria-label={`Find one in ${mark.name}`}
          value={search}
          onInput={({ currentTarget }) => {
            search.value = currentTarget.value;
          }}
        />
      )}
      {isGroup && (
        <ul>
          {found.slice(0, MOST).map((node) => (
            <li key={node}>
              <button type="button" class="entry" disabled={role === "function"} onClick={() => onPick(node)}>
                <span class="name">{run.nodes[node]}</span>
                <small>{role === "function" ? "" : statusOfNode(past, node, role).words}</small>
              </button>
            </li>
          ))}
        </ul>
      )}
      {isGroup && found.length === 0 && <p class="soft">None is called that.</p>}
      {found.length > MOST && (
        <p class="soft">And {(found.length - MOST).toLocaleString("en")} more. Search for one.</p>
      )}
    </section>
  );
}
