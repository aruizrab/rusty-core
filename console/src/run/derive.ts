// What follows from the table without being in it: which node is a phone, which phone an event of
// the core is about, which procedure it belongs to, and what became of each message.
import {
  isUnderWay,
  kindNumber as kinds,
  NONE,
  NodeNames,
  OUTSIDE,
  type Phone,
  type Role,
  type Run,
  type Table,
} from "./run.ts";
import type { Glimpse } from "./source.ts";

/** What messages are for. The console works this out from names and causes. The dataset does not say it. */
export const PROCEDURES = [
  "Registration",
  "Deregistration",
  "Service request",
  "Session establishment",
  "Session release",
  "Handover",
  "Connection release",
  "Traffic",
  "gNB setup",
  "N4 association",
  "Heartbeat",
  "Misbehavior",
] as const;
type Procedure = (typeof PROCEDURES)[number];

/** Messages that begin a procedure. What they cause belongs to it, until another one begins. */
const BEGINS: Record<string, Procedure> = {
  "command Register": "Registration",
  "n1 RegistrationRequest": "Registration",
  "command Deregister": "Deregistration",
  "n1 DeregistrationRequest": "Deregistration",
  "n1 ServiceRequest": "Service request",
  "n2 Paging": "Service request",
  "command OpenSession": "Session establishment",
  "nsmf CreateSmContext": "Session establishment",
  "command CloseSession": "Session release",
  "command ReleaseSession": "Session release",
  "nsmf ReleaseSmContext": "Session release",
  "n2 PduSessionResourceReleaseCommand": "Session release",
  "radio HearsBetter": "Handover",
  "n2 HandoverRequired": "Handover",
  "xn HandoverRequest": "Handover",
  "n2 PathSwitchRequest": "Handover",
  "n2 UeContextReleaseRequest": "Connection release",
  "command Ping": "Traffic",
  "radio Data": "Traffic",
  "n3 Data": "Traffic",
  "n9 Data": "Traffic",
  "n2 NgSetupRequest": "gNB setup",
  "xn XnSetupRequest": "gNB setup",
  "n4 AssociationSetupRequest": "N4 association",
  "n4 HeartbeatRequest": "Heartbeat",
  "command Misbehave": "Misbehavior",
};

export function derive(table: Table, earlier = new Glimpses(), goesOn = false): Run {
  const marks = marksIn(table, earlier);
  const roles = rolesOf(table, marks);
  const phone = phonesOf(table, roles);
  const message = messagesOf(table, goesOn);
  return {
    ...table,
    roles,
    parts: table.nodes.map((name, node) => partOf(name, marks[node] as number)),
    outside: outsideOf(table),
    phone,
    message,
    content: contentOf(table),
    idle: idleOf(table, message),
    procedure: proceduresOf(table, roles, phone),
    phones: listPhones(table, roles, phone),
    gnbs: byName(
      table,
      roles.flatMap((role, node) => (role === "gnb" ? [node] : [])),
    ),
    goesOn,
  };
}

/** The functions of the core, and what stands for the data network. Some do nothing in a small run. */
const FUNCTIONS = new Set(["amf", "ausf", "udm", "eir", "nssf", "nsacf", "pcf", "smf", "upf", "internet"]);

// What a node does, as bits.
const ON_RADIO = 1;
const IN_NETWORK = 2;
const IS_GNB = 4;
const COMMANDS = 8;
const OBEYS = 16;
/** It is a UPF, or the gNB or SMF at the other end. */
const FORWARDS = 32;
/** It is a UPF or a server in the data network. */
const ON_N6 = 64;

/** What a message on an interface says about its sender and its receiver. */
function marksOf(on: string): [node: number, peer: number] {
  if (on === "n1" || on === "radio") return [ON_RADIO, ON_RADIO];
  if (on === "command") return [COMMANDS, OBEYS];
  if (on === "xn") return [IS_GNB, IS_GNB];
  if (on === "n3" || on === "n4" || on === "n9") return [IN_NETWORK | FORWARDS, IN_NETWORK | FORWARDS];
  if (on === "n6") return [IN_NETWORK | ON_N6, IN_NETWORK | ON_N6];
  return [IN_NETWORK, IN_NETWORK];
}

/**
 * What a function is usually called. A scenario can have several UPFs and servers with names of their own, but only one of
 * everything else.
 */
function partOf(name: string, marks: number): string {
  if (FUNCTIONS.has(name)) return name;
  if (marks & FORWARDS) return "upf";
  return marks & ON_N6 ? "internet" : name;
}

/** What events outside of the open part say about the nodes. */
export class Glimpses {
  readonly marks = new Map<string, number>();
  /** Where the start of each node is in the file. */
  readonly starts = new Map<string, number>();
  /** Whatever comes before the open part stays in memory too, so its names have the same limits. */
  readonly #names = new NodeNames();

  see({ node, peer, kind, interface: on, name, place }: Glimpse): void {
    if (kind === "started" && !this.starts.has(node)) {
      this.#names.number(node);
      this.starts.set(node, place);
    }
    if (kind !== "sent" || typeof on !== "string") return;
    const [own, other] = marksOf(on);
    this.#mark(node, name === "NgSetupRequest" ? own | IS_GNB : own);
    if (typeof peer === "string") this.#mark(peer, other);
  }

  #mark(node: string, mark: number): void {
    const known = this.marks.get(node) ?? 0;
    if ((known | mark) === known) return;
    this.#names.number(node);
    this.marks.set(node, known | mark);
  }
}

/** The table names nodes but does not say what they are. What they talk about does. */
function marksIn(table: Table, earlier: Glimpses): Uint8Array {
  const seen = Uint8Array.from(table.nodes, (name) => earlier.marks.get(name) ?? 0);
  const setup = table.names.indexOf("NgSetupRequest");
  const marks = table.interfaces.map(marksOf);
  for (let row = 0; row < table.count; row++) {
    if (table.kind[row] !== kinds.sent) continue;
    const mark = marks[table.interface[row] as number];
    if (!mark) continue;
    const node = table.node[row] as number;
    const peer = table.peer[row] as number;
    seen[node] = (seen[node] as number) | mark[0] | (table.name[row] === setup && setup !== NONE ? IS_GNB : 0);
    if (peer !== NONE) seen[peer] = (seen[peer] as number) | mark[1];
  }
  return seen;
}

function rolesOf(table: Table, marks: Uint8Array): Role[] {
  return Array.from(marks, (what, node) => {
    if (what & IS_GNB) return "gnb";
    if (what & ON_RADIO) return what & IN_NETWORK ? "gnb" : "phone";
    if (what & IN_NETWORK) return "function";
    if (what & COMMANDS) return "timeline";
    // It was told to do something and never did.
    if (what & OBEYS) return "phone";
    const name = table.nodes[node] as string;
    if (name === "timeline") return "timeline";
    // Nothing but its start is known. All gNBs connect to the core, so without the name of a function it is a phone.
    return FUNCTIONS.has(name) ? "function" : "phone";
  });
}

/** Reports of gNBs that no cause leads from to a phone, such as when all connections of a gNB are lost at once. */
export function unclearReports(run: Run): number[] {
  const rows: number[] = [];
  for (let row = 0; row < run.count; row++) {
    if (run.phone[row] === NONE && run.kind[row] === kinds.reported && run.roles[run.node[row] as number] === "gnb") {
      rows.push(row);
    }
  }
  return rows;
}

/**
 * The phone that each event is about. Only messages on the radio and events of the phone itself say
 * it. Any other event is about the phone that it led to if that is a single one, such as a packet
 * that comes from the data network. Otherwise it is about the same phone as its cause.
 */
function phonesOf({ count, kind, node, peer, cause, name, names }: Table, roles: Role[]): Int32Array {
  const phone = new Int32Array(count).fill(NONE);
  for (let row = 0; row < count; row++) {
    const own = node[row] as number;
    const other = peer[row] as number;
    if (roles[own] === "phone") phone[row] = own;
    else if (other >= 0 && roles[other] === "phone") phone[row] = other;
  }
  const several = -2;
  const later = new Int32Array(count).fill(NONE);
  for (let row = count - 1; row >= 0; row--) {
    const about = phone[row] === NONE ? later[row] : phone[row];
    const from = cause[row] as number;
    if (about === NONE || from < 0 || phone[from] !== NONE) continue;
    later[from] = later[from] === NONE || later[from] === about ? (about as number) : several;
  }
  const ofNetwork = new Set(["NgSetupRequest", "XnSetupRequest", "AssociationSetupRequest", "HeartbeatRequest"]);
  const isOfNetwork = names.map((text) => ofNetwork.has(text));
  // Nor are the timers after which they do.
  const isForNetwork = new Uint8Array(count);
  for (let row = 0; row < count; row++) {
    const timer = cause[row] as number;
    if (kind[row] !== kinds.sent || !isOfNetwork[name[row] as number]) continue;
    if (timer < 0 || kind[timer] !== kinds.timer_expired) continue;
    isForNetwork[timer] = 1;
    if ((cause[timer] as number) >= 0) isForNetwork[cause[timer] as number] = 1;
  }
  for (let row = 0; row < count; row++) {
    // A start is about the node, and a measurement about more than its cause. What nodes agree on
    // among themselves is about no phone, even if one made them notice that they have to.
    if (phone[row] !== NONE || kind[row] === kinds.started || kind[row] === kinds.measured) continue;
    if (isForNetwork[row] || (kind[row] === kinds.sent && isOfNetwork[name[row] as number])) continue;
    const from = cause[row] as number;
    if ((later[row] as number) >= 0) phone[row] = later[row] as number;
    else if (from >= 0) phone[row] = phone[from] as number;
  }
  return phone;
}

function proceduresOf(table: Table, roles: Role[], phone: Int32Array): Int8Array {
  const { count, kind, name, node, cause, interfaces, names } = table;
  const width = names.length + 1;
  // Few pairs of an interface and a name begin something, and a table can have very many.
  const begins = new Map<number, number>();
  for (const [message, procedure] of Object.entries(BEGINS)) {
    const [on, called] = message.split(" ") as [string, string];
    const place = interfaces.indexOf(on) * width + names.indexOf(called);
    if (interfaces.includes(on) && names.includes(called)) begins.set(place, PROCEDURES.indexOf(procedure));
  }
  const n1 = interfaces.indexOf("n1");
  const carriers = [names.indexOf("UplinkNasTransport"), names.indexOf("InitialUeMessage")];
  const found = new Int8Array(count).fill(NONE);
  for (let row = 0; row < count; row++) {
    if (kind[row] !== kinds.sent || table.interface[row] === NONE || name[row] === NONE) continue;
    const procedure = begins.get((table.interface[row] as number) * width + (name[row] as number));
    if (procedure === undefined) continue;
    found[row] = procedure;
    // A message that cannot be read has no name, and a timer does not say what for. What they lead to does.
    for (let from = cause[row] as number; from >= 0; from = cause[from] as number) {
      const hasNoName = table.interface[from] === n1 && n1 !== NONE && name[from] === NONE;
      const carries = name[from] !== NONE && carriers.includes(name[from] as number);
      if (found[from] !== NONE || !(hasNoName || carries || kind[from] === kinds.timer_expired)) break;
      found[from] = procedure;
      if (kind[from] === kinds.timer_expired || roles[node[from] as number] === "phone") break;
    }
  }
  for (let row = 0; row < count; row++) {
    const from = cause[row] as number;
    if (found[row] !== NONE || from < 0) continue;
    // What one phone does can end something of another, which is not a part of the same procedure.
    if (phone[from] === NONE || phone[from] === phone[row]) found[row] = found[from] as number;
  }
  return found;
}

function messagesOf({ count, kind, cause, name, names }: Table, goesOn: boolean): Int32Array {
  const message = new Int32Array(count).fill(NONE);
  const isGone = new Uint8Array(count);
  const dropped = names.indexOf("Dropped");
  const returned = names.indexOf("Returned");
  for (let row = 0; row < count; row++) {
    if (kind[row] !== kinds.received && kind[row] !== kinds.lost && !isUnderWay(kind[row])) continue;
    const from = cause[row] as number;
    // What strikes a node has no cause.
    if (from === OUTSIDE && isUnderWay(kind[row])) message[row] = OUTSIDE;
    if (from < 0) continue;
    const sent = kind[from] === kinds.sent ? from : isUnderWay(kind[from]) ? (message[from] as number) : NONE;
    // What a limit gives back does not arrive. What comes next is another message, to the one that sent it.
    if (sent !== NONE && kind[row] === kinds.limit && name[row] === returned) {
      isGone[sent] = 1;
      continue;
    }
    message[row] = sent;
    if (sent !== NONE && kind[row] === kinds.received && message[sent] === NONE) message[sent] = row;
    // A limit can drop a part of a message.
    const ends = kind[row] === kinds.lost || (kind[row] !== kinds.limit && name[row] === dropped);
    if (sent !== NONE && ends) isGone[sent] = 1;
  }
  for (let row = 0; goesOn && row < count; row++) {
    if (kind[row] === kinds.sent && message[row] === NONE && !isGone[row]) message[row] = OUTSIDE;
  }
  return message;
}

/** Where the content of each event is. For an arrival whose message was sent before the first row, nobody knows. */
function contentOf({ count, kind, cause, name, names, place }: Table): Float64Array {
  const content = place.slice();
  const own = [names.indexOf("Changed"), names.indexOf("Returned")];
  for (let row = 0; row < count; row++) {
    if (kind[row] !== kinds.received && kind[row] !== kinds.lost) continue;
    let from = cause[row] as number;
    while (from >= 0 && isUnderWay(kind[from]) && !own.includes(name[from] as number)) from = cause[from] as number;
    if (from !== NONE) content[row] = from >= 0 ? (place[from] as number) : OUTSIDE;
  }
  return content;
}

function outsideOf({ nodes, node }: Table): boolean[] {
  const acts = new Uint8Array(nodes.length);
  for (const number of node) acts[number] = 1;
  return Array.from(acts, (does) => does === 0);
}

function idleOf({ count, kind, cause }: Table, message: Int32Array): Uint8Array {
  const led = new Uint8Array(count);
  for (const from of cause) if (from >= 0) led[from] = 1;
  return Uint8Array.from(message, (arrival, row) =>
    kind[row] === kinds.sent && arrival >= 0 && !led[arrival] ? 1 : 0,
  );
}

export function listPhones(
  { count, kind, nodes }: Pick<Table, "count" | "kind" | "nodes">,
  roles: Role[],
  about: Int32Array,
): Phone[] {
  const messages = new Uint32Array(nodes.length);
  const faults = new Uint32Array(nodes.length);
  for (let row = 0; row < count; row++) {
    const phone = about[row] as number;
    if (phone === NONE) continue;
    if (kind[row] === kinds.sent) messages[phone] = (messages[phone] as number) + 1;
    if (kind[row] === kinds.fault) faults[phone] = (faults[phone] as number) + 1;
  }
  return byName(
    { nodes },
    roles.flatMap((role, node) => (role === "phone" ? [node] : [])),
  ).map((node) => ({ node, messages: messages[node] as number, faults: faults[node] as number }));
}

/** Sorts nodes as people count: `gnb-2` comes before `gnb-10`. */
function byName({ nodes }: Pick<Table, "nodes">, some: number[]): number[] {
  const { compare } = new Intl.Collator("en", { numeric: true });
  return some.sort((a, b) => compare(nodes[a] as string, nodes[b] as string));
}
