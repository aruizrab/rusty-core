import { useSignal } from "@preact/signals";
import { useEffect, useLayoutEffect, useMemo, useRef } from "preact/hooks";
import { partOfAll } from "../run/parts.ts";
import { NONE, type Run } from "../run/run.ts";
import { count, decibels, seconds } from "../text.ts";
import type { Mark } from "./network.ts";
import { byWay, type Past, type Status, statusOfNode } from "./past.ts";
import type { Play } from "./play.ts";
import { beginOf, type Standing } from "./where.ts";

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
  /** Goes to an event, and shows the others of its procedure if the page can do that. */
  onShow: ((row: number) => void) | undefined;
  /** Restarts it now, if that is possible. */
  onRestart: (() => void) | undefined;
  onClose: () => void;
  /** Says how high it is, so that the network can stand below it. */
  onHeight: (height: number) => void;
}) {
  const { run, mark, past, status, followed, play, onPick, onShow, onRestart, onClose, onHeight } = props;
  const { nodes, role, isGroup } = mark;
  const search = useSignal("");
  const all = useMemo(() => ({ nodes: new Set(nodes) }), [nodes]);
  const words = search.value.trim().toLowerCase();
  const found = isGroup ? nodes.filter((node) => (run.nodes[node] as string).toLowerCase().includes(words)) : [];
  const own = nodes[0];
  const part = partOfAll(run, nodes);
  const card = useRef<HTMLDivElement>(null);
  useEffect(() => card.current?.focus({ preventScroll: true }), []);
  useLayoutEffect(() => {
    const observer = new ResizeObserver(() => onHeight(card.current?.offsetHeight ?? 0));
    if (card.current) observer.observe(card.current);
    return () => observer.disconnect();
  }, []);
  const phone = role === "phone" && !isGroup ? own : undefined;
  const gnb = phone === undefined ? undefined : run.nodes[past.cell[phone] as number];
  const signal = phone === undefined ? undefined : past.where.signal(phone, past.row);
  const last = phone === undefined ? undefined : past.where.handover(phone, past.row);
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
      {part && (
        <p class="soft">
          <b>{part.name}.</b> {part.does}
        </p>
      )}
      {isGroup && <p>{count(nodes.length, { phone: "phone", gnb: "gNB" }[role as string] ?? "function")}</p>}
      {status.words && last?.is !== "going on" && <p class={`status ${status.is}`}>{status.words}</p>}
      {gnb && (
        <p title={signal && "RSRP: how strong this gNB is. SINR: how much stronger than the noise and all other gNBs."}>
          Uses {gnb}
          {signal && run.nodes[signal.gnb] !== gnb && `. Before, at ${run.nodes[signal.gnb] ?? "another"}`}
          {signal && `: RSRP ${decibels(signal.rsrp)} dBm, SINR ${decibels(signal.sinr)} dB`}
        </p>
      )}
      {last && <Handed run={run} {...last} onShow={onShow} />}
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
        {onRestart && (
          <button
            type="button"
            title="It loses its state and starts again, at the moment that you see. You can undo it"
            onClick={onRestart}
          >
            Restart it now
          </button>
        )}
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

/** The last handover of a phone: from where to where, on which way, and why. */
function Handed(props: Standing & { run: Run; onShow: ((row: number) => void) | undefined }) {
  const { run, handover, is, onShow } = props;
  const [from, to] = [handover.from, handover.to].map((node) => run.nodes[node]);
  const begin = beginOf(handover);
  const verb = { "going on": "Goes", done: "Went", failed: "Tried to go" }[is];
  const why = handover.lost === NONE ? handover.why : `${to} did not answer`;
  return (
    <p>
      {verb} from {from} to {to} {byWay(handover)}
      {handover.reason !== NONE && `, because it heard ${to} clearly better`} ({seconds(run.time[begin] as number)} s).{" "}
      {is === "failed" && <b class="bad">It failed{why !== undefined && `: ${why}`}. </b>}
      {onShow && (
        <button type="button" onClick={() => onShow(begin)}>
          Show how
        </button>
      )}
    </p>
  );
}
