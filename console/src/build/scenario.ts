// Changes a scenario file as people do by hand: only the lines that a change is about become different, and
// comments stay. Everything here takes the text of a file and gives a new one, so the text is all that there is.
// docs/scenarios.md describes the format.
import {
  type Document,
  isMap,
  isNode,
  isPair,
  isScalar,
  isSeq,
  LineCounter,
  type Node,
  parseDocument,
  Scalar,
  YAMLMap,
  YAMLSeq,
} from "yaml";

/** What people place on the canvas, with the section that it is in. */
export type Kind = "gnbs" | "phones" | "groups";

export interface Element {
  readonly kind: Kind;
  readonly name: string;
  /** The gNBs that it connects to. Some of them may not exist. */
  readonly gnbs: readonly string[];
  /** How many phones this is. */
  readonly count: number;
  /** In meters, only of a gNB. */
  readonly position?: Position;
}

export interface Position {
  readonly x: number;
  readonly y: number;
}

/** A change that is not possible, in words for people. */
export class Refusal extends Error {}

const KINDS: readonly Kind[] = ["gnbs", "phones", "groups"];
const NAME = /^[a-z0-9-]{1,63}$/;
/** What the core and the network already have. */
const TAKEN = new Set(["amf", "ausf", "udm", "smf", "upf", "nssf", "pcf", "internet", "timeline"]);

/** A network without gNBs and phones. */
export const EMPTY = `format: 2
seed: 1

network:
  plmn: 999-70 # Country code 999 is for internal use, so it matches no operator.
  slices: ["1"]

gnbs: {}

phones: {}

timeline: {}

capture:
  interfaces: [n1, n2, n3, n4]
  export_keys: true

stop:
  at: 30s
`;

/** All gNBs, phones and groups in the order of the file. */
export function elementsOf(text: string): Element[] {
  const file = open(text);
  return KINDS.flatMap((kind) => entries(file, kind).map(([name, node]) => elementOf(kind, name, node)));
}

/** If the phones hear the gNBs by where these are, and not by what the file connects. */
export function hasRadio(text: string): boolean {
  return open(text).has("radio");
}

/** The element that a line of the file is about, counted from 1 as in the errors of the core. A step is about who does it. */
export function elementAt(text: string, line: number): { kind: Kind; name: string } | undefined {
  const lines = new LineCounter();
  const file = open(text, lines);
  const lineOf = (place: number | undefined) => (place === undefined ? Number.NaN : lines.linePos(place).line);
  const isHere = ([, node, key]: Entry) => line >= lineOf(key.range?.[0]) && line <= lineOf(endOf(node ?? key));
  for (const kind of KINDS) {
    const [name] = entries(file, kind).find(isHere) ?? [];
    if (name !== undefined) return { kind, name };
  }
  const [, step] = entries(file, "timeline").find(isHere) ?? [];
  const who = wordOf(step, "who");
  if (who === undefined) return undefined;
  const isWho = ({ kind, name }: Element) => name === who || (kind === "groups" && numberIn(who, name) !== undefined);
  const element = elementsOf(text).find(isWho);
  return element && { kind: element.kind, name: element.name };
}

/** A new gNB in the same tracking area as the last one. */
export function addGnb(text: string, position?: Position): { text: string; name: string } {
  return change(text, (file) => {
    const name = freeName(file, "gnb");
    const others = entries(file, "gnbs").map(([, node]) => node);
    const ids = new Set(others.map((node) => Number.parseInt(wordOf(node, "id") ?? "", 16)));
    let id = 1;
    while (ids.has(id)) id++;
    const gnb = map({
      id: plain(`${id.toString(16).toUpperCase().padStart(6, "0")}/24`),
      tracking_area: quoted(wordOf(others.at(-1), "tracking_area") ?? "000001"),
    });
    if (file.has("radio")) gnb.set(plain("position"), place(position ?? { x: 0, y: 0 }));
    add(file, "gnbs", name, gnb);
    return name;
  });
}

/** A new phone that registers after one second. */
export function addPhone(text: string, gnb: string): { text: string; name: string } {
  return change(text, (file) => {
    const name = freeName(file, "phone");
    add(file, "phones", name, map({ supi: plain(freeSupi(file, 1)), gnb: plain(known(file, gnb)) }));
    addStart(file, name, 1);
    return name;
  });
}

/** A new group whose phones register within a few seconds. */
export function addGroup(text: string, gnbs: readonly string[], count: number): { text: string; name: string } {
  return change(text, (file) => {
    if (!Number.isInteger(count) || count < 1) throw new Refusal("A group needs at least one phone.");
    if (gnbs.length === 0) throw new Refusal("A group needs a gNB.");
    const name = freeName(file, "group");
    const group = map({
      count: plain(String(count)),
      first_supi: plain(freeSupi(file, count)),
      gnbs: list(gnbs.map((gnb) => known(file, gnb))),
    });
    add(file, "groups", name, group);
    addStart(file, name, count);
    return name;
  });
}

/** Connects a phone to this gNB instead of its own, or a group to this one too. */
export function connect(text: string, name: string, gnb: string): string {
  return edit(text, (file) => {
    const { kind, node } = find(file, name);
    known(file, gnb);
    if (kind === "phones") setWord(node, "gnb", gnb);
    else if (kind === "groups") {
      const gnbs = node.get("gnbs", true);
      if (!isSeq(gnbs)) node.set(plain("gnbs"), list([gnb]));
      else if (!gnbs.items.some((one) => wordIn(one) === gnb)) gnbs.add(plain(gnb));
    } else throw new Refusal("Only phones and groups connect to a gNB.");
  });
}

/** Takes one of several gNBs from a group. */
export function disconnect(text: string, name: string, gnb: string): string {
  return edit(text, (file) => {
    const { kind, node } = find(file, name);
    const gnbs = kind === "groups" ? node.get("gnbs", true) : undefined;
    if (!isSeq(gnbs) || gnbs.items.length < 2)
      throw new Refusal(`${name} needs a gNB. Connect it to another one first.`);
    without(gnbs, gnb);
  });
}

/** Puts a gNB somewhere else, which only the section `radio` knows. */
export function move(text: string, name: string, position: Position): string {
  return edit(text, (file) => {
    const { kind, node } = find(file, name);
    if (kind !== "gnbs" || !file.has("radio")) throw new Refusal(`The file does not say where ${name} is.`);
    const before = node.get("position", true);
    if (!isMap(before)) node.set(plain("position"), place(position));
    else for (const axis of ["x", "y"] as const) setWord(before, axis, String(Math.round(position[axis])));
  });
}

/** Changes a name everywhere. */
export function rename(text: string, before: string, after: string): string {
  return edit(text, (file) => {
    const { kind, node } = find(file, before);
    if (before === after) return;
    if (!NAME.test(after)) throw new Refusal("A name has 1 to 63 lowercase letters, digits and hyphens.");
    if (isTaken(file, after, kind === "groups" ? elementOf(kind, before, node).count : 0))
      throw new Refusal(`Something else is called ${after} already.`);
    const key = entries(file, kind).find(([name]) => name === before)?.[2] as Scalar;
    key.value = after;
    for (const word of namesIn(file)) {
      const name = String(word.value);
      if (name === before) word.value = after;
      else if (kind === "groups" && numberIn(name, before) !== undefined)
        word.value = after + name.slice(before.length);
    }
  });
}

/**
 * Takes something away, with the steps that are only about it. Phones of a gNB stay, and those that only had
 * this one still name it: they have to be connected again before the network can run.
 */
export function remove(text: string, name: string): string {
  return edit(text, (file) => {
    const { kind } = find(file, name);
    const isGone = (word: string | undefined) =>
      word === name || (kind === "groups" && word !== undefined && numberIn(word, name) !== undefined);
    take(file, kind, name);
    for (const [step, node] of entries(file, "timeline")) {
      const who = node?.get("who", true);
      const ends = isMap(who) ? [wordOf(who, "from"), wordOf(who, "to")] : [wordIn(who)];
      if (ends.some(isGone)) take(file, "timeline", step);
    }
    if (kind !== "gnbs") return;
    for (const [, node] of entries(file, "groups")) {
      const gnbs = node?.get("gnbs", true);
      if (isSeq(gnbs) && gnbs.items.length > 1) without(gnbs, name);
    }
    for (const [, node] of entries(file, "gnbs")) {
      const xn = node?.get("xn", true);
      if (isSeq(xn)) without(xn, name);
    }
  });
}

/** The text of a file with all that it was before, to go back. */
export class History {
  readonly #texts: string[];
  #at = 0;

  constructor(text: string) {
    this.#texts = [text];
  }

  get text(): string {
    return this.#texts[this.#at] as string;
  }

  get canUndo(): boolean {
    return this.#at > 0;
  }

  get canRedo(): boolean {
    return this.#at < this.#texts.length - 1;
  }

  /** What was undone before is gone then. */
  change(text: string): void {
    if (text === this.text) return;
    this.#texts.splice(this.#at + 1, Number.POSITIVE_INFINITY, text);
    if (this.#texts.length > MOST_CHANGES) this.#texts.shift();
    this.#at = this.#texts.length - 1;
  }

  undo(): void {
    if (this.canUndo) this.#at--;
  }

  redo(): void {
    if (this.canRedo) this.#at++;
  }
}

/** Of a large file, each text can have a megabyte. */
const MOST_CHANGES = 100;

/** Reads every word as text, because `000001` is no number here. */
function open(text: string, lineCounter?: LineCounter): Document {
  const file = parseDocument(text, { schema: "failsafe", ...(lineCounter && { lineCounter }) });
  const [error] = file.errors;
  if (error) throw new Refusal(`This is not a scenario file: ${error.message}`);
  if (!isMap(file.contents)) throw new Refusal("This is not a scenario file.");
  return file;
}

function change<T>(text: string, work: (file: Document) => T): { text: string; name: T } {
  const file = open(text);
  const name = work(file);
  // Nothing is folded or spaced in another way than people wrote it.
  return { text: file.toString({ lineWidth: 0, flowCollectionPadding: false }), name };
}

const edit = (text: string, work: (file: Document) => void) => change(text, work).text;

type Entry = [name: string, node: YAMLMap | undefined, key: Scalar];

/** What a section maps names to. A value that is no map belongs to a file that the core refuses. */
function entries(file: Document, section: Kind | "timeline"): Entry[] {
  const map = file.get(section, true);
  if (!isMap(map)) return [];
  return map.items.flatMap(({ key, value }): Entry[] =>
    isScalar(key) ? [[String(key.value), isMap(value) ? value : undefined, key]] : [],
  );
}

function elementOf(kind: Kind, name: string, node: YAMLMap | undefined): Element {
  const gnbs = node?.get("gnbs", true);
  const at = node?.get("position", true);
  const [x, y] = [Number(wordOf(at, "x") ?? Number.NaN), Number(wordOf(at, "y") ?? Number.NaN)];
  return {
    kind,
    name,
    gnbs: [wordOf(node, "gnb"), ...(isSeq(gnbs) ? gnbs.items.map(wordIn) : [])].filter((one) => one !== undefined),
    count: kind === "groups" ? Number(wordOf(node, "count")) || 0 : 1,
    ...(kind === "gnbs" && Number.isFinite(x) && Number.isFinite(y) && { position: { x, y } }),
  };
}

function find(file: Document, name: string): { kind: Kind; node: YAMLMap } {
  for (const kind of KINDS) {
    const [, node] = entries(file, kind).find(([one]) => one === name) ?? [];
    if (node) return { kind, node };
  }
  throw new Refusal(`Nothing in the file is called ${name}.`);
}

function known(file: Document, gnb: string): string {
  if (!entries(file, "gnbs").some(([name]) => name === gnb)) throw new Refusal(`No gNB is called ${gnb}.`);
  return gnb;
}

/** The number of a phone in a group, if its name is that of the group with a number behind it. */
function numberIn(name: string, group: string): number | undefined {
  const number = name.startsWith(`${group}-`) ? name.slice(group.length + 1) : "";
  return /^[1-9]\d*$/.test(number) ? Number(number) : undefined;
}

/** If something with this name, or one of the `count` phones of a group with it, would be called like something else. */
function isTaken(file: Document, name: string, count = 0): boolean {
  if (TAKEN.has(name)) return true;
  const isIn = (one: string, group: string, many: number) => (numberIn(one, group) ?? Number.POSITIVE_INFINITY) <= many;
  return KINDS.some((kind) =>
    entries(file, kind).some(
      ([one, node]) =>
        one === name ||
        isIn(one, name, count) ||
        (kind === "groups" && isIn(name, one, elementOf(kind, one, node).count)),
    ),
  );
}

function freeName(file: Document, start: string): string {
  // A group with this name can have very many phones, and a file that the core refuses any number of them.
  const [, group] = entries(file, "groups").find(([name]) => name === start) ?? [];
  let number = group ? elementOf("groups", start, group).count + 1 : 1;
  while (isTaken(file, `${start}-${number}`)) number++;
  return `${start}-${number}`;
}

/** The first of `count` identities in a row that nobody has, behind all others. */
function freeSupi(file: Document, count: number): string {
  const plmn = wordOf(file.get("network", true), "plmn")?.replace("-", "");
  if (!plmn || !/^\d{5,6}$/.test(plmn)) throw new Refusal("The network needs a PLMN first, such as 999-70.");
  const digits = 15 - plmn.length;
  let last = 0;
  for (const kind of ["phones", "groups"] as const) {
    for (const [, node] of entries(file, kind)) {
      const supi = wordOf(node, kind === "phones" ? "supi" : "first_supi")?.replace("imsi-", "");
      const many = kind === "groups" ? Number(wordOf(node, "count")) || 1 : 1;
      if (supi?.startsWith(plmn) && supi.length === 15)
        last = Math.max(last, Number(supi.slice(plmn.length)) + many - 1);
    }
  }
  const first = String(last + 1);
  if (String(last + count).length > digits)
    throw new Refusal("No identities are left behind those of the other phones.");
  return `imsi-${plmn}${first.padStart(digits, "0")}`;
}

/** Without a step, phones stay off. Those of a group come one after the other, if the run is long enough for that. */
function addStart(file: Document, name: string, count: number): void {
  const steps = new Set(entries(file, "timeline").map(([step]) => step));
  // The name of a step can be as long as that of a phone.
  let step = `${name}-registers`.slice(-63);
  for (let number = 2; steps.has(step); number++) step = `${name}-registers-${number}`.slice(-63);
  const isLong = secondsOf(wordOf(file.get("stop", true), "at")) >= 10;
  const what = map({
    at: plain(isLong ? "1s" : "0s"),
    who: plain(name),
    do: plain("register"),
    ...(isLong && count > 1 && { over: plain("5s") }),
  });
  what.flow = true;
  add(file, "timeline", step, what);
}

const UNITS: Record<string, number> = { ns: 1e-9, us: 1e-6, ms: 1e-3, s: 1, min: 60, h: 3600 };

function secondsOf(time: string | undefined): number {
  const [, digits, unit] = time?.match(/^(\d+)(ns|us|ms|s|min|h)$/) ?? [];
  return Number(digits ?? 0) * (UNITS[unit ?? ""] ?? 0);
}

function add(file: Document, section: Kind | "timeline", name: string, node: YAMLMap): void {
  let all = file.get(section, true);
  if (!isMap(all)) {
    all = new YAMLMap();
    file.set(plain(section), all);
  }
  const { items } = all as YAMLMap;
  // "{}" is how a file says that there is nothing, and not how it lists something.
  if (items.length === 0) (all as YAMLMap).flow = false;
  (all as YAMLMap).add({ key: plain(name), value: node } as never);
}

function take(file: Document, section: Kind | "timeline", name: string): void {
  const all = file.get(section, true) as YAMLMap;
  all.delete(name);
  if (all.items.length > 0) return;
  // This section may be absent, and the others may not.
  if (section === "groups") file.delete(section);
  else all.flow = true;
}

function without(all: YAMLSeq, name: string): void {
  all.items = all.items.filter((one) => wordIn(one) !== name);
}

/** Every place that names a gNB, phone or group, except where it is described. */
function namesIn(file: Document): Scalar[] {
  const found: unknown[] = [];
  for (const kind of KINDS) {
    for (const [, node] of entries(file, kind)) {
      found.push(node?.get("gnb", true));
      for (const key of ["gnbs", "xn"]) {
        const all = node?.get(key, true);
        if (isSeq(all)) found.push(...all.items);
      }
    }
  }
  for (const [, node] of entries(file, "timeline")) {
    const who = node?.get("who", true);
    if (isMap(who)) found.push(who.get("from", true), who.get("to", true));
    else found.push(who);
  }
  return found.filter((one): one is Scalar => isScalar(one));
}

/** Where its last word ends. The range of a list goes on until the next one starts, with the comments between. */
function endOf(node: unknown): number | undefined {
  if (!isNode(node)) return undefined;
  if ((isMap(node) || isSeq(node)) && !node.flow) {
    const last = node.items.at(-1);
    return isPair(last) ? (endOf(last.value) ?? endOf(last.key)) : endOf(last);
  }
  return node.range?.[1];
}

const wordIn = (node: unknown) => (isScalar(node) ? String(node.value) : undefined);
const wordOf = (node: unknown, key: string) => (isMap(node) ? wordIn(node.get(key, true)) : undefined);

/** Keeps the comment behind the word. */
function setWord(node: YAMLMap, key: string, word: string): void {
  const before = node.get(key, true);
  if (isScalar(before)) before.value = word;
  else node.set(plain(key), plain(word));
}

function plain(word: string): Scalar {
  const scalar = new Scalar(word);
  scalar.type = Scalar.PLAIN;
  return scalar;
}

/** For words of digits, which other programs would take for a number. */
function quoted(word: string): Scalar {
  const scalar = new Scalar(word);
  scalar.type = Scalar.QUOTE_DOUBLE;
  return scalar;
}

function map(values: Record<string, Node>): YAMLMap {
  const made = new YAMLMap();
  for (const [key, value] of Object.entries(values)) made.set(plain(key), value);
  return made;
}

function list(words: readonly string[]): YAMLSeq {
  const made = new YAMLSeq();
  made.flow = true;
  for (const word of words) made.add(plain(word));
  return made;
}

function place({ x, y }: Position): YAMLMap {
  const made = map({ x: plain(String(Math.round(x))), y: plain(String(Math.round(y))) });
  made.flow = true;
  return made;
}
