// Draws the network as SVG, with one message on its way. docs/style says what shapes and colors mean.

import { title } from "./run.js";

const SVG = "http://www.w3.org/2000/svg";

/** Where the nodes are: on a wide screen from left to right, on a narrow one from bottom to top. */
const LAYOUTS = {
  wide: {
    size: [960, 480],
    radius: 38,
    nodes: {
      "gnb-1": [270, 100], "gnb-2": [270, 390], amf: [490, 190], ausf: [490, 55], udm: [690, 55],
      smf: [690, 190], upf: [690, 390], internet: [880, 390],
    },
    /** The way of the phone, from the first gNB to the second one. */
    way: [[90, 100], [90, 390]],
  },
  narrow: {
    size: [360, 545],
    radius: 30,
    nodes: {
      "gnb-1": [75, 395], "gnb-2": [195, 395], amf: [75, 180], ausf: [75, 45], udm: [285, 45],
      smf: [285, 180], upf: [285, 295], internet: [310, 400],
    },
    way: [[75, 500], [195, 500]],
  },
};

/** The lines between nodes, with the color and the text of each. The last one follows the phone. */
const LINES = [
  ["gnb-1", "gnb-2", "xn", "Xn"],
  ["gnb-1", "upf", "n3", "N3"],
  ["gnb-2", "upf", "n3", "N3"],
  ["gnb-1", "amf", "n2", "N2"],
  ["gnb-2", "amf", "n2", "N2"],
  ["amf", "ausf", "sbi", "Nausf"],
  ["ausf", "udm", "sbi", "Nudm"],
  ["amf", "udm", "sbi", "Nudm"],
  ["amf", "smf", "sbi", "Nsmf"],
  ["smf", "udm", "sbi", "Nudm"],
  ["smf", "upf", "n4", "N4"],
  ["upf", "internet", "n6", "N6"],
  ["phone-1", "gnb-1", "n1", "N1"],
];

const RESTARTS = ["gnb-1", "gnb-2", "amf", "ausf", "udm", "smf", "upf"];

function element(name, attributes = {}, ...children) {
  const node = document.createElementNS(SVG, name);
  for (const [key, value] of Object.entries(attributes)) node.setAttribute(key, value);
  node.append(...children);
  return node;
}

const between = ([x, y], [toX, toY], part) => [x + (toX - x) * part, y + (toY - y) * part];

const hexagon = (r) =>
  [0, 1, 2, 3, 4, 5].map((k) => [r * Math.sin((k * Math.PI) / 3), -r * Math.cos((k * Math.PI) / 3)].join()).join(" ");

export class Network {
  #svg;
  #layout;
  #lines = [];
  #nodes = new Map();
  #packet = element("g", { class: "packet", visibility: "hidden" });
  #state;
  #place = 0;
  #selected = { line: undefined, node: undefined };
  #onSelect;

  /**
   * @param {SVGElement} svg
   * @param {() => void} onSelect Called when something else is selected.
   */
  constructor(svg, onSelect) {
    this.#svg = svg;
    this.#onSelect = onSelect;
  }

  /** Draws everything for a kind of screen: "wide" or "narrow". */
  layOut(kind) {
    this.#layout = LAYOUTS[kind];
    const { size, nodes, radius } = this.#layout;
    this.#svg.setAttribute("viewBox", `0 0 ${size.join(" ")}`);
    this.#nodes.clear();
    this.#lines = LINES.map((line) => this.#drawLine(line));
    for (const name of [...Object.keys(nodes), "phone-1"]) this.#nodes.set(name, this.#drawNode(name, radius, kind));
    const envelope = element("rect", { x: -11, y: -8, width: 22, height: 16, rx: 2 });
    this.#packet.replaceChildren(envelope, element("path", { d: "M-11-7 0 2 11-7" }));
    this.#svg.replaceChildren(
      ...this.#lines.map(({ group }) => group),
      ...[...this.#nodes.values()].map(({ group }) => group),
      this.#packet,
    );
    this.#showSelected();
    if (this.#state) this.show(this.#state);
  }

  #choosable(group, label, selection) {
    group.setAttribute("role", "button");
    group.setAttribute("tabindex", "0");
    group.setAttribute("aria-label", label);
    const select = () => {
      this.select(selection);
      this.#onSelect();
    };
    group.addEventListener("click", select);
    group.addEventListener("keydown", (event) => {
      if (event.key !== "Enter" && event.key !== " ") return;
      event.preventDefault();
      select();
    });
  }

  #drawLine([from, to, color, text]) {
    const [hit, wire] = [element("line", { class: "hit" }), element("line", { class: "wire" })];
    const label = element("text", {}, text);
    const back = element("rect", { width: text.length * 8 + 12, height: 20 });
    const group = element("g", { class: `line ${color}` }, hit, wire, back, label);
    const line = { ends: [from, to], group, parts: [hit, wire], label, back, name: text };
    this.#choosable(group, "", { get line() { return [...line.ends]; } });
    this.#move(line);
    return line;
  }

  #drawNode(name, radius, kind) {
    const isPhone = name === "phone-1";
    const isGnb = name.startsWith("gnb");
    let shape;
    if (isPhone) shape = element("circle", { r: radius * 0.6 });
    else if (isGnb) shape = element("polygon", { points: `0,${-radius} ${radius},0 0,${radius} ${-radius},0` });
    else shape = element("polygon", { points: hexagon(radius) });
    shape.setAttribute("class", "shape");
    const group = element("g", { class: `node ${isGnb || isPhone ? "radio" : "core"}` }, shape);
    // Shapes of the radio side are too small for their names, which stand next to them.
    let at = [0, 0, "middle"];
    if (isPhone) at = kind === "wide" ? [-radius * 0.6 - 8, 0, "end"] : [0, radius * 0.6 + 16, "middle"];
    else if (isGnb && kind === "wide") at = [0, name === "gnb-1" ? -radius - 14 : radius + 14, "middle"];
    else if (kind === "narrow" && name === "internet") at = [0, radius + 14, "middle"];
    else if (isGnb) at = name === "gnb-1" ? [-14, -radius + 4, "end"] : [14, radius - 4, "start"];
    const [x, y, anchor] = at;
    group.append(element("text", { x, y, "text-anchor": anchor }, title(name)));
    if (RESTARTS.includes(name)) this.#choosable(group, `Choose ${title(name)}`, { node: name });
    const node = { group, name };
    this.#nodes.set(name, node);
    group.setAttribute("transform", `translate(${this.#at(name)})`);
    return node;
  }

  #at(name) {
    const { nodes, way } = this.#layout;
    return name === "phone-1" ? between(...way, this.#place) : nodes[name];
  }

  #move(line) {
    const [from, to] = line.ends.map((name) => this.#at(name));
    for (const part of line.parts) {
      part.setAttribute("x1", from[0]);
      part.setAttribute("y1", from[1]);
      part.setAttribute("x2", to[0]);
      part.setAttribute("y2", to[1]);
    }
    // The long lines cross others in the middle.
    const [x, y] = between(from, to, line.name === "N3" ? 0.35 : 0.5);
    line.label.setAttribute("x", x);
    line.label.setAttribute("y", y);
    line.back.setAttribute("x", x - (line.name.length * 8 + 12) / 2);
    line.back.setAttribute("y", y - 10);
    line.group.setAttribute("aria-label", `Choose ${line.name} between ${line.ends.map(title).join(" and ")}`);
  }

  /** What is chosen: the two ends of a line, and a node. */
  get selected() {
    return this.#selected;
  }

  /** Marks what is chosen: a line, a node, or both. */
  select(selection) {
    Object.assign(this.#selected, selection.line ? { line: [...selection.line] } : { node: selection.node });
    this.#showSelected();
  }

  #showSelected() {
    const { line, node } = this.#selected;
    for (const { ends, group } of this.#lines) {
      const isChosen = line?.every((end) => ends.includes(end)) ?? false;
      group.classList.toggle("chosen", isChosen);
      group.setAttribute("aria-pressed", isChosen);
    }
    for (const { group, name } of this.#nodes.values()) {
      group.classList.toggle("chosen", name === node);
      if (group.hasAttribute("role")) group.setAttribute("aria-pressed", name === node);
    }
  }

  /** Shows a state of the run, which `Run.stateAfter` returns. */
  show(state) {
    this.#state = state;
    const { phone, ready } = state;
    const works = {
      n2: ([gnb]) => ready.has(gnb),
      xn: () => state.xn,
      n4: () => state.n4,
      n3: ([gnb]) => phone.address !== undefined && phone.gnb === gnb,
      n1: () => phone.state === "registered",
    };
    this.#connect(phone.gnb);
    for (const { ends, group } of this.#lines) {
      const color = group.classList[1];
      group.classList.toggle("down", works[color]?.(ends) === false);
    }
    this.#nodes.get("phone-1").group.classList.toggle("ok", phone.state === "registered");
    this.placePhone(phone.place);
    this.#showSelected();
  }

  /** Lets the line of the phone lead to this gNB. If it is chosen, the choice follows. */
  #connect(gnb) {
    const line = this.#lines.at(-1);
    if (line.ends[1] === gnb) return;
    const isChosen = this.#selected.line?.includes("phone-1");
    line.ends = ["phone-1", gnb];
    this.#move(line);
    if (!isChosen) return;
    this.#selected.line = [...line.ends];
    this.#onSelect();
  }

  /** Puts the phone on its way: 0 is at the first gNB, and 1 at the second. */
  placePhone(place) {
    this.#place = place;
    this.#nodes.get("phone-1").group.setAttribute("transform", `translate(${this.#at("phone-1")})`);
    this.#move(this.#lines.at(-1));
  }

  get place() {
    return this.#place;
  }

  /** Shows a message, with `part` of its way behind it. A step without one lights its node. */
  showStep(step, part) {
    const ends = step.kind === "message" ? [step.from, step.to] : [step.node];
    // The last message of a gNB can come when the phone has left it already.
    if (ends.includes("phone-1") && ends.length === 2) this.#connect(ends.find((name) => name !== "phone-1"));
    for (const { group, name } of this.#nodes.values()) {
      group.classList.toggle("live", ends.includes(name) && step.kind === "message");
      group.classList.toggle("broken", step.kind === "fault" && ends.includes(name));
    }
    for (const { ends: line, group } of this.#lines) {
      group.classList.toggle("live", ends.length === 2 && line.every((end) => ends.includes(end)));
    }
    if (ends.length < 2) return this.#packet.setAttribute("visibility", "hidden");
    const [from, to] = ends.map((name) => this.#at(name));
    // From the edge of one shape to that of the other, so that names stay readable.
    const edge = Math.min((this.#layout.radius + 12) / Math.hypot(to[0] - from[0], to[1] - from[1]), 0.4);
    // A lost message stops halfway.
    const at = between(from, to, edge + (1 - 2 * edge) * (step.lost ? Math.min(part, 0.5) : part));
    this.#packet.setAttribute("transform", `translate(${at})`);
    this.#packet.classList.toggle("lost", Boolean(step.lost) && part >= 0.5);
    this.#packet.setAttribute("visibility", "visible");
  }

  /** Whether the run plays. Only then something glows. */
  set isRunning(is) {
    this.#svg.classList.toggle("running", is);
  }

  /** Nothing moves any more, so nothing is marked. */
  rest() {
    this.#packet.setAttribute("visibility", "hidden");
    for (const { group } of [...this.#nodes.values(), ...this.#lines]) group.classList.remove("live", "broken");
  }
}
