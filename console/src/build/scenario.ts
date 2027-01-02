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
  type Pair,
  parseDocument,
  Scalar,
  visit,
  YAMLMap,
  YAMLSeq,
} from "yaml";

import { keepLayout, linesGone, styleOf } from "./layout.ts";

/** What people place on the canvas, with the section that it is in. */
export type Kind = "gnbs" | "phones" | "groups" | "upfs";

export interface Piece {
  readonly kind: Kind;
  readonly name: string;
  /** The gNBs that it connects to. Some of them may not exist. A UPF that names none has all of them here. */
  readonly gnbs: readonly string[];
  /** How many phones this is. */
  readonly count: number;
  /** In meters. If it has a `ground`, this is the middle of that. Without `radio`, nothing has one. */
  readonly position?: Position;
  /** Where a phone or the phones of a group are, if not at one point: two corners of an area, or the points of a way. */
  readonly ground?: { readonly is: "area" | "points"; readonly places: readonly Position[] };
}

export interface Position {
  readonly x: number;
  readonly y: number;
}

/** What a phone or group does at some time. */
export interface Step {
  readonly name: string;
  readonly who: string;
  /** As in the file, such as `2s`. Empty if it does not begin at one time. */
  readonly at: string;
  /** When it begins instead. */
  readonly start?: string;
  readonly does: string;
}

/** What the canvas offers, the last for gNBs and UPFs and the others for phones and groups, with the end of the name that such a step gets. */
const ACTIONS = {
  register: "registers",
  open_session: "connects",
  ping: "pings",
  close_session: "disconnects",
  deregister: "leaves",
  switch_off: "switches-off",
  vanish: "vanishes",
  restart: "restarts",
} as const;
export type Action = keyof typeof ACTIONS;

/** A change that is not possible, in words for people. */
export class Refusal extends Error {}

const KINDS: readonly Kind[] = ["gnbs", "phones", "groups", "upfs"];
/** Those that connect to gNBs over the air. */
const USERS = ["phones", "groups"] as const;
/** Those that are a section of the file. */
const PLACED = KINDS.filter((kind) => kind !== "upfs");
/** The UPF of a network that lists none. */
const ONLY_UPF = "upf";
const NAME = /^[a-z0-9-]{1,63}$/;
/** Names that YAML takes for a number, a date or another value if they have no quotes. Some of them only in its older version. */
const NEEDS_QUOTES = /^(-.*|\d[\d-]*(e-?\d+)?|0[xob][\da-f]+|true|false|null|yes|no|on|off|y|n)$/;
/** How far the phones of a new group are from its middle in each direction, in meters. */
const AROUND = 100;
/** What the core and the network already have. */
const TAKEN = new Set(["amf", "ausf", "udm", "smf", "upf", "nssf", "nsacf", "pcf", "eir", "internet", "timeline"]);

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

/** A function that forwards the packets of phones. What is not there says that it reaches everything. */
export interface Upf {
  readonly name: string;
  readonly gnbs?: readonly string[];
  readonly servers?: readonly string[];
}

/** What is behind the gNBs. */
export interface Core {
  /** All functions but the UPFs. */
  readonly functions: readonly string[];
  readonly upfs: readonly Upf[];
  /** The hosts in the data network. */
  readonly servers: readonly string[];
}

/** What a file says, for a drawing of it. */
export interface Content {
  /** All gNBs, phones and groups in the order of the file. */
  readonly pieces: Piece[];
  /** If the phones hear the gNBs by where these are, and not by what the file connects. */
  readonly hasRadio: boolean;
  /** What single phones and whole groups do, one after the other. */
  readonly steps: Step[];
  /** When the run ends, as in the file. */
  readonly end: string;
  readonly core: Core;
  /** The piece that a line is about, counted from 1 as in the errors of the core. A step is about who does it. */
  pieceAt(line: number): Piece | undefined;
}

export function read(text: string): Content {
  const lines = new LineCounter();
  const file = open(text, lines);
  const upfs = upfsOf(file);
  const all = entries(file, "gnbs").map(([name]) => name);
  const pieces = [
    ...PLACED.flatMap((kind) => entries(file, kind).map(([name, node]) => pieceOf(kind, name, node))),
    ...upfs.map(({ name, gnbs = all }): Piece => ({ kind: "upfs", name, gnbs, count: 1 })),
  ];
  const network = file.get("network", true);
  const extra = ["nssf", "nsacf", "pcf", "eir"].filter((name) => isMap(network) && network.has(name));
  const lineOf = (place: number | undefined) => (place === undefined ? Number.NaN : lines.linePos(place).line);
  return {
    pieces,
    hasRadio: file.has("radio"),
    steps: entries(file, "timeline")
      .flatMap(([name, node]) => {
        const [who, at, does] = [wordOf(node, "who"), wordOf(node, "at"), wordOf(node, "do")];
        const start = startOf(node);
        return who === undefined ? [] : [{ name, who, at: at ?? "", ...(start && { start }), does: does ?? "" }];
      })
      .sort((a, b) => Number(!!a.start) - Number(!!b.start) || secondsOf(a.at) - secondsOf(b.at)),
    end: wordOf(file.get("stop", true), "at") ?? "",
    core: {
      functions: ["ausf", "udm", "amf", "smf", ...extra],
      upfs,
      servers: ["internet", ...entries(file, "servers").map(([name]) => name)],
    },
    pieceAt(line) {
      const isHere = ([, node, key]: Entry) => line >= lineOf(key.range?.[0]) && line <= lineOf(endOf(node ?? key));
      for (const kind of KINDS) {
        const [name] = entries(file, kind).find(isHere) ?? [];
        if (name !== undefined) return pieces.find((piece) => piece.kind === kind && piece.name === name);
      }
      const [, step] = entries(file, "timeline").find(isHere) ?? [];
      const who = wordOf(step, "who");
      if (who === undefined) return undefined;
      return pieces.find(({ kind, name }) => name === who || (kind === "groups" && numberIn(who, name) !== undefined));
    },
  };
}

/** A new gNB in the same tracking area as the last one. Where the radio decides, whoever can use all others can use it too. */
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
    const before = entries(file, "gnbs").map(([one]) => one);
    for (const kind of USERS) {
      for (const [user, node] of entries(file, kind)) {
        const { gnbs, position } = pieceOf(kind, user, node);
        const all = node?.get("gnbs", true);
        if (position && isSeq(all) && before.every((one) => gnbs.includes(one))) all.add(named(name));
      }
    }
    add(file, "gnbs", name, gnb);
    return name;
  });
}

/** A new UPF, which reaches every gNB and server. */
export function addUpf(text: string): { text: string; name: string } {
  return change(text, (file) => {
    const upfs = listUpfs(file);
    const name = freeName(file, "upf");
    upfs.add({ key: named(name), value: map({}) } as never);
    return name;
  });
}

/** A new phone that registers after one second. */
export function addPhone(text: string, gnb: string): { text: string; name: string } {
  return change(text, (file) => {
    const name = freeName(file, "phone");
    add(file, "phones", name, map({ supi: plain(freeSupi(file, 1)), gnb: named(known(file, gnb)) }));
    addStart(file, name, 1);
    return name;
  });
}

/** A new phone at a place, for a file with `radio`. */
export function addPlaced(text: string, gnbs: readonly string[], position: Position): { text: string; name: string } {
  return change(text, (file) => {
    if (gnbs.length === 0) throw new Refusal("A phone needs a gNB.");
    const name = freeName(file, "phone");
    const all = list(gnbs.map((gnb) => known(file, gnb)));
    add(file, "phones", name, map({ supi: plain(freeSupi(file, 1)), gnbs: all, position: place(position) }));
    addStart(file, name, 1);
    return name;
  });
}

/** A new group whose phones register within a few seconds. With a position, they stand around it. */
export function addGroup(
  text: string,
  gnbs: readonly string[],
  count: number,
  position?: Position,
): { text: string; name: string } {
  return change(text, (file) => {
    if (!Number.isInteger(count) || count < 1) throw new Refusal("A group needs at least one phone.");
    if (gnbs.length === 0) throw new Refusal("A group needs a gNB.");
    const name = freeName(file, "group");
    const group = map({
      count: plain(String(count)),
      first_supi: plain(freeSupi(file, count)),
      gnbs: list(gnbs.map((gnb) => known(file, gnb))),
    });
    if (position) group.set(plain("area"), areaAround(position, AROUND));
    add(file, "groups", name, group);
    addStart(file, name, count);
    return name;
  });
}

/** Connects a phone to this gNB instead of its own, or one with a place, a group or UPF to this one too. */
export function connect(text: string, name: string, gnb: string): string {
  return edit(text, (file) => {
    const { kind, node } = find(file, name);
    known(file, gnb);
    const [own, gnbs] = [node.get("gnb", true), node.get("gnbs", true)];
    if (kind === "phones" && !pieceOf(kind, name, node).position) {
      if (isSeq(gnbs)) gnbs.items = [named(gnb)];
      else if (isScalar(own)) write(own, gnb);
      else node.set(plain("gnb"), named(gnb));
    } else if (kind === "phones" && isScalar(own)) {
      if (wordIn(own) === gnb) return;
      const pair = node.items.find(({ key }) => wordIn(key) === "gnb") as Pair;
      const both = list([String(own.value), gnb]);
      both.comment = own.comment ?? null;
      [pair.key, pair.value] = [plain("gnbs"), both];
    } else if (kind === "phones" || kind === "groups") {
      if (!isSeq(gnbs)) node.set(plain("gnbs"), list([gnb]));
      else if (!gnbs.items.some((one) => wordIn(one) === gnb)) gnbs.add(named(gnb));
    } else if (kind === "upfs") {
      if (!isSeq(gnbs)) return;
      if (!gnbs.items.some((one) => wordIn(one) === gnb)) gnbs.add(named(gnb));
      // One that reaches all of them does so with those that come later too.
      const reached = new Set(gnbs.items.map(wordIn));
      if (entries(file, "gnbs").every(([name]) => reached.has(name))) node.delete("gnbs");
    } else throw new Refusal("A gNB does not connect to another one here.");
  });
}

/** Takes one of several gNBs from a phone, group or UPF. */
export function disconnect(text: string, name: string, gnb: string): string {
  return edit(text, (file) => {
    const { kind, node } = find(file, name);
    if (kind === "upfs" && !isSeq(node.get("gnbs", true)))
      node.set(plain("gnbs"), list(entries(file, "gnbs").map(([one]) => one)));
    const gnbs = kind === "gnbs" ? undefined : node.get("gnbs", true);
    if (!isSeq(gnbs) || gnbs.items.length < 2)
      throw new Refusal(`${name} needs a gNB. Connect it to another one first.`);
    without(gnbs, gnb);
  });
}

/** Puts a gNB, a phone or the middle of a group somewhere, which only a file with the section `radio` knows. */
export function move(text: string, name: string, position: Position): string {
  return edit(text, (file) => {
    const { kind, node } = find(file, name);
    const { ground, position: middle } = pieceOf(kind, name, node);
    if (ground && middle) {
      const by = { x: Math.round(position.x - middle.x), y: Math.round(position.y - middle.y) };
      for (const one of groundIn(node)?.nodes ?? []) {
        for (const axis of ["x", "y"] as const) putAt(one, axis, Number(wordOf(one, axis)) + by[axis]);
      }
      return;
    }
    if (kind === "groups" && file.has("radio") && !node.has("area") && !node.has("points")) {
      node.set(plain("area"), areaAround(position, AROUND));
      return;
    }
    const isElsewhere = node.has("area") || node.has("points");
    if (kind === "groups" || kind === "upfs" || isElsewhere || !file.has("radio"))
      throw new Refusal(`The file does not say where ${name} is.`);
    const before = node.get("position", true);
    if (!isMap(before)) node.set(plain("position"), place(position));
    else for (const axis of ["x", "y"] as const) putAt(before, axis, position[axis]);
  });
}

/** Changes how many phones a group has. If the new ones would have the identities of others, all get new ones. */
export function resize(text: string, name: string, count: number): string {
  return edit(text, (file) => {
    const { kind, node } = find(file, name);
    if (kind !== "groups") throw new Refusal(`${name} is no group.`);
    if (!Number.isInteger(count) || count < 1) throw new Refusal("A group needs at least one phone.");
    if (isTaken(file, name, count, name)) throw new Refusal(`Something else has the name of a phone of ${name} then.`);
    setWord(node, "count", String(count));
    const all = identities(file);
    const own = all.find((one) => one.name === name);
    const isShared = all.some((one) => one !== own && own && one.first <= own.last && one.last >= own.first);
    if (isShared) setWord(node, "first_supi", freeSupi(file, count));
  });
}

/** Changes a name everywhere. */
export function rename(text: string, before: string, after: string): string {
  return edit(text, (file) => {
    const { kind, node } = find(file, before);
    if (before === after) return;
    if (!NAME.test(after)) throw new Refusal("A name has 1 to 63 lowercase letters, digits and hyphens.");
    const isOwnName = kind === "upfs" && after === ONLY_UPF && !entries(file, "upfs").some(([name]) => name === after);
    if (!isOwnName && isTaken(file, after, kind === "groups" ? pieceOf(kind, before, node).count : 0, before))
      throw new Refusal(`Something else is called ${after} already.`);
    const key = entries(file, kind).find(([name]) => name === before)?.[2] as Scalar;
    write(key, after);
    for (const { key } of limitedIn(file)?.items ?? []) {
      if (wordIn(key) === before) write(key as Scalar, after);
    }
    for (const word of namesIn(file)) {
      const name = String(word.value);
      if (name === before) write(word, after);
      else if (kind === "groups" && numberIn(name, before) !== undefined)
        write(word, after + name.slice(before.length));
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
    if (kind === "upfs" && entries(file, "upfs").length < 2) throw new Refusal("A network needs a UPF.");
    take(file, kind, name);
    limitedIn(file)?.delete(name);
    for (const [, node] of entries(file, "upfs")) {
      const others = node?.get("upfs", true);
      if (kind === "upfs" && isSeq(others)) without(others, name);
    }
    const stolen = stolenIn(file);
    if (stolen) stolen.items = stolen.items.filter((one) => !isGone(wordIn(one)));
    // Whatever is left of a list goes on.
    const isEmptied = (node: unknown) => {
      if (!isSeq(node)) return isGone(wordIn(node));
      const before = node.items.length;
      node.items = node.items.filter((one) => !isGone(wordIn(one)));
      return before > 0 && node.items.length === 0;
    };
    for (const [step, node] of entries(file, "timeline")) {
      if (peopleIn(node).map(isEmptied).includes(true)) takeStep(file, step);
    }
    if (kind !== "gnbs") return;
    for (const [, node] of USERS.flatMap((one) => entries(file, one))) {
      const gnbs = node?.get("gnbs", true);
      if (isSeq(gnbs) && gnbs.items.length > 1) without(gnbs, name);
    }
    for (const [, node] of entries(file, "gnbs")) {
      const xn = node?.get("xn", true);
      if (isSeq(xn)) without(xn, name);
    }
    for (const [, node] of entries(file, "upfs")) {
      const gnbs = node?.get("gnbs", true);
      // Without any, it would reach all of them.
      if (isSeq(gnbs) && gnbs.items.length > 1) without(gnbs, name);
    }
  });
}

/**
 * Lets something happen to a gNB or UPF in the middle of the run, or a phone or all phones of a group do something. If
 * there is something already, this comes a second after the last.
 */
export function addStep(text: string, who: string, does: Action): string {
  return edit(text, (file) => {
    // That one needs no place in the file.
    const isOnly = who === ONLY_UPF && entries(file, "upfs").length === 0;
    const kind = isOnly ? "upfs" : find(file, who).kind;
    const canRestart = kind === "gnbs" || kind === "upfs";
    if (canRestart !== (does === "restart")) throw new Refusal(`${who} can't do this.`);
    const ends = entries(file, "timeline")
      .filter(([, node]) => wordOf(node, "who") === who)
      .map(([, node]) => secondsOf(wordOf(node, "at")) + secondsOf(wordOf(node, "over")));
    const first = canRestart ? Math.floor(secondsOf(wordOf(file.get("stop", true), "at")) / 2) : 0;
    const last = ends.length > 0 ? Math.max(...ends) : first - 1;
    putStep(file, who, does, { at: `${Math.floor(last) + 1}s` });
  });
}

export function removeStep(text: string, step: string): string {
  return edit(text, (file) => {
    stepIn(file, step);
    const [next] = entries(file, "timeline").find(([, node]) => STARTS.some((key) => wordOf(node, key) === step)) ?? [];
    if (next !== undefined)
      throw new Refusal(`The step ${next} begins with or after this one. Change that in the text first.`);
    takeStep(file, step);
  });
}

/** Changes when a step begins. */
export function retime(text: string, step: string, at: string): string {
  return edit(text, (file) => setWord(stepIn(file, step), "at", timeIn(at)));
}

/** Changes when the run ends. */
export function endAt(text: string, at: string): string {
  return edit(text, (file) => {
    const stop = file.get("stop", true);
    if (isMap(stop)) setWord(stop, "at", timeIn(at));
    else file.set(plain("stop"), map({ at: plain(timeIn(at)) }));
  });
}

/** What a file was and is, one text after the other, to go back and forth between them. */
export interface History {
  readonly texts: readonly string[];
  readonly at: number;
}

/** Of a large file, each text can have a megabyte. */
const MOST_TEXTS = 100;

export const begin = (text: string): History => ({ texts: [text], at: 0 });
export const textOf = ({ texts, at }: History) => texts[at] as string;
export const undone = ({ texts, at }: History): History => ({ texts, at: Math.max(at - 1, 0) });
export const redone = ({ texts, at }: History): History => ({ texts, at: Math.min(at + 1, texts.length - 1) });

/** What was undone before is gone then. */
export function changed(history: History, text: string): History {
  if (text === textOf(history)) return history;
  const texts = [...history.texts.slice(0, history.at + 1), text].slice(-MOST_TEXTS);
  return { texts, at: texts.length - 1 };
}

/** Reads every word as text, because `000001` is no number here. */
function open(text: string, lineCounter?: LineCounter): Document {
  const file = parseDocument(text, { schema: "failsafe", prettyErrors: false, ...(lineCounter && { lineCounter }) });
  const [error] = file.errors;
  if (error) throw new Refusal(`This is not a scenario file: ${error.message}`);
  if (!isMap(file.contents)) throw new Refusal("This is not a scenario file.");
  return file;
}

function change<T>(text: string, work: (file: Document) => T): { text: string; name: T } {
  const file = open(text);
  keepComments(file, text);
  const style = styleOf(text);
  try {
    const plain = render(file, style);
    const name = work(file);
    const after = render(file, style);
    // Indentation that no rule describes can give new lines another meaning. The whole file is better than a wrong one.
    let [best, fewest] = [after, linesGone(text, after)];
    for (const isFine of [false, true]) {
      if (fewest <= linesGone(plain, after)) break;
      const kept = keepLayout(text, plain, after, isFine);
      const gone = kept === undefined ? fewest : linesGone(text, kept);
      if (kept !== undefined && gone < fewest && isAlike(kept, after, style)) [best, fewest] = [kept, gone];
    }
    return { text: best, name };
  } catch (error) {
    if (error instanceof Refusal) throw error;
    // An alias such as `*fast` is left without its `&fast`.
    throw new Refusal(
      "Nothing was changed, because another part of the file repeats this one. Change that in the text first.",
    );
  }
}

/** If the library writes both texts in the same way. Then they say the same, with the same comments. */
function isAlike(one: string, other: string, style: Style): boolean {
  const lines = (text: string) => {
    const file = open(text);
    keepComments(file, text);
    return render(file, style).replace(/\n+/g, "\n");
  };
  try {
    return lines(one) === lines(other);
  } catch {
    return false;
  }
}

/** No file can have this octet, so nobody wrote it. */
const MARK = "\0";
const MARKED = new RegExp(`\n *#${MARK}`, "g");

/** The library puts a comment behind the name of a list or map on a line of its own. This marks it, to take it back. */
function keepComments(file: Document, text: string): void {
  visit(file, {
    Pair(_, { key, value }) {
      if (!isScalar(key) || !(isMap(value) || isSeq(value)) || !value.commentBefore) return;
      if (/^:[ \t]+#/.test(text.slice(key.range?.[1]).slice(0, 100))) value.commentBefore = MARK + value.commentBefore;
    },
  });
}

type Style = ReturnType<typeof styleOf>;

/** The whole file as the library writes it. */
const render = (file: Document, style: Style) => file.toString(style).replaceAll(MARKED, " #");

const edit = (text: string, work: (file: Document) => void) => change(text, work).text;

type Entry = [name: string, node: YAMLMap | undefined, key: Scalar];

/** What a file has names for. The last two are in the section `network`. */
type Section = Kind | "timeline" | "servers";

/** UPFs and servers are a part of the network. */
function sectionOf(file: Document, section: Section): unknown {
  if (section !== "upfs" && section !== "servers") return file.get(section, true);
  const network = file.get("network", true);
  return isMap(network) ? network.get(section, true) : undefined;
}

/** The UPFs of the network. If the file lists none, it does from now on. */
function listUpfs(file: Document): YAMLMap {
  const before = sectionOf(file, "upfs");
  if (isMap(before)) return before;
  const network = file.get("network", true);
  if (!isMap(network)) throw new Refusal("The file has no network.");
  const upfs = map({ [ONLY_UPF]: map({}) });
  network.set(plain("upfs"), upfs);
  return upfs;
}

/** What a section maps names to. A value that is no map belongs to a file that the core refuses. */
function entries(file: Document, section: Section): Entry[] {
  const map = sectionOf(file, section);
  if (!isMap(map)) return [];
  return map.items.flatMap(({ key, value }): Entry[] =>
    isScalar(key) ? [[String(key.value), isMap(value) ? value : undefined, key]] : [],
  );
}

const positionIn = (node: unknown): Position => ({
  x: Number(wordOf(node, "x") ?? Number.NaN),
  y: Number(wordOf(node, "y") ?? Number.NaN),
});
/** The core takes nothing that is further from the origin than this, in meters. */
export const FURTHEST = 100_000;
/** What somebody wrote can be further, so that it can be brought back, but not so far that nothing can be drawn. */
const READABLE = 1e9;
const isPlace = ({ x, y }: Position) => Math.abs(x) <= READABLE && Math.abs(y) <= READABLE;

function meters(far: number): string {
  if (!(Math.abs(far) <= FURTHEST)) throw new Refusal("A place is two numbers in meters, at most 100,000 from 0.");
  return String(Math.round(far));
}

/** Leaves what stays as it is, or somebody could not bring back what is too far east and north with one field at a time. */
function putAt(node: YAMLMap, axis: "x" | "y", to: number): void {
  if (Number(wordOf(node, axis)) !== Math.round(to)) setWord(node, axis, meters(to));
}

/** What says where phones are, if not at one point. It can have both, and then the area counts here. */
function groundIn(node: YAMLMap | undefined): { is: "area" | "points"; nodes: YAMLMap[] } | undefined {
  const [area, points] = [node?.get("area", true), node?.get("points", true)];
  const nodes = [
    ...(isMap(area) ? [area.get("from", true), area.get("to", true)] : []),
    ...(isSeq(points) ? points.items : []),
  ];
  if (nodes.length === 0 || !nodes.every((one): one is YAMLMap => isMap(one) && isPlace(positionIn(one))))
    return undefined;
  return { is: isMap(area) ? "area" : "points", nodes };
}

function pieceOf(kind: Kind, name: string, node: YAMLMap | undefined): Piece {
  const gnbs = node?.get("gnbs", true);
  const own = positionIn(node?.get("position", true));
  const found = kind === "groups" || kind === "phones" ? groundIn(node) : undefined;
  const all = found?.nodes.map(positionIn) ?? [];
  const places = found?.is === "area" ? all.slice(0, 2) : all;
  const middle = (axis: "x" | "y") => {
    const values = places.map((one) => one[axis]);
    return Math.round((Math.min(...values) + Math.max(...values)) / 2);
  };
  const count = kind === "groups" ? Number(wordOf(node, "count")) || 0 : 1;
  return {
    kind,
    name,
    gnbs: [wordOf(node, "gnb"), ...(isSeq(gnbs) ? gnbs.items.map(wordIn) : [])].filter((one) => one !== undefined),
    count,
    ...((kind === "gnbs" || kind === "phones") && isPlace(own) && { position: own }),
    ...(found && { position: { x: middle("x"), y: middle("y") }, ground: { is: found.is, places } }),
  };
}

function upfsOf(file: Document): Upf[] {
  const network = file.get("network", true);
  if (!isMap(network) || !network.has("upfs")) return [{ name: ONLY_UPF }];
  return entries(file, "upfs").map(([name, node]) => {
    const [gnbs, servers] = (["gnbs", "servers"] as const).map((key) => {
      const all = node?.get(key, true);
      return isSeq(all) ? all.items.flatMap((one) => wordIn(one) ?? []) : undefined;
    });
    return { name, ...(gnbs && { gnbs }), ...(servers && { servers }) };
  });
}

function find(file: Document, name: string): { kind: Kind; node: YAMLMap } {
  if (name === ONLY_UPF && entries(file, "upfs").length === 0) listUpfs(file);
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

/** If something else than `self` has this name, or would have that of one of the `count` phones of a group with it. */
function isTaken(file: Document, name: string, count = 0, self?: string): boolean {
  if (TAKEN.has(name)) return true;
  const beyond = entries(file, "servers");
  if (beyond.some(([one]) => one === name || (numberIn(one, name) ?? Number.POSITIVE_INFINITY) <= count)) return true;
  const isIn = (one: string, group: string, many: number) => (numberIn(one, group) ?? Number.POSITIVE_INFINITY) <= many;
  return KINDS.some((kind) =>
    entries(file, kind).some(
      ([one, node]) =>
        one !== self &&
        (one === name ||
          isIn(one, name, count) ||
          (kind === "groups" && isIn(name, one, pieceOf(kind, one, node).count))),
    ),
  );
}

function freeName(file: Document, start: string): string {
  // A group with this name can have very many phones, and a file that the core refuses any number of them.
  const [, group] = entries(file, "groups").find(([name]) => name === start) ?? [];
  let number = group ? pieceOf("groups", start, group).count + 1 : 1;
  while (isTaken(file, `${start}-${number}`)) number++;
  return `${start}-${number}`;
}

function plmnOf(file: Document): string {
  const plmn = wordOf(file.get("network", true), "plmn")?.replace("-", "");
  if (!plmn || !/^\d{5,6}$/.test(plmn)) throw new Refusal("The network needs a PLMN first, such as 999-70.");
  return plmn;
}

/** The numbers behind the PLMN that phones and groups have. */
function identities(file: Document): { name: string; first: number; last: number }[] {
  const plmn = plmnOf(file);
  return USERS.flatMap((kind) =>
    entries(file, kind).flatMap(([name, node]) => {
      const supi = wordOf(node, kind === "phones" ? "supi" : "first_supi")?.replace("imsi-", "");
      if (!supi?.startsWith(plmn) || supi.length !== 15) return [];
      const first = Number(supi.slice(plmn.length));
      return [{ name, first, last: first + Math.max(pieceOf(kind, name, node).count, 1) - 1 }];
    }),
  );
}

/** The first of `count` identities in a row that nobody has, behind all others. */
function freeSupi(file: Document, count: number): string {
  const plmn = plmnOf(file);
  const digits = 15 - plmn.length;
  const last = Math.max(0, ...identities(file).map((one) => one.last));
  if (String(last + count).length > digits)
    throw new Refusal("No identities are left behind those of the other phones.");
  return `imsi-${plmn}${String(last + 1).padStart(digits, "0")}`;
}

/** Without a step, phones stay off. Those of a group come one after the other, if the run is long enough for that. */
function addStart(file: Document, name: string, count: number): void {
  const isLong = secondsOf(wordOf(file.get("stop", true), "at")) >= 10;
  putStep(file, name, "register", { at: isLong ? "1s" : "0s", ...(isLong && count > 1 && { over: "5s" }) });
}

function putStep(file: Document, who: string, does: Action, { at, over }: { at: string; over?: string }): void {
  const steps = new Set(entries(file, "timeline").map(([step]) => step));
  // The name of a step can be as long as that of a phone.
  const start = `${who}-${ACTIONS[does]}`;
  let step = start.slice(-63);
  for (let number = 2; steps.has(step); number++) step = `${start}-${number}`.slice(-63);
  const what = map({ at: plain(at), who: named(who), do: plain(does), ...(over && { over: plain(over) }) });
  what.flow = true;
  add(file, "timeline", step, what);
}

function stepIn(file: Document, name: string): YAMLMap {
  const [, node] = entries(file, "timeline").find(([step]) => step === name) ?? [];
  if (!node) throw new Refusal(`No step is called ${name}.`);
  return node;
}

/** A time as the core reads it. Somebody who types only a number means seconds. */
function timeIn(typed: string): string {
  const time = /^\d+$/.test(typed) ? `${typed}s` : typed.replaceAll(" ", "");
  if (!TIME.test(time)) throw new Refusal("A time is a whole number with ms, s, min or h, such as 1500ms.");
  return time;
}

const TIME = /^(\d+)(ns|us|ms|s|min|h)$/;
const UNITS: Record<string, number> = { ns: 1e-9, us: 1e-6, ms: 1e-3, s: 1, min: 60, h: 3600 };

function secondsOf(time: string | undefined): number {
  const [, digits, unit] = time?.match(TIME) ?? [];
  return Number(digits ?? 0) * (UNITS[unit ?? ""] ?? 0);
}

function add(file: Document, section: Kind | "timeline", name: string, node: YAMLMap): void {
  let all = file.get(section, true);
  if (!isMap(all)) {
    all = new YAMLMap();
    file.set(plain(section), all);
    // Where docs/scenarios.md has it, and not behind the end of the run.
    const { items } = file.contents as YAMLMap;
    const phones = items.findIndex(({ key }) => wordIn(key) === "phones");
    if (section === "groups" && phones >= 0) items.splice(phones + 1, 0, items.pop() as Pair);
    const key = items.find((one) => wordIn(one.key) === section)?.key as Scalar;
    key.spaceBefore = true;
  }
  const { items } = all as YAMLMap;
  // "{}" is how a file says that there is nothing, and not how it lists something.
  if (items.length === 0) (all as YAMLMap).flow = false;
  (all as YAMLMap).add({ key: named(name), value: node } as never);
}

function take(file: Document, section: Kind | "timeline", name: string): void {
  const all = sectionOf(file, section) as YAMLMap;
  all.delete(name);
  if (all.items.length > 0) return;
  // This section may be absent, and the others may not.
  if (section === "groups") file.delete(section);
  else all.flow = true;
}

function without(all: YAMLSeq, name: string): void {
  all.items = all.items.filter((one) => wordIn(one) !== name);
}

/** What names the step that decides when another one begins. */
const STARTS = ["after", "with", "each_after"] as const;

/** When a step begins, in words, if the file does not only say one time. */
function startOf(step: YAMLMap | undefined): string | undefined {
  if (step?.has("when")) return "when something happens";
  const key = STARTS.find((one) => step?.has(one));
  if (key) return `${key === "with" ? "with" : "after"} ${wordOf(step, key)}`;
  const at = step?.get("at", true);
  return isMap(at) ? `${wordOf(at, "from")} to ${wordOf(at, "to")}` : undefined;
}

/** Takes a step away, and those that cannot be without it. */
function takeStep(file: Document, name: string): void {
  if (!entries(file, "timeline").some(([one]) => one === name)) return;
  take(file, "timeline", name);
  for (const [other, node] of entries(file, "timeline")) {
    const who = node?.get("who", true);
    if (isMap(who) && wordOf(who, "except") === name) who.delete("except");
    if (wordOf(who, "step") === name || STARTS.some((key) => wordOf(node, key) === name)) takeStep(file, other);
  }
}

/** Where a step names gNBs, phones, groups or functions: each a word or a list of them. */
function peopleIn(step: YAMLMap | undefined): unknown[] {
  const [who, when] = [step?.get("who", true), step?.get("when", true)];
  return [
    ...(isMap(who) ? ["from", "to", "of", "at_gnb"].map((key) => who.get(key, true)) : [who]),
    ...(isMap(when) ? ["node", "peer"].map((key) => when.get(key, true)) : []),
    // `move` has a place there.
    wordOf(step, "do") === "hand_over" ? step?.get("to", true) : undefined,
  ].filter((one) => one !== undefined);
}

/** What core functions can do, by their names. */
function limitedIn(file: Document): YAMLMap | undefined {
  const limits = file.get("limits", true);
  const all = isMap(limits) ? limits.get("functions", true) : undefined;
  return isMap(all) ? all : undefined;
}

/** The list of those whose devices are not allowed. */
function stolenIn(file: Document): YAMLSeq | undefined {
  const network = file.get("network", true);
  const register = isMap(network) ? network.get("eir", true) : undefined;
  const all = isMap(register) ? register.get("prohibited", true) : undefined;
  return isSeq(all) ? all : undefined;
}

/** Every place that names a gNB, phone or group, except where it is described. */
function namesIn(file: Document): Scalar[] {
  const found: unknown[] = [];
  for (const kind of KINDS) {
    for (const [, node] of entries(file, kind)) {
      found.push(node?.get("gnb", true));
      for (const key of ["gnbs", "xn", "upfs"]) {
        const all = node?.get(key, true);
        if (isSeq(all)) found.push(...all.items);
      }
    }
  }
  for (const [, node] of entries(file, "timeline")) {
    for (const one of peopleIn(node)) found.push(...(isSeq(one) ? one.items : [one]));
  }
  found.push(...(stolenIn(file)?.items ?? []));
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

/** A name that YAML can take for something else has quotes. */
const named = (name: string) => (NEEDS_QUOTES.test(name) ? quoted(name) : plain(name));

/** Puts another name in place of one, with the same quotes. */
function write(word: Scalar, name: string): void {
  word.value = name;
  if (NEEDS_QUOTES.test(name) && word.type !== Scalar.QUOTE_SINGLE) word.type = Scalar.QUOTE_DOUBLE;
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
  for (const word of words) made.add(named(word));
  return made;
}

function place({ x, y }: Position): YAMLMap {
  const made = map({ x: plain(meters(x)), y: plain(meters(y)) });
  made.flow = true;
  return made;
}

/** So far from a position in each direction. */
function areaAround({ x, y }: Position, far: number): YAMLMap {
  const area = map({ from: place({ x: x - far, y: y - far }), to: place({ x: x + far, y: y + far }) });
  area.flow = true;
  return area;
}
