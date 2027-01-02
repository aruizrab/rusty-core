// The pictures of the other parts of the page: the discs, the tape of all messages, and the 100,000 dots.

const COLORS = { n1: "--n1", radio: "--n1", n2: "--n2", n3: "--n3", n6: "--n3", n9: "--n3", n4: "--n4", xn: "--edge" };
const colorOf = (on) => `var(${COLORS[on] ?? "--sbi"})`;
const hex = (octets) => Array.from(octets, (octet) => octet.toString(16).padStart(2, "0"));

/** The SHA-256 of everything in the events of a run. */
export async function fingerprint(events) {
  const text = JSON.stringify(events, (_, value) => (value instanceof Uint8Array ? hex(value).join("") : value));
  return hex(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)))).join("");
}

/**
 * Cuts a run into a disc: one mark for each event, in their order around the disc. The longer it is, the more bytes
 * the event has, and those without bytes are gray. How far out it starts says at which node it happened, and the bytes decide its shade.
 */
export function cut(canvas, events, part = 1) {
  const size = Math.round(canvas.clientWidth * Math.min(devicePixelRatio || 1, 2));
  if (!size) return;
  canvas.width = canvas.height = size;
  const to = canvas.getContext("2d");
  const r = size / 2;
  to.translate(r, r);
  const round = (radius) => {
    to.beginPath();
    to.arc(0, 0, radius, 0, 7);
  };
  const ray = (angle, from, until) => {
    to.beginPath();
    to.moveTo(Math.cos(angle) * from * r, Math.sin(angle) * from * r);
    to.lineTo(Math.cos(angle) * until * r, Math.sin(angle) * until * r);
    to.stroke();
  };
  // Turned steel: light lies on it in wedges.
  const face = to.createConicGradient(-0.6, 0, 0);
  for (const [i, s] of [0.98, 0.66, 0.88, 0.58, 0.95, 0.7, 0.92, 0.56, 0.98].entries()) {
    face.addColorStop(i / 8, `rgb(${[236, 240, 244].map((c) => Math.round(c * s)).join()})`);
  }
  round(r * 0.985);
  to.fillStyle = "#4a5056";
  to.fill();
  round(r * 0.965);
  to.fillStyle = face;
  to.fill();
  to.lineWidth = Math.max(size / 900, 0.6);
  for (let k = 0.3; k < 0.96; k += 0.012) {
    round(r * k);
    to.strokeStyle = `rgba(20,24,28,${0.05 + 0.05 * Math.sin(k * 90)})`;
    to.stroke();
  }
  if (events) {
    const nodes = [...new Set(events.map(({ node }) => node))].sort();
    to.lineWidth = Math.max((r * 0.62 * Math.PI * 2) / events.length, 0.9);
    for (const [i, { node, octets, name = "" }] of events.slice(0, Math.floor(events.length * part)).entries()) {
      const low = 0.36 + (nodes.indexOf(node) / nodes.length) * 0.5;
      const long = octets ? 0.06 + Math.min(Math.sqrt(octets.length) / 90, 0.22) : 0.012 + (name.length % 9) * 0.006;
      const shade = octets ? octets.reduce((sum, octet) => (sum * 31 + octet) % 997, 7) / 997 : 0;
      to.strokeStyle = octets ? `hsl(${14 + shade * 14} 78% ${20 + shade * 22}%)` : "rgba(24,28,32,.62)";
      ray((i / events.length) * Math.PI * 2 - Math.PI / 2, low, Math.min(low + long, 0.94));
    }
    if (part < 1) {
      to.strokeStyle = "#d94f06";
      to.lineWidth = size / 160;
      ray(part * Math.PI * 2 - Math.PI / 2, 0.32, 0.95);
    }
  }
  // The hole for the axle has six sides, like the mark.
  for (const [radius, color] of [[0.24, "#f4f6f8"], [0.225, "#6d757c"], [0.205, "#c6cacd"]]) {
    to.beginPath();
    for (let k = 0; k < 6; k++) to.lineTo(Math.sin((k * Math.PI) / 3) * radius * r, -Math.cos((k * Math.PI) / 3) * radius * r);
    to.fillStyle = color;
    to.fill();
  }
}

const LANES = ["phone-1", "gnb-1", "gnb-2", "amf", "ausf", "udm", "smf", "upf", "internet"];
const [WIDE, GAP, TOP] = [17, 29, 30];
const BOTTOM = TOP + (LANES.length - 1) * GAP;
const HEIGHT = BOTTOM + 46;

function draw(name, attributes, text = "") {
  const node = document.createElementNS("http://www.w3.org/2000/svg", name);
  for (const [key, value] of Object.entries(attributes)) node.setAttribute(key, value);
  // As a property, because the page allows no styles in attributes.
  if (attributes.color) node.style[name === "path" && !attributes.open ? "fill" : "stroke"] = attributes.color;
  node.textContent = text;
  return node;
}

/** All messages of a run from left to right, each as a line between the lanes of its two nodes. */
export class Tape {
  #reel;
  #row;
  #title;
  #run;
  #pick;
  #at = 0;
  #xs = [];

  constructor(reel, lanes, row, title) {
    [this.#reel, this.#row, this.#title] = [reel, row, title];
    for (const [i, lane] of LANES.entries()) {
      const name = document.createElement("span");
      name.textContent = title(lane);
      name.style.top = `${TOP + i * GAP}px`;
      lanes.append(name);
    }
    // Before there is a run, the names need their room too.
    lanes.style.height = `${HEIGHT}px`;
    reel.addEventListener("click", ({ clientX }) => {
      if (!this.#run) return;
      const x = clientX - reel.firstChild.getBoundingClientRect().left;
      const far = this.#xs.map((at) => Math.abs(at - x));
      this.pick(far.indexOf(Math.min(...far)));
    });
    reel.addEventListener("keydown", (event) => {
      const by = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
      if (!by || !this.#run) return;
      event.preventDefault();
      this.pick(Math.min(Math.max(this.#at + by, 0), this.#xs.length - 1));
      const x = this.#xs[this.#at];
      if (x < reel.scrollLeft + 40 || x > reel.scrollLeft + reel.clientWidth - 40) reel.scrollLeft = x - reel.clientWidth / 2;
    });
  }

  show(run) {
    this.#run = run;
    this.#xs = [];
    const laneOf = (node) => TOP + LANES.indexOf(node) * GAP;
    const parts = [];
    let x = 16;
    let time = -1e9;
    let free = 0; // From where there is room for the next time.
    for (const step of run.steps) {
      if (step.time - time > 5e7) {
        if (time >= 0) x += 22;
        x = Math.max(x, free);
        const text = `${(step.time / 1e9).toFixed(1)} s`;
        parts.push(draw("text", { x: x - 6, y: BOTTOM + 32 }, text));
        free = x + text.length * 8 + 10;
      }
      time = step.time;
      this.#xs.push(x);
      // Trouble can come at the same moment as a message that arrived. It is a mark at its node.
      const diamond = (node, color) => draw("path", { d: `M${x} ${laneOf(node) - 8}l8 8-8 8-8-8z`, color });
      const color = step.lost ? "var(--fault)" : colorOf(step.on);
      if (step.kind === "message") {
        const [a, b] = [laneOf(step.from), laneOf(step.to)];
        const way = Math.sign(b - a);
        const end = step.lost ? (a + b) / 2 : b;
        parts.push(draw("line", { x1: x, x2: x, y1: a, y2: end - way * 6, color }));
        if (step.lost) parts.push(draw("path", { d: `M${x - 5} ${end - 5}l10 10m0-10l-10 10`, "stroke-width": 2.5, open: true, color }));
        else parts.push(draw("path", { d: `M${x - 5} ${b - way * 8}h10L${x} ${b}z`, color }));
        for (const { node } of step.wrong ?? []) parts.push(diamond(node, "var(--fault)"));
      } else parts.push(diamond(step.node, step.trouble ? "var(--fault)" : "var(--ink)"));
      x += WIDE;
    }
    const wide = Math.max(x, free) + 20;
    const lanes = LANES.map((lane) => draw("line", { class: "lane", x1: 0, x2: wide, y1: laneOf(lane), y2: laneOf(lane) }));
    this.#pick = draw("rect", { class: "pick", y: 8, width: WIDE, height: BOTTOM + 4 });
    const svg = draw("svg", { width: wide, height: HEIGHT, "aria-hidden": "true" });
    svg.append(...lanes, this.#pick, ...parts);
    this.#reel.replaceChildren(svg);
    // What went wrong first is the most interesting.
    const wrong = run.steps.findIndex(({ trouble }) => trouble);
    this.pick(Math.max(wrong >= 0 ? wrong : run.steps.findIndex(({ name }) => name === "Authentication request"), 0));
    this.#reel.scrollLeft = wrong >= 0 ? this.#xs[wrong] - this.#reel.clientWidth / 2 : 0;
  }

  pick(at) {
    this.#at = at;
    this.#pick.setAttribute("x", this.#xs[at] - WIDE / 2);
    const step = this.#run.steps[at];
    const isMessage = step.kind === "message";
    const name = document.createElement("b");
    name.textContent = isMessage ? step.name + (step.lost ? " (lost)" : "") : step.says[0];
    name.classList.toggle("trouble", Boolean(isMessage ? step.lost : step.trouble));
    const where = document.createElement("div");
    const ends = isMessage ? `${this.#title(step.from)} to ${this.#title(step.to)}, ${step.on}` : this.#title(step.node);
    where.textContent = `${(step.time / 1e9).toFixed(3)} s, ${ends}`;
    const octets = document.createElement("span");
    const bytes = step.octets ?? [];
    const shown = hex(bytes.slice(0, 36)).join(" ");
    if (bytes.length > 0) octets.textContent = `${shown}${bytes.length > 36 ? " …" : ""} (${bytes.length} bytes)`;
    else if (isMessage) octets.textContent = "No bytes: the radio and calls between core functions are not encoded yet.";
    const wrong = (step.wrong ?? []).map(({ node, text }) =>
      Object.assign(document.createElement("div"), { className: "trouble", textContent: `At the same moment, ${this.#title(node)}: ${text}` }));
    this.#row.replaceChildren(name, where, octets, ...wrong);
  }
}

// Colors as they lie in the memory: opacity, blue, green, red.
const [COLD, NEW] = [0xff08245c, 0xffffffff];
const WARM = [0xffb4e2ff, 0xff8accff, 0xff5fb0ff, 0xffd2f0ff];

/** 100,000 dots that light up in the time that the core needs for as many phones. */
export class Dots {
  static COUNT = 100_000;
  static SECONDS = 19;
  passed = 0;
  #canvas;
  #to;
  #image;
  #pixels;
  #order = Uint32Array.from({ length: Dots.COUNT }, (_, i) => i);
  #columns = 0;
  #pitch = 3;
  #lit = 0;
  #warm = 0;

  constructor(canvas) {
    this.#canvas = canvas;
    // Shuffled the same way each time.
    let seed = 1;
    for (let i = Dots.COUNT - 1; i > 0; i--) {
      seed = (seed * 48271) % 2147483647;
      const j = seed % (i + 1);
      [this.#order[i], this.#order[j]] = [this.#order[j], this.#order[i]];
    }
  }

  resize() {
    const canvas = this.#canvas;
    const ratio = Math.min(devicePixelRatio || 1, 3);
    const wide = Math.round(canvas.clientWidth * ratio);
    if (!wide || wide === canvas.width) return;
    // As large as they can be, if the picture is not to be higher than about half of the screen.
    const high = Math.max(innerHeight * 0.55, 300) * ratio;
    this.#pitch = Math.max(Math.floor(Math.sqrt((wide * high) / Dots.COUNT)), 2);
    this.#columns = Math.floor(wide / this.#pitch);
    canvas.width = wide;
    canvas.height = Math.ceil(Dots.COUNT / this.#columns) * this.#pitch;
    canvas.style.height = `${canvas.height / ratio}px`;
    this.#to = canvas.getContext("2d");
    this.#image = this.#to.createImageData(canvas.width, canvas.height);
    this.#pixels = new Uint32Array(this.#image.data.buffer);
    this.#lit = this.#warm = 0;
    for (let i = 0; i < Dots.COUNT; i++) this.#paint(i, COLD);
    this.show();
  }

  #paint(i, color) {
    const [p, wide] = [this.#pitch, this.#canvas.width];
    const side = p - 1;
    const start = Math.floor(i / this.#columns) * p * wide + (i % this.#columns) * p;
    for (let y = 0; y < side; y++) this.#pixels.fill(color, start + y * wide, start + y * wide + side);
  }

  /** How many phones are there after the time that passed. */
  get count() {
    return Math.min(Math.floor((this.passed / Dots.SECONDS) * Dots.COUNT), Dots.COUNT);
  }

  show() {
    if (!this.#to) return;
    const { count } = this;
    // New ones are white hot, and then cool down.
    for (; this.#lit < count; this.#lit++) this.#paint(this.#order[this.#lit], NEW);
    const cool = count === Dots.COUNT ? count : Math.max(count - 2600, 0);
    for (; this.#warm < cool; this.#warm++) this.#paint(this.#order[this.#warm], WARM[(this.#warm * 7919) % 11 % 4]);
    this.#to.putImageData(this.#image, 0, 0);
  }
}
