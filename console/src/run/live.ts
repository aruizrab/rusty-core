// The events of a run that goes on, in the memory of the worker, in place of a table file.
import { fromBinary } from "@bufbuild/protobuf";
import { type Event, StreamEventsResponseSchema } from "../generated/rusty_core/control/v1alpha1/control_pb.js";
import type { Row } from "./run.ts";
import type { Content, Source, Span, Take } from "./source.ts";

/** What came with an answer of the core. */
export interface Appended {
  /** How many events there were in the run until now, those that were dropped too. */
  cursor: number;
  dropped: number;
}

export class LiveSource implements Source {
  readonly format = "Live";
  readonly isExact = true;
  /** If more events can come. */
  goesOn = true;
  readonly #events: Event[] = [];

  get events(): number {
    return this.#events.length;
  }

  get end(): number {
    return Number(this.#events.at(-1)?.timeNs ?? 0);
  }

  /** Takes the octets of a `StreamEventsResponse`. */
  append(answer: Uint8Array): Appended {
    const { events, cursor, dropped } = fromBinary(StreamEventsResponseSchema, answer);
    for (const event of events) this.#events.push(event);
    return { cursor: Number(cursor), dropped: Number(dropped) };
  }

  async read(span: Span, take: Take, progress: (share: number) => void): Promise<{ isCutShort: boolean }> {
    for (const [place, event] of this.#events.entries()) {
      const row = rowOf(event, place);
      if (row.time > span.to) break;
      if (row.time < span.from) take.before(row);
      else if (!take.add(row)) break;
    }
    progress(1);
    return { isCutShort: false };
  }

  async content(place: number): Promise<Content> {
    const { id, cause, label, timer, expiresNs, octets, data } = this.#at(place);
    return {
      id: String(id),
      ...(cause !== undefined && { cause: String(cause) }),
      ...(label !== undefined && { label: String(label) }),
      ...(timer !== undefined && { timer: String(timer) }),
      ...(expiresNs !== undefined && { expires: String(expiresNs) }),
      ...(octets && { octets }),
      ...(data !== undefined && { data }),
    };
  }

  async data(places: number[]): Promise<(string | undefined)[]> {
    return places.map((place) => this.#at(place).data);
  }

  async octets(places: number[]): Promise<(Uint8Array | undefined)[]> {
    return places.map((place) => this.#at(place).octets);
  }

  #at(place: number): Event {
    const event = this.#events[place];
    if (!event) throw new Error("There is no such event.");
    return event;
  }
}

function rowOf({ id, cause, label, timeNs, node, peer, kind, interface: on, name }: Event, place: number): Row {
  return {
    id: Number(id),
    cause: cause === undefined ? undefined : Number(cause),
    label: label === undefined ? undefined : Number(label),
    time: Number(timeNs),
    node,
    peer,
    kind,
    interface: on,
    name,
    place,
  };
}
