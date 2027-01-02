// What of a run is on the screen: the filters, the silences, and why something happened.
import { PROCEDURES } from "./derive.ts";
import { isUnderWay, kindNumber as kinds, NONE, type Run } from "./run.ts";

/** What messages and other events can be filtered by. The services of the core are one interface each, and count as one here. */
export const GROUPS = [
  "N1",
  "Radio",
  "N2",
  "Xn",
  "N3",
  "N4",
  "N6",
  "N9",
  "SBI",
  "Commands",
  "Reports",
  "Timers",
  "Faults",
] as const;
export type Group = (typeof GROUPS)[number];

const OF_INTERFACE = new Map<string, Group>(
  Object.entries({
    n1: "N1",
    radio: "Radio",
    n2: "N2",
    xn: "Xn",
    n3: "N3",
    n4: "N4",
    n6: "N6",
    n9: "N9",
    command: "Commands",
  }),
);

/** The group of an interface. */
export function groupOf(name: string | undefined): Group {
  return (name !== undefined && OF_INTERFACE.get(name)) || "SBI";
}

export interface Filter {
  /** The node of a phone, or undefined for the whole network. */
  phone: number | undefined;
  /** Nothing in it means all. */
  groups: ReadonlySet<Group>;
  /** A number into `PROCEDURES`. */
  procedure: number | undefined;
  /** In nanoseconds. */
  from: number;
  to: number;
  /** Shows heartbeats, timers that are set, measurements and the like too. */
  routine: boolean;
}

/** Silence from this length on, in nanoseconds, gets a line of its own. */
export const SILENCE = 1e9;

/** What the list shows, in order. */
export interface Shown {
  /** Rows of the run. `NONE` stands for a silence between the row before and the row after it. */
  lines: Int32Array;
  /** For a silence, how many events of the phone are in it that the filters hide. */
  hidden: Int32Array;
  /** How many of the lines are events. */
  events: number;
}

/** Tells for each row if a filter lets it through, apart from the time. */
function matcher(run: Run, { phone, groups, procedure, routine }: Filter): (row: number) => boolean {
  const names = (list: string[]) => new Set(list.map((name) => run.names.indexOf(name)).filter((at) => at !== NONE));
  const quietMessages = names(["HeartbeatRequest", "HeartbeatResponse"]);
  // These start by themselves over and over. Other timers wait for an answer that did not come.
  const quietTimers = names(["Heartbeat", "Measurement", "Burst", "Push", "Misbehave"]);
  const quietReports = names(["Measured"]);
  const signalReport = run.names.indexOf("HearsBetter");
  const groupNumbers = run.interfaces.map(groupOf);
  const { kind, name, idle, message, cause, time } = run;

  const isRoutine = (row: number): boolean => {
    const called = name[row] as number;
    switch (kind[row]) {
      case kinds.sent:
        // A phone repeats this until its gNB does something about it.
        return quietMessages.has(called) || (called === signalReport && called !== NONE && idle[row] === 1);
      case kinds.timer_set:
      case kinds.timer_cancelled:
      case kinds.measured:
      case kinds.started:
        return true;
      case kinds.timer_expired:
        return quietTimers.has(called);
      case kinds.reported:
        return quietReports.has(called);
      default:
        return false;
    }
  };
  const group = (row: number): Group => {
    switch (kind[row]) {
      case kinds.timer_set:
      case kinds.timer_cancelled:
      case kinds.timer_expired:
        return "Timers";
      case kinds.fault:
        return "Faults";
      case kinds.step:
        return "Commands";
      case kinds.sent:
      case kinds.received:
      case kinds.lost:
        return groupNumbers[run.interface[row] as number] ?? "SBI";
      default:
        return "Reports";
    }
  };
  return (row) => {
    if (phone !== undefined && run.phone[row] !== phone) return false;
    // The line of a message stands for its arrival too, unless that came later or by a detour.
    if (kind[row] === kinds.received) {
      const sent = cause[row] as number;
      if (sent >= 0 && message[sent] === row && kind[sent] === kinds.sent && time[sent] === time[row]) return false;
      if (quietMessages.has(name[row] as number) && !routine) return false;
    }
    if (procedure !== undefined && run.procedure[row] !== procedure) return false;
    if (groups.size > 0 && !groups.has(group(row))) return false;
    return routine || !isRoutine(row);
  };
}

export function show(run: Run, filter: Filter): Shown {
  const matches = matcher(run, filter);
  const lines: number[] = [];
  const hidden: number[] = [];
  let events = 0;
  let last = NONE;
  let between = 0;
  const end = firstRowAfter(run, filter.to);
  for (let row = firstRowFrom(run, filter.from); row < end; row++) {
    if (!matches(row)) {
      if (filter.phone === undefined || run.phone[row] === filter.phone) between += 1;
      continue;
    }
    if (last !== NONE && (run.time[row] as number) - (run.time[last] as number) >= SILENCE) {
      lines.push(NONE);
      hidden.push(between);
    }
    lines.push(row);
    hidden.push(0);
    events += 1;
    last = row;
    between = 0;
  }
  return { lines: Int32Array.from(lines), hidden: Int32Array.from(hidden), events };
}

/** How many events there are in each part of the run, with the same filters but at any time. */
export function histogram(run: Run, filter: Filter, bars: number): Uint32Array {
  const matches = matcher(run, filter);
  const counts = new Uint32Array(bars);
  const { start, end } = spanOf(run);
  const width = Math.max(end - start, 1);
  for (let row = 0; row < run.count; row++) {
    if (!matches(row)) continue;
    const bar = Math.min(Math.floor((((run.time[row] as number) - start) / width) * bars), bars - 1);
    counts[bar] = (counts[bar] as number) + 1;
  }
  return counts;
}

export function spanOf(run: Run): { start: number; end: number } {
  return { start: run.time[0] as number, end: run.time[run.count - 1] as number };
}

function firstRowFrom(run: Run, time: number): number {
  let low = 0;
  let high = run.count;
  while (low < high) {
    const middle = (low + high) >> 1;
    if ((run.time[middle] as number) < time) low = middle + 1;
    else high = middle;
  }
  return low;
}

function firstRowAfter(run: Run, time: number): number {
  let low = 0;
  let high = run.count;
  while (low < high) {
    const middle = (low + high) >> 1;
    if ((run.time[middle] as number) <= time) low = middle + 1;
    else high = middle;
  }
  return low;
}

/** Whom to show first: the first phone that a fault strikes, or the whole network if faults strike no phone. */
export function firstToFollow(run: Run): number | undefined {
  let row = run.kind.indexOf(kinds.fault);
  if (row < 0) return run.phones[0]?.node;
  while (row >= 0 && run.phone[row] === NONE) row = run.kind.indexOf(kinds.fault, row + 1);
  return row < 0 ? undefined : run.phone[row];
}

/**
 * Where the cross of a lost message is, between the places of two nodes: right before the one that it was for. Halfway
 * would often be at another node.
 */
export function endOfLost(from: number, to: number, lane: number): number {
  return to > from ? to - lane / 2 : to + lane / 2;
}

/** The line of a row, or `NONE` if the filters hide it. */
export function lineOf({ lines }: Shown, row: number): number {
  let low = 0;
  let high = lines.length - 1;
  while (low <= high) {
    let middle = (low + high) >> 1;
    // A silence is always followed by a row.
    if (lines[middle] === NONE) middle += 1;
    const found = lines[middle] as number;
    if (found === row) return middle;
    if (found < row) low = middle + 1;
    else high = (lines[middle - 1] === NONE ? middle - 1 : middle) - 1;
  }
  return NONE;
}

/** If this row only says that a message arrived just as it was sent, the row in which it was sent. Otherwise the row itself. */
export function withoutArrival(run: Run, row: number): number {
  const from = run.cause[row] as number;
  return run.kind[row] === kinds.received &&
    from >= 0 &&
    run.kind[from] === kinds.sent &&
    run.time[from] === run.time[row]
    ? from
    : row;
}

/** Why an event happened: its cause, the cause of that, and so on, up to the first. */
export function causesOf(run: Run, row: number): { rows: number[]; isComplete: boolean } {
  const rows: number[] = [];
  let from = run.cause[row] as number;
  while (from >= 0) {
    const step = withoutArrival(run, from);
    rows.push(step);
    from = run.cause[step] as number;
  }
  return { rows, isComplete: from === NONE };
}

/** What repeats is one line if it comes at least so many times, and has at least so many events. */
const TIMES = 3;
const REPEATED = 4;
/** What repeats has at most so many events, such as a timer that is set and runs out, or a heartbeat with its answer. */
const LONGEST = 8;

/** The same rows, where those that repeat are together, with how many events come again and again. */
export function withRepeats(run: Run, rows: number[]): { rows: number[]; every: number }[] {
  const columns = [run.kind, run.node, run.name, run.peer];
  const isSame = (one: number, other: number) =>
    columns.every((column) => column[rows[one] as number] === column[rows[other] as number]);
  const found: { rows: number[]; every: number }[] = [];
  for (let at = 0; at < rows.length; ) {
    let [end, every] = [at + 1, 1];
    for (let length = 1; length <= LONGEST; length++) {
      let to = at + length;
      while (to < rows.length && isSame(to, to - length)) to += 1;
      if (to - at < Math.max(REPEATED, TIMES * length)) continue;
      [end, every] = [to, length];
      break;
    }
    found.push({ rows: rows.slice(at, end), every });
    at = end;
  }
  return found;
}

/** What an event led to directly. It is complete only if nothing after the last row could belong to it, such as a measurement. */
export function effectsOf(run: Run, row: number, most: number): { rows: number[]; more: number; isComplete: boolean } {
  const arrival = run.kind[row] === kinds.sent ? (run.message[row] as number) : NONE;
  const isFolded = arrival >= 0 && withoutArrival(run, arrival) === row;
  const rows: number[] = [];
  let more = 0;
  for (let next = row + 1; next < run.count; next++) {
    const from = run.cause[next];
    if (from !== row && !(isFolded && from === arrival)) continue;
    if (isFolded && next === arrival) continue;
    if (rows.length < most) rows.push(next);
    else more += 1;
  }
  const isLeftOut = run.only !== undefined && !run.only.has(run.phone[row] as number);
  return { rows, more, isComplete: !isLeftOut && !run.goesOn };
}

/** For a timer that ran out: the messages that were sent when it was set and never arrived. Usually it waited for their answer. */
export function lostBefore(run: Run, row: number): number[] {
  if (run.kind[row] !== kinds.timer_expired) return [];
  const set = run.cause[row] as number;
  const handled = set >= 0 ? (run.cause[set] as number) : NONE;
  if (handled < 0) return [];
  const lost: number[] = [];
  for (let next = handled + 1; next < run.count && run.time[next] === run.time[set]; next++) {
    if (run.cause[next] === handled && run.kind[next] === kinds.sent && neverArrived(run, next)) lost.push(next);
  }
  return lost;
}

/** For a timer that ran out: messages back to its node that never arrived, and that what was sent when it was set led to. */
export function answersLostBefore(run: Run, row: number): number[] {
  if (run.kind[row] !== kinds.timer_expired) return [];
  const set = run.cause[row] as number;
  const handled = set >= 0 ? (run.cause[set] as number) : NONE;
  if (handled < 0) return [];
  const lost: number[] = [];
  /** What was sent then, and what came from it without a way through the node itself. */
  const led = new Set<number>();
  for (let next = handled + 1; next < row; next++) {
    const from = run.cause[next] as number;
    // What happened to a message under way has its sender as the node, and the arrival comes from that.
    if (run.node[next] === run.node[row] && !isUnderWay(run.kind[next])) {
      if (from === handled && run.kind[next] === kinds.sent && run.time[next] === run.time[set]) led.add(next);
    } else if (led.has(from)) {
      led.add(next);
      if (run.peer[next] === run.node[row] && neverArrived(run, next)) lost.push(next);
    }
  }
  return lost;
}

/** If a message was sent and did not arrive. Nobody knows that for a node outside of the program. */
export function neverArrived(run: Run, row: number): boolean {
  return run.kind[row] === kinds.sent && run.message[row] === NONE && !run.outside[run.peer[row] as number];
}

/** The procedures of the events that a phone has, or the whole network. */
export function proceduresIn(run: Run, phone: number | undefined): number[] {
  const found = new Set<number>();
  for (let row = 0; row < run.count; row++) {
    if (phone === undefined || run.phone[row] === phone) found.add(run.procedure[row] as number);
  }
  return PROCEDURES.flatMap((_, number) => (found.has(number) ? [number] : []));
}

/** The groups of the messages and other events that a phone has, or the whole network. */
export function groupsIn(run: Run, phone: number | undefined): Group[] {
  const on = new Set<number>();
  const other = new Set<number>();
  for (let row = 0; row < run.count; row++) {
    if (phone !== undefined && run.phone[row] !== phone) continue;
    if (run.kind[row] === kinds.sent) on.add(run.interface[row] as number);
    else other.add(run.kind[row] as number);
  }
  const found = new Set<Group>([...on].map((number) => groupOf(run.interfaces[number])));
  if (other.has(kinds.step)) found.add("Commands");
  if (other.has(kinds.reported)) found.add("Reports");
  if (other.has(kinds.timer_expired) || other.has(kinds.timer_set)) found.add("Timers");
  if (other.has(kinds.fault)) found.add("Faults");
  return GROUPS.filter((group) => found.has(group));
}
