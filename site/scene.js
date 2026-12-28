// The machine: a plate of hexagons with the name on it, whose O is the core. When the visitor goes on, the name sinks and
// the network rises around the core. It shows the messages of a run on their way. WebGL 2 without a library.

import { LETTERS } from "./letters.js";
import * as shapes from "./meshes.js";
import { FINISH, GROW, POINTS, SHADOW, SHRINK, SURFACE } from "./shaders.js";

const [TILE, SOLID, MELT, PIPE, SCREEN] = [0, 1, 2, 3, 4];
const SHADOWS = 1024;
const RUBBED = 128; // Points of the map of where the rust is gone.
const FIELD = 24; // And how much of the ground it covers.

const clamp = (x, low = 0, high = 1) => Math.min(Math.max(x, low), high);
const mix = (a, b, t) => a + (b - a) * t;
const ease = (x) => ((x = clamp(x)), x * x * x * (x * (x * 6 - 15) + 10));
const part = (x, from, to) => ease((x - from) / (to - from));
/** Numbers that look random and are the same on every visit. */
const chance = (seed) => {
  const x = Math.sin(seed * 127.1 + 311.7) * 43758.5453;
  return x - Math.floor(x);
};

/** Where each node stands: x to the east, z to the south. The functions sit on the six sides of the core. */
const PLACES = {
  amf: [-1, 1.732], ausf: [-1, -1.732], udm: [1, -1.732], smf: [2, 0], upf: [1, 1.732], nssf: [-2, 0],
  "gnb-1": [-2.1, 5.3], "gnb-2": [2.1, 5.3], internet: [3.3, 2.7],
};
/** Everything with a name in the picture. */
export const NODES = [...Object.keys(PLACES), "phone-1"];
const HEIGHTS = { amf: 1.28, ausf: 0.95, udm: 1.42, smf: 1.12, upf: 0.98, nssf: 0.78 };
const FUNCTIONS = Object.keys(HEIGHTS);
const BLOCK = 0.68;
const STREET = [[-2.1, 7.35], [2.1, 7.35]];

const WAYS = [
  ["gnb-1", "gnb-2"], ["gnb-1", "upf"], ["gnb-2", "upf"], ["gnb-1", "amf"], ["gnb-2", "amf"], ["amf", "ausf"], ["ausf", "udm"],
  ["amf", "udm"], ["amf", "smf"], ["smf", "udm"], ["smf", "upf"], ["upf", "internet"], ["amf", "nssf"],
];

function wayBetween(a, b) {
  const [p, q] = [PLACES[a], PLACES[b]];
  const far = Math.hypot(q[0] - p[0], q[1] - p[1]);
  const to = [(q[0] - p[0]) / far, (q[1] - p[1]) / far];
  // Between functions it goes from roof to roof, over the core. Outside it stays low.
  const end = (name, [x, z], sign) => {
    if (name in HEIGHTS && a in HEIGHTS && b in HEIGHTS) return [x + sign * to[0] * 0.5, HEIGHTS[name] * 0.93, z + sign * to[1] * 0.5];
    if (name in HEIGHTS) return [x + sign * to[0] * 0.52, 0.34, z + sign * to[1] * 0.52];
    return [x + sign * to[0] * 0.38, 0.13, z + sign * to[1] * 0.38];
  };
  const [s, t] = [end(a, p, 1), end(b, q, -1)];
  const lift = a in HEIGHTS && b in HEIGHTS ? 0.35 + far * 0.3 : 0.28;
  const pull = (e, sign) => [e[0] + sign * to[0] * far * 0.22, e[1] + lift, e[2] + sign * to[1] * far * 0.22];
  return shapes.bent(s, pull(s, 1), pull(t, -1), t);
}

// ---- Matrices, column by column ----

const times = (a, b) => {
  const out = new Float32Array(16);
  for (let c = 0; c < 4; c++) for (let r = 0; r < 4; r++) for (let k = 0; k < 4; k++) out[c * 4 + r] += a[k * 4 + r] * b[c * 4 + k];
  return out;
};
const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const looking = (eye, r, u, f) =>
  new Float32Array([r[0], u[0], -f[0], 0, r[1], u[1], -f[1], 0, r[2], u[2], -f[2], 0, -dot(r, eye), -dot(u, eye), dot(f, eye), 1]);
const axes = (yaw, pitch) => {
  const f = [-Math.sin(yaw) * Math.cos(pitch), -Math.sin(pitch), -Math.cos(yaw) * Math.cos(pitch)];
  const r = [Math.cos(yaw), 0, -Math.sin(yaw)];
  const u = [r[1] * f[2] - r[2] * f[1], r[2] * f[0] - r[0] * f[2], r[0] * f[1] - r[1] * f[0]];
  return { f, r, u };
};
const FOV = Math.tan((34 * Math.PI) / 360);

/** Clouds of several sizes, scratches of a brush, and fine grain. It repeats without a seam. */
function noise() {
  const size = 512;
  const lattice = (cellsX, cellsY, seed) => {
    const grid = Float32Array.from({ length: cellsX * cellsY }, (_, i) => chance(i + seed * 1013));
    return (x, y) => {
      const [u, v] = [(x / size) * cellsX, (y / size) * cellsY];
      const [i, j] = [Math.floor(u), Math.floor(v)];
      const [a, b] = [u - i, v - j].map((t) => t * t * (3 - 2 * t));
      const at = (p, q) => grid[(q % cellsY) * cellsX + (p % cellsX)];
      return mix(mix(at(i, j), at(i + 1, j), a), mix(at(i, j + 1), at(i + 1, j + 1), a), b);
    };
  };
  const cloud = (from, count, seed) => {
    const layers = Array.from({ length: count }, (_, k) => [lattice(from << k, from << k, seed + k), 0.56 ** k]);
    const all = layers.reduce((sum, [, w]) => sum + w, 0);
    return (x, y) => layers.reduce((sum, [f, w]) => sum + f(x, y) * w, 0) / all;
  };
  const [coarse, fine] = [cloud(5, 6, 1), cloud(16, 5, 40)];
  const [brush, brush2] = [lattice(6, 256, 80), lattice(14, 512, 81)];
  const spread = (x) => clamp((x - 0.5) * 1.7 + 0.5) * 255;
  const out = new Uint8Array(size * size * 4);
  for (let y = 0, i = 0; y < size; y++) {
    for (let x = 0; x < size; x++, i += 4) {
      out[i] = spread(coarse(x, y));
      out[i + 1] = spread(fine(x, y));
      out[i + 2] = 255 * (0.5 * brush(x, y) + 0.5 * brush2(x, y));
      out[i + 3] = 255;
    }
  }
  return { size, out };
}

export class Scene {
  /** 0 shows the name, and 1 the network. */
  morph = 0;
  /** Whether it shows the end of the page, close to the core. */
  isEnding = false;
  /** How far the end is moved up on the screen, where 2 is its whole height. */
  shift = 0;
  /** Whether there is a run to show: only then something glows. */
  isHot = false;
  isStill = false;
  selected;
  #gl;
  #canvas;
  #time = 0;
  #age = 1e3;
  #heat = 0;
  #meshes = {};
  #ways = [];
  #programs = {};
  #cameras = {};
  #rects = {};
  #glow = Object.fromEntries([...FUNCTIONS, "gnb-1", "gnb-2", "phone-1", "internet"].map((name) => [name, 0]));
  #place = 0;
  #shownPlace = 0;
  #phoneOn = false;
  #packet;
  #sparks = [];
  #tap = [0, 0, 1e3];
  #rubbed = new Uint8Array(RUBBED * RUBBED);
  #isRubbed = false;
  #sway = [0, 0];
  #wanted = [0, 0];
  #broken = {};
  #scale;
  #fixed;
  #slow = [0, 0];
  #size = [0, 0];

  /** @param {number} [quality] Points per pixel, instead of finding out what this device can do. */
  constructor(canvas, quality) {
    this.#canvas = canvas;
    const gl = canvas.getContext("webgl2", { antialias: false, alpha: false, powerPreference: "high-performance" });
    if (!gl) throw new Error("no WebGL 2");
    this.#gl = gl;
    this.#fixed = Boolean(quality);
    this.#scale = quality || Math.min(devicePixelRatio || 1, 2);
    this.#build();
    // Phones take the graphics card away from pages in the background, and give it back later.
    canvas.addEventListener("webglcontextlost", (event) => event.preventDefault());
    canvas.addEventListener("webglcontextrestored", () => {
      this.targets = this.buffers = undefined;
      this.#build();
      this.resize(...this.#size, this.#rects);
    });
  }

  #build() {
    const gl = this.#gl;
    this.isDeep = Boolean(gl.getExtension("EXT_color_buffer_float") || gl.getExtension("EXT_color_buffer_half_float"));
    for (const [name, [vertex, fragment]] of Object.entries({ surface: SURFACE, shadow: SHADOW, points: POINTS, shrink: SHRINK, grow: GROW, finish: FINISH })) {
      const program = gl.createProgram();
      for (const [kind, text] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]]) {
        const shader = gl.createShader(kind);
        gl.shaderSource(shader, text);
        gl.compileShader(shader);
        gl.attachShader(program, shader);
      }
      ["aPlace", "aFacing", "aAlong", "iPlace", "iLook"].forEach((attribute, i) => gl.bindAttribLocation(program, i, attribute));
      gl.linkProgram(program);
      if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
        const logs = gl.getAttachedShaders(program).map((shader) => gl.getShaderInfoLog(shader));
        throw new Error(`${name}: ${gl.getProgramInfoLog(program)} ${logs.join(" ")}`);
      }
      const at = {};
      for (let i = 0; i < gl.getProgramParameter(program, gl.ACTIVE_UNIFORMS); i++) {
        const { name: uniform } = gl.getActiveUniform(program, i);
        at[uniform] = gl.getUniformLocation(program, uniform);
      }
      this.#programs[name] = { program, at };
    }

    const mesh = (points, instances) => {
      const array = gl.createVertexArray();
      gl.bindVertexArray(array);
      gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(points), gl.STATIC_DRAW);
      [[3, 0], [3, 12], [1, 24]].forEach(([size, offset], i) => {
        gl.enableVertexAttribArray(i);
        gl.vertexAttribPointer(i, size, gl.FLOAT, false, 28, offset);
      });
      if (instances) {
        gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
        gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(instances), gl.STATIC_DRAW);
        for (const i of [3, 4]) {
          gl.enableVertexAttribArray(i);
          gl.vertexAttribPointer(i, 4, gl.FLOAT, false, 32, (i - 3) * 16);
          gl.vertexAttribDivisor(i, 1);
        }
      }
      return { array, count: points.length / 7, instances: instances && instances.length / 8 };
    };

    const tiles = [];
    for (let row = -9; row <= 12; row++) {
      for (let column = -10; column <= 10; column++) {
        const x = column * 2 + (row & 1);
        const z = row * 1.732;
        if (Math.hypot(x, z - 2) > 17) continue;
        const seed = chance(row * 31 + column * 7);
        const out = Math.max(Math.abs(x) - 4.4, z < 0 ? -z - 3.6 : z - 8.8, 0);
        const y = (seed - 0.5) * (0.035 + Math.min(out * 0.22, 0.9)) - 0.03;
        const rust = clamp(0.5 - x * 0.045 + (chance(seed * 99) - 0.5) * 0.22, 0.12, 0.8);
        tiles.push(x, y, z, 1, 1, rust, 0, seed);
      }
    }
    this.#meshes.tile = mesh(shapes.tile(), tiles);
    this.mesh = mesh;
    for (const name of ["nut", "disc", "mast", "globe"]) this.#meshes[name] = mesh(shapes[name]());
    for (const [letter, outline] of Object.entries(LETTERS)) this.#meshes[letter] = mesh(shapes.raised(outline, 0.17, 0.034));

    // The name: RUSTY above, and CORE below it with the core as its O. Both lines are as wide.
    const ink = (letter) => {
      const xs = LETTERS[letter].rings[0].map(([x]) => x);
      return [Math.min(...xs), Math.max(...xs)];
    };
    const low = 2;
    const left = -1.0 - ink("C")[1] * low;
    this.letters = [{ letter: "C", x: left, z: low / 2, size: low, rust: 0.52 }];
    let x = 1.0 - ink("R")[0] * low;
    this.letters.push({ letter: "R", x, z: low / 2, size: low, rust: 0.4 });
    x += LETTERS.R.width * low - 0.02;
    this.letters.push({ letter: "E", x, z: low / 2, size: low, rust: 0.2 });
    const start = left + ink("C")[0] * low;
    const end = x + ink("E")[1] * low;
    const line = [..."RUSTY"];
    const natural = line.reduce((sum, letter) => sum + LETTERS[letter].width, 0) - ink("R")[0] - (LETTERS.Y.width - ink("Y")[1]) - 0.09;
    const high = (end - start) / natural;
    x = start - ink("R")[0] * high;
    line.forEach((letter, i) => {
      this.letters.push({ letter, x, z: -low / 2 - 0.24, size: high, rust: [0.8, 0.72, 0.66, 0.6, 0.5][i] });
      x += (LETTERS[letter].width - (letter === "T" ? 0.09 : 0)) * high;
    });
    this.#cameras.name = {
      yaw: 0.07, pitch: 1.02,
      points: [start, end].flatMap((px) => [[px, 0.3, -low / 2 - 0.24 - high], [px, 0.3, low / 2]]),
    };
    this.#cameras.network = {
      yaw: 0, pitch: 0.86,
      points: [
        ...Object.entries(PLACES).flatMap(([name, [px, pz]]) => [[px - 0.75, 0, pz], [px + 0.75, HEIGHTS[name] ?? (name === "internet" ? 1.4 : 2.95), pz - 0.3]]),
        ...STREET.flatMap(([px, pz]) => [[px - 0.5, 0, pz + 0.75], [px + 0.5, 0, pz + 0.75]]),
      ],
    };
    this.#cameras.end = { yaw: -0.5, pitch: 0.3, points: [[-2.4, 0, 0], [2.4, 0, 0], [0, 1.9, -1.7], [0, 0, 2.6]] };

    this.#ways = WAYS.map((ends) => {
      const curve = wayBetween(...ends);
      const isInside = ends.every((name) => name in HEIGHTS);
      return { ends, curve, mesh: mesh(shapes.pipe(curve, isInside ? 0.045 : 0.06)), warmth: 0, strength: 0, head: 0, direction: 1 };
    });

    const texture = (unit, filter, wrap) => {
      const made = gl.createTexture();
      gl.activeTexture(gl.TEXTURE0 + unit);
      gl.bindTexture(gl.TEXTURE_2D, made);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filter);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, wrap);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, wrap);
      return made;
    };
    const { size, out } = noise();
    texture(0, gl.LINEAR_MIPMAP_LINEAR, gl.REPEAT);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, size, size, 0, gl.RGBA, gl.UNSIGNED_BYTE, out);
    gl.generateMipmap(gl.TEXTURE_2D);
    const sharp = gl.getExtension("EXT_texture_filter_anisotropic");
    if (sharp) gl.texParameterf(gl.TEXTURE_2D, sharp.TEXTURE_MAX_ANISOTROPY_EXT, 4);
    texture(1, gl.LINEAR, gl.CLAMP_TO_EDGE);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.R8, RUBBED, RUBBED, 0, gl.RED, gl.UNSIGNED_BYTE, this.#rubbed);
    const depth = texture(2, gl.LINEAR, gl.CLAMP_TO_EDGE);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.DEPTH_COMPONENT24, SHADOWS, SHADOWS, 0, gl.DEPTH_COMPONENT, gl.UNSIGNED_INT, null);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_COMPARE_MODE, gl.COMPARE_REF_TO_TEXTURE);
    this.shadowTarget = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, this.shadowTarget);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.TEXTURE_2D, depth, 0);
    gl.drawBuffers([gl.NONE]);

    const to = [-0.55, 0.8, -0.5].map((v) => v / Math.hypot(0.55, 0.8, 0.5));
    const f = to.map((v) => -v);
    const r = [f[2], 0, -f[0]].map((v) => -v / Math.hypot(f[2], f[0]));
    const u = [r[1] * f[2] - r[2] * f[1], r[2] * f[0] - r[0] * f[2], r[0] * f[1] - r[1] * f[0]];
    const eye = [to[0] * 20, to[1] * 20, 2.4 + to[2] * 20];
    this.sun = times(new Float32Array([1 / 8.5, 0, 0, 0, 0, 1 / 8.5, 0, 0, 0, 0, -1 / 20, 0, 0, 0, -1, 1]), looking(eye, r, u, f));

    this.pointBuffer = gl.createBuffer();
    this.pointArray = gl.createVertexArray();
    gl.bindVertexArray(this.pointArray);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.pointBuffer);
    for (const [name, offset] of [["aSpot", 0], ["aTint", 16]]) {
      const at = gl.getAttribLocation(this.#programs.points.program, name);
      gl.enableVertexAttribArray(at);
      gl.vertexAttribPointer(at, 4, gl.FLOAT, false, 32, offset);
    }
    this.empty = gl.createVertexArray();
  }

  // ---- Size and cameras ----

  /** @param rects Where on the canvas the name, the network and the end belong: left, top, width and height in CSS pixels. */
  resize(width, height, rects) {
    this.#size = [width, height];
    this.#rects = rects;
    const gl = this.#gl;
    // Nothing can be made now. Once the context is back, this is called again.
    if (this.isLost) return;
    const [w, h] = [Math.max(Math.round(width * this.#scale), 2), Math.max(Math.round(height * this.#scale), 2)];
    this.#canvas.width = w;
    this.#canvas.height = h;
    // On a wide stage the radio side is on the left, on a high one it is at the bottom.
    const { network } = rects;
    const isWide = network[2] > network[3] * 1.3 && width >= 700;
    this.#cameras.network.yaw = isWide ? 0.95 : -0.1;
    this.#cameras.network.pitch = isWide ? 0.66 : 0.86;
    for (const name of ["phone", "screen"]) this.#meshes[name] = this.mesh(shapes[name](this.#cameras.network.yaw));
    for (const [name, camera] of Object.entries(this.#cameras)) this.#fit(camera, rects[name]);

    for (const old of this.targets ?? []) gl.deleteFramebuffer(old.frame), old.texture && gl.deleteTexture(old.texture);
    for (const old of this.buffers ?? []) gl.deleteRenderbuffer(old);
    gl.activeTexture(gl.TEXTURE3);
    const target = (tw, th) => {
      const texture = gl.createTexture();
      gl.bindTexture(gl.TEXTURE_2D, texture);
      if (this.isDeep) gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA16F, tw, th, 0, gl.RGBA, gl.HALF_FLOAT, null);
      else gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, tw, th, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
      for (const side of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER]) gl.texParameteri(gl.TEXTURE_2D, side, gl.LINEAR);
      for (const side of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T]) gl.texParameteri(gl.TEXTURE_2D, side, gl.CLAMP_TO_EDGE);
      const frame = gl.createFramebuffer();
      gl.bindFramebuffer(gl.FRAMEBUFFER, frame);
      gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
      return { frame, texture, w: tw, h: th };
    };
    this.resolved = target(w, h);
    this.chain = [];
    for (let k = 1; k <= 5; k++) this.chain.push(target(Math.max(w >> k, 1), Math.max(h >> k, 1)));
    this.targets = [this.resolved, ...this.chain];
    const frame = gl.createFramebuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, frame);
    const format = this.isDeep ? gl.RGBA16F : gl.RGBA8;
    const samples = Math.min(4, gl.getInternalformatParameter(gl.RENDERBUFFER, format, gl.SAMPLES)[0] ?? 0);
    this.buffers = [[format, gl.COLOR_ATTACHMENT0], [gl.DEPTH_COMPONENT24, gl.DEPTH_ATTACHMENT]].map(([kind, at]) => {
      const buffer = gl.createRenderbuffer();
      gl.bindRenderbuffer(gl.RENDERBUFFER, buffer);
      gl.renderbufferStorageMultisample(gl.RENDERBUFFER, samples, kind, w, h);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, at, gl.RENDERBUFFER, buffer);
      return buffer;
    });
    this.main = { frame, w, h };
    this.targets.push(this.main);
  }

  /** Finds the distance and the middle of a camera, so that its points just fill a part of the screen. */
  #fit(camera, [left, top, width, height]) {
    const [w, h] = this.#size;
    const { f, r, u } = axes(camera.yaw, camera.pitch);
    const want = [((left + width / 2) / w) * 2 - 1, 1 - ((top + height / 2) / h) * 2];
    let target = [0, 0, 0];
    let far = 14;
    for (let i = 0; i < 40; i++) {
      const eye = target.map((v, k) => v - f[k] * far);
      const xs = [];
      const ys = [];
      for (const point of camera.points) {
        const v = point.map((p, k) => p - eye[k]);
        const depth = Math.max(dot(v, f), 0.5);
        xs.push(dot(v, r) / depth / FOV / (w / h));
        ys.push(dot(v, u) / depth / FOV);
      }
      const [x0, x1, y0, y1] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
      const off = [((x0 + x1) / 2 - want[0]) * far * FOV * (w / h), ((y0 + y1) / 2 - want[1]) * far * FOV];
      target = target.map((v, k) => v + r[k] * off[0] + u[k] * off[1]);
      far *= mix(1, clamp(Math.max((x1 - x0) / ((2 * width) / w), (y1 - y0) / ((2 * height) / h)), 0.5, 2), 0.7);
    }
    Object.assign(camera, { target, far });
  }

  /** Whether the device took the graphics card away, so that nothing can be drawn. */
  get isLost() {
    return this.#gl.isContextLost();
  }

  /** Where a place of the scene is on the page, in CSS pixels. */
  project([x, y, z]) {
    const m = this.view;
    const at = (k) => m[k] * x + m[4 + k] * y + m[8 + k] * z + m[12 + k];
    return [((at(0) / at(3) + 1) / 2) * this.#size[0], ((1 - at(1) / at(3)) / 2) * this.#size[1]];
  }

  /** The place on the ground below a point of the page. */
  #ground(px, py) {
    if (!this.axes) return undefined; // Nothing is drawn yet.
    const [x, y] = [((px / this.#size[0]) * 2 - 1) * FOV * (this.#size[0] / this.#size[1]), (1 - (py / this.#size[1]) * 2) * FOV];
    const { f, r, u } = this.axes;
    const d = f.map((v, k) => v + r[k] * x + u[k] * y);
    if (d[1] > -0.02) return undefined;
    const far = -this.eye[1] / d[1];
    return [this.eye[0] + d[0] * far, this.eye[2] + d[2] * far];
  }

  // ---- What the visitor does ----

  /** Rubs the rust off below the finger. */
  rub(px, py) {
    const at = this.#ground(px, py);
    this.#wanted = [px / this.#size[0] - 0.5, py / this.#size[1] - 0.5];
    if (!at) return;
    const [cx, cy] = at.map((v) => (v / FIELD + 0.5) * RUBBED);
    const wide = 4.2;
    for (let y = Math.max(Math.floor(cy - wide), 0); y <= Math.min(cy + wide, RUBBED - 1); y++) {
      for (let x = Math.max(Math.floor(cx - wide), 0); x <= Math.min(cx + wide, RUBBED - 1); x++) {
        const near = 1 - Math.hypot(x - cx, y - cy) / wide;
        const i = y * RUBBED + x;
        if (near > 0) this.#rubbed[i] = Math.min(255, this.#rubbed[i] + near * 110);
      }
    }
    this.#isRubbed = true;
    if (Math.random() < 0.5) this.#burst([at[0], 0.2, at[1]], 1, [0.9, 0.35, 0.1], 0.5);
  }

  /** A blow on the plate, which runs through its tiles. */
  strike(px, py) {
    const at = this.#ground(px, py);
    if (at && !this.isStill) this.#tap = [...at, 0];
  }

  ignite() {
    this.isHot = true;
    this.#age = this.isStill ? 1e3 : 0;
    this.#burst([0, 0.7, 0], 70, [1.6, 0.6, 0.15], 1.6);
  }

  /** Throws sparks, unless the visitor wants no motion. */
  #burst([x, y, z], count, tint, force) {
    if (this.isStill) return;
    for (let i = 0; i < count && this.#sparks.length < 260; i++) {
      const [a, up] = [Math.random() * 6.283, Math.random()];
      const out = (0.4 + Math.random()) * force;
      this.#sparks.push({ at: [x, y, z], by: [Math.cos(a) * out, (1 + up * 2) * force * 1.3, Math.sin(a) * out], age: 0, life: 0.5 + Math.random() * 0.9, tint, falls: 5 });
    }
  }

  // ---- The network ----

  /** The place for the name of a node: on its front, or above it. */
  over(name) {
    if (name === "phone-1") return [...this.#phoneAt(1.35)];
    const [x, z] = PLACES[name];
    const { f } = this.axes;
    if (name in HEIGHTS) return [x - f[0] * BLOCK, HEIGHTS[name] * 0.42, z - f[2] * BLOCK];
    return [x, name === "internet" ? 1.35 : 2.95, z];
  }

  #phoneAt(y) {
    const [a, b] = STREET;
    return [mix(a[0], b[0], this.#shownPlace), y, mix(a[1], b[1], this.#shownPlace)];
  }

  /** Shows a state of the run, which `Run.stateAfter` returns. */
  show({ phone, ready, xn, n4 }) {
    this.#place = phone.place;
    this.#phoneOn = phone.state === "registered";
    for (const way of this.#ways) {
      const [a, b] = way.ends;
      const isUp = {
        "gnb-1 gnb-2": xn, "gnb-1 amf": ready.has("gnb-1"), "gnb-2 amf": ready.has("gnb-2"), "smf upf": n4,
        "gnb-1 upf": phone.address && phone.gnb === "gnb-1", "gnb-2 upf": phone.address && phone.gnb === "gnb-2",
        "upf internet": phone.address,
      }[`${a} ${b}`];
      way.isUp = Boolean(isUp);
    }
  }

  placePhone(place) {
    this.#place = place;
  }

  get place() {
    return this.#place;
  }

  /** Shows a message with `done` of its way behind it, or a node that restarts. */
  showStep(step, done) {
    for (const way of this.#ways) way.strength = 0;
    if (step.kind !== "message") {
      this.#packet = undefined;
      if (step.kind === "fault" && this.#broken.step !== step) {
        this.#broken = { step, node: step.node, age: 0 };
        this.#burst(this.over(step.node), 60, [1.5, 0.25, 0.2], 1.3);
      }
      return;
    }
    const { from, to, lost } = step;
    const at = lost ? Math.min(done, 0.5) : done;
    if (done > 0) this.#glow[from] = Math.max(this.#glow[from] ?? 0, 1 - done * 0.4);
    if (done > 0.85 && !lost) this.#glow[to] = 1;
    const way = this.#ways.find(({ ends }) => ends.includes(from) && ends.includes(to));
    let place;
    if (way) {
      const isForward = way.ends[0] === from;
      Object.assign(way, { head: isForward ? at : 1 - at, direction: isForward ? 1 : -1, strength: done > 0 && done < 1 ? 1 : 0.35 });
      place = way.curve(way.head);
    } else {
      const end = (name) => (name === "phone-1" ? this.#phoneAt(0.75) : [PLACES[name][0], 2.35, PLACES[name][1]]);
      if (![from, to].every((name) => name === "phone-1" || name in PLACES)) return void (this.#packet = undefined);
      const [a, b] = [end(from), end(to)];
      place = shapes.bent(a, [a[0], Math.max(a[1], b[1]) + 0.3, a[2]], [b[0], Math.max(a[1], b[1]) + 0.3, b[2]], b)(at);
      this.#packet = { place, start: a, done, isRadio: true };
    }
    if (lost && done >= 0.5 && this.#broken.step !== step) {
      this.#broken = { step, age: 0 };
      this.#burst(place, 46, [1.6, 0.22, 0.16], 0.9);
    }
    this.#packet = done >= 1 || (lost && done >= 0.5) ? undefined : { ...(way ? {} : this.#packet), place };
  }

  rest() {
    this.#packet = undefined;
    for (const way of this.#ways) way.strength = 0;
  }

  // ---- A frame ----

  frame(passed) {
    const dt = Math.min(passed, 0.1);
    this.#watchSpeed(passed);
    this.#time += this.isStill ? 0 : dt;
    this.#age += dt;
    this.#tap[2] += dt;
    this.#broken.age += dt;
    this.#heat = mix(this.#heat, this.isHot ? 1 : 0.0, 1 - Math.exp(-dt * (this.isHot ? 1.7 : 4)));
    this.#shownPlace = mix(this.#shownPlace, this.#place, this.isStill ? 1 : 1 - Math.exp(-dt * 9));
    for (const name in this.#glow) this.#glow[name] *= Math.exp(-dt * 1.5);
    for (const way of this.#ways) way.warmth = mix(way.warmth, way.isUp ? 1 : 0, 1 - Math.exp(-dt * 3));
    this.#sway = this.#sway.map((v, i) => mix(v, this.isStill ? 0 : this.#wanted[i], 1 - Math.exp(-dt * 2.5)));
    this.#sparks = this.#sparks.filter((spark) => (spark.age += dt) < spark.life);
    for (const { at, by, falls } of this.#sparks) {
      by[1] -= falls * dt;
      for (let k = 0; k < 3; k++) at[k] += by[k] * dt;
      if (falls > 0 && at[1] < 0.03) (at[1] = 0.03), (by[1] *= -0.35), (by[0] *= 0.6), (by[2] *= 0.6);
    }
    // Embers rise from the core while it runs.
    if (this.isHot && !this.isStill && Math.random() < dt * 9) {
      const a = Math.random() * 6.283;
      const speed = 0.25 + Math.random() * 0.5;
      this.#sparks.push({ at: [Math.cos(a) * 0.4, 0.5, Math.sin(a) * 0.4], by: [Math.cos(a * 3) * 0.16, speed, Math.sin(a * 5) * 0.16], age: 0, life: 3, tint: [1.1, 0.38, 0.08], falls: 0 });
    }
    if (this.#isRubbed) this.#upload(dt);
    this.#draw();
  }

  /** Draws fewer points if this device needs too long for a frame. */
  #watchSpeed(passed) {
    if (this.#fixed || passed > 0.5) return;
    const [sum, count] = this.#slow;
    this.#slow = [sum + passed, count + 1];
    if (count < 40) return;
    if (sum / count > 0.024 && this.#scale > 0.7) {
      this.#scale *= 0.8;
      this.resize(...this.#size, this.#rects);
    }
    this.#slow = [0, 0];
  }

  /** The rust comes back after a while. */
  #upload(dt) {
    this.fade = (this.fade ?? 0) + dt * 7;
    if (this.fade >= 1) {
      const less = Math.floor(this.fade);
      this.fade -= less;
      let any = 0;
      for (let i = 0; i < this.#rubbed.length; i++) any |= this.#rubbed[i] = Math.max(this.#rubbed[i] - less, 0);
      this.#isRubbed = any > 0;
    }
    const gl = this.#gl;
    gl.activeTexture(gl.TEXTURE1);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, RUBBED, RUBBED, gl.RED, gl.UNSIGNED_BYTE, this.#rubbed);
  }

  #camera() {
    const { name, network, end } = this.#cameras;
    const t = this.isEnding ? 0 : ease(this.morph);
    const from = this.isEnding ? end : name;
    const drift = this.isStill ? 0 : 1;
    const yaw = mix(from.yaw, network.yaw, t) + drift * (Math.sin(this.#time * 0.23) * 0.035 + this.#sway[0] * 0.16);
    const pitch = mix(from.pitch, network.pitch, t) + drift * (Math.sin(this.#time * 0.17) * 0.018 + this.#sway[1] * 0.08);
    const far = mix(from.far, network.far, t);
    const target = from.target.map((v, k) => mix(v, network.target[k], t));
    this.axes = axes(yaw, pitch);
    const { f, r, u } = this.axes;
    this.eye = target.map((v, k) => v - f[k] * far);
    const [near, last] = [0.5, 60];
    const lens = new Float32Array([1 / FOV / (this.#size[0] / this.#size[1]), 0, 0, 0, 0, 1 / FOV, 0, 0, 0, this.isEnding ? -this.shift : 0, (last + near) / (near - last), -1, 0, 0, (2 * last * near) / (near - last), 0]);
    this.view = times(lens, looking(this.eye, r, u, f));
  }

  /** Everything but the tiles: shape, kind, place and size, then stretch, rust, heat and a number. */
  *#things() {
    const morph = this.isEnding ? 1 : this.morph;
    const heat = this.#heat * (this.isStill ? 1 : 0.94 + 0.06 * Math.sin(this.#time * 5.1) * Math.sin(this.#time * 3.3));
    yield ["nut", SOLID, [0, 0, 0, 1], [1, 0.42, heat, 0.3]];
    yield ["disc", MELT, [0, 0.36, 0, 1], [1, 0, heat, 0.3]];
    if (morph < 0.55) {
      for (const [i, { letter, x, z, size, rust }] of this.letters.entries()) {
        const y = -0.5 * part(morph, 0.04 + chance(i) * 0.14, 0.34 + chance(i) * 0.14);
        yield [letter, SOLID, [x, y, z, size], [0.62 / 0.34, rust, 0, i * 0.13]];
      }
    }
    if (morph <= 0.3) return;
    const rise = (i, height) => (part(morph, 0.36 + i * 0.045, 0.66 + i * 0.045) - 1) * (height + 0.2);
    for (const [i, name] of FUNCTIONS.entries()) {
      const [x, z] = PLACES[name];
      const height = HEIGHTS[name];
      const isBroken = this.#broken.node === name && this.#broken.age < 1.6;
      const y = rise(i, height) + (isBroken && !this.isStill ? Math.sin(this.#broken.age * 70) * 0.03 * Math.exp(-this.#broken.age * 4) : 0);
      // The NSSF takes no part, so it is almost cold.
      const own = isBroken ? 0.02 : name === "nssf" ? heat * 0.06 : heat * (0.34 + 0.75 * this.#glow[name] + (this.selected === name ? 0.3 : 0));
      const stretch = height / 0.62 / BLOCK;
      yield ["nut", SOLID, [x, y, z, BLOCK], [stretch, 0.46 - x * 0.07, own, i * 0.21 + 0.1]];
      yield ["disc", MELT, [x, y + height * 0.8, z, BLOCK], [1, 0, own, i * 0.37]];
    }
    for (const [i, name] of ["gnb-1", "gnb-2"].entries()) {
      const [x, z] = PLACES[name];
      yield ["mast", SOLID, [x, rise(5 + i, 3), z, 1], [1, 0.42 - i * 0.12, 0, i * 0.4]];
    }
    yield ["globe", SOLID, [PLACES.internet[0], rise(7, 1.4), PLACES.internet[1], 1], [1, 0.25, 0, 0.7]];
    const lift = this.isStill ? 0 : Math.sin(this.#time * 1.7) * 0.03;
    const at = this.#phoneAt(rise(7, 1.4) + lift);
    yield ["phone", SOLID, [...at, 1], [1, 0.2, 0, 0.9]];
    yield ["screen", SCREEN, [...at, 1], [1, 0, this.#phoneOn ? 0.55 + 0.6 * this.#glow["phone-1"] : 0.03 + 0.4 * this.#glow["phone-1"], 0]];
  }

  #draw() {
    const gl = this.#gl;
    if (gl.isContextLost()) return;
    this.#camera();
    const things = [...this.#things()];
    const morph = this.isEnding ? 1 : this.morph;
    const pipesRise = part(morph, 0.72, 0.98);

    const drawThings = (at, withPipes) => {
      const thing = (mesh, kind, place, look) => {
        gl.uniform1i(at.uKind, kind);
        gl.bindVertexArray(mesh.array);
        gl.vertexAttrib4f(3, ...place);
        gl.vertexAttrib4f(4, ...look);
        gl.drawArrays(gl.TRIANGLES, 0, mesh.count);
      };
      for (const [name, kind, place, look] of things) thing(this.#meshes[name], kind, place, look);
      if (pipesRise > 0) {
        for (const { mesh, head, direction, strength, warmth } of this.#ways) {
          if (withPipes) gl.uniform4f(at.uPipe, head, direction, strength * this.#heat, warmth * 0.32 * this.#heat);
          thing(mesh, PIPE, [0, (pipesRise - 1) * 2.4, 0, 1], [1, 0.36, 0, head * 0]);
        }
      }
      gl.uniform1i(at.uKind, TILE);
      gl.bindVertexArray(this.#meshes.tile.array);
      gl.drawArraysInstanced(gl.TRIANGLES, 0, this.#meshes.tile.count, this.#meshes.tile.instances);
    };

    gl.enable(gl.DEPTH_TEST);
    gl.disable(gl.BLEND);
    let { program, at } = this.#programs.shadow;
    gl.useProgram(program);
    gl.bindFramebuffer(gl.FRAMEBUFFER, this.shadowTarget);
    gl.viewport(0, 0, SHADOWS, SHADOWS);
    gl.clear(gl.DEPTH_BUFFER_BIT);
    gl.enable(gl.POLYGON_OFFSET_FILL);
    gl.polygonOffset(1.5, 3);
    gl.uniformMatrix4fv(at.uSun, false, this.sun);
    gl.uniform1f(at.uWave, this.#age);
    gl.uniform3fv(at.uTap, this.#tap);
    drawThings(at, false);
    gl.disable(gl.POLYGON_OFFSET_FILL);

    ({ program, at } = this.#programs.surface);
    gl.useProgram(program);
    gl.bindFramebuffer(gl.FRAMEBUFFER, this.main.frame);
    gl.viewport(0, 0, this.main.w, this.main.h);
    gl.clearColor(0.0065, 0.0055, 0.0055, 1);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    gl.uniformMatrix4fv(at.uView, false, this.view);
    gl.uniformMatrix4fv(at.uSun, false, this.sun);
    gl.uniform1i(at.uNoise, 0);
    gl.uniform1i(at.uRubbed, 1);
    gl.uniform1i(at.uShadow, 2);
    gl.uniform3fv(at.uEye, this.eye);
    gl.uniform1f(at.uTime, this.#time);
    gl.uniform1f(at.uCore, this.#heat);
    gl.uniform1f(at.uWave, this.#age);
    gl.uniform3fv(at.uTap, this.#tap);
    gl.uniform2f(at.uLamp, Math.sin(this.#time * 0.31) * 0.5 + this.#sway[0] * 1.4 - this.morph * 0.4, this.#sway[1] * 0.8);
    gl.uniform4f(at.uFog, 0, mix(0, 2.6, morph), mix(2.6, 5, morph), mix(10, 13, morph));
    const spark = this.#packet?.place ?? [0, -9, 0];
    gl.uniform4f(at.uSpark, ...spark, this.#packet ? 0.5 * this.#heat : 0);
    gl.uniform3f(at.uSparkColor, 2.2, 0.85, 0.25);
    drawThings(at, true);
    this.#drawPoints();

    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, this.main.frame);
    gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, this.resolved.frame);
    gl.blitFramebuffer(0, 0, this.main.w, this.main.h, 0, 0, this.main.w, this.main.h, gl.COLOR_BUFFER_BIT, gl.NEAREST);
    this.#finish();
  }

  #drawPoints() {
    const gl = this.#gl;
    const list = [];
    const flicker = this.isStill ? 1 : 0.92 + 0.08 * Math.sin(this.#time * 7.3);
    if (this.#heat > 0.01) list.push(0, 0.55, 0, 4.6, 0.2 * this.#heat * flicker, 0.055 * this.#heat, 0.01 * this.#heat, 1);
    for (const { at, age, life, tint } of this.#sparks) {
      const g = (1 - age / life) ** 1.5 * 2.6;
      list.push(...at, 0.085, tint[0] * g, tint[1] * g, tint[2] * g, 1);
    }
    if (this.#packet) {
      const { place, start, done, isRadio } = this.#packet;
      list.push(...place, 0.95, 1.1, 0.42, 0.1, 1, ...place, 0.3, 6, 3.4, 1.4, 1);
      if (isRadio) {
        for (const lag of [0, 0.22, 0.44]) {
          const grown = done - lag;
          if (grown > 0) list.push(...start, 0.3 + grown * 3.4, (1 - grown) * 0.9, (1 - grown) * 0.38, (1 - grown) * 0.12, 0);
        }
      }
    }
    if (list.length === 0) return;
    const { program, at } = this.#programs.points;
    gl.useProgram(program);
    gl.uniformMatrix4fv(at.uView, false, this.view);
    gl.uniform1f(at.uSize, this.main.h / FOV / 2);
    gl.bindVertexArray(this.pointArray);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.pointBuffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(list), gl.DYNAMIC_DRAW);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE);
    gl.depthMask(false);
    gl.drawArrays(gl.POINTS, 0, list.length / 8);
    gl.depthMask(true);
    gl.disable(gl.BLEND);
  }

  #finish() {
    const gl = this.#gl;
    gl.disable(gl.DEPTH_TEST);
    gl.bindVertexArray(this.empty);
    const pass = (name, from, to, set = () => {}) => {
      const { program, at } = this.#programs[name];
      gl.useProgram(program);
      gl.bindFramebuffer(gl.FRAMEBUFFER, to?.frame ?? null);
      gl.viewport(0, 0, to?.w ?? this.main.w, to?.h ?? this.main.h);
      gl.activeTexture(gl.TEXTURE3);
      gl.bindTexture(gl.TEXTURE_2D, from.texture);
      gl.uniform1i(at.uFrom, 3);
      set(at);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    };
    let from = this.resolved;
    for (const [i, to] of this.chain.entries()) {
      pass("shrink", from, to, (at) => gl.uniform1f(at.uFirst, i === 0 ? 1 : 0));
      from = to;
    }
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE);
    for (let k = this.chain.length - 1; k > 0; k--) pass("grow", this.chain[k], this.chain[k - 1]);
    gl.disable(gl.BLEND);
    pass("finish", this.resolved, undefined, (at) => {
      gl.activeTexture(gl.TEXTURE4);
      gl.bindTexture(gl.TEXTURE_2D, this.chain[0].texture);
      gl.uniform1i(at.uBloom, 4);
      gl.uniform1f(at.uTime, this.#time);
    });
  }
}
