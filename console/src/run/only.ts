import { NONE, type Run } from "./run.ts";

/**
 * Leaves only what is about some phones, up to a number of events. All stays as it is in the whole
 * run, so the causes of these events are kept too, and what became of each message, even if they are
 * about other phones.
 */
export function only(run: Run, phones: ReadonlySet<number>, limit: number): { run: Run; isCut: boolean } {
  const { count, phone, cause, label, message } = run;
  const stays = new Uint8Array(count);
  // Causes are always earlier rows, so all events that need a row were seen before it.
  for (let row = count - 1; row >= 0; row--) {
    if (!stays[row] && !phones.has(phone[row] as number)) continue;
    stays[row] = 1;
    for (const from of [cause[row] as number, label[row] as number]) if (from >= 0) stays[from] = 1;
  }
  const kept: number[] = [];
  const places = new Int32Array(count).fill(NONE);
  let isCut = false;
  for (let row = 0; row < count; row++) {
    const sent = message[row] as number;
    // A message that arrived must not look like a lost one.
    if (!stays[row] && !(sent >= 0 && sent < row && stays[sent])) continue;
    if (kept.length === limit) {
      isCut = true;
      break;
    }
    stays[row] = 1;
    places[row] = kept.length;
    kept.push(row);
  }

  const take = <T extends Float64Array | Int32Array | Int16Array | Int8Array | Uint8Array>(column: T): T => {
    const taken = new (column.constructor as new (length: number) => T)(kept.length);
    for (const [at, row] of kept.entries()) taken[at] = column[row] as number;
    return taken;
  };
  const takeRows = (column: Int32Array) => take(column).map((row) => (row >= 0 ? (places[row] as number) : row));
  return {
    isCut,
    run: {
      ...run,
      count: kept.length,
      id: take(run.id),
      cause: takeRows(cause),
      label: takeRows(label),
      time: take(run.time),
      node: take(run.node),
      peer: take(run.peer),
      kind: take(run.kind),
      interface: take(run.interface),
      name: take(run.name),
      place: take(run.place),
      phone: take(phone),
      procedure: take(run.procedure),
      message: takeRows(message),
      idle: take(run.idle),
      phones: run.phones.filter(({ node }) => phones.has(node)),
    },
  };
}
