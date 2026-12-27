// Shapes for the scene, as triangles: nuts, letters, pipes, masts. Each point has a place, a direction that it
// faces, and how far along a pipe it is: seven numbers.

const TAU = Math.PI * 2;
const SIDES = 48;

const sub = (a, b) => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const unit = (a) => {
  const length = Math.hypot(...a) || 1;
  return a.map((x) => x / length);
};

/** Distance of a hexagon's edge in a direction, for one whose corners are 1 away. A corner points north. */
const hexagon = (angle) => Math.cos(Math.PI / 6) / Math.cos((angle % (TAU / 6)) - Math.PI / 6);

/**
 * A shape turned on a lathe, whose rings can also be hexagons.
 * @param {["hex" | "round", number, number][]} rings Kind, radius and height, from the outside bottom to the inside.
 */
export function turned(rings) {
  const out = [];
  const place = ([kind, r, y], i) => {
    const a = (i / SIDES) * TAU;
    const d = kind === "hex" ? r * hexagon(a + 1e-9) : r;
    return [d * Math.sin(a), y, -d * Math.cos(a)];
  };
  for (let k = 0; k + 1 < rings.length; k++) {
    const [low, high] = [rings[k], rings[k + 1]];
    const isRound = low[0] === "round" && high[0] === "round";
    const wide = low[1] >= high[1] ? low : high;
    for (let i = 0; i < SIDES; i++) {
      const [a, b, c, d] = [place(low, i), place(low, i + 1), place(high, i), place(high, i + 1)];
      const facing = (at) => {
        if (!isRound) return unit(cross(sub(c, a), sub(place(wide, i + 1), place(wide, i))));
        const angle = (at / SIDES) * TAU;
        const [s, t] = [Math.sin(angle), -Math.cos(angle)];
        const [dr, dy] = [high[1] - low[1], high[2] - low[2]];
        return unit([s * dy, -dr, t * dy]);
      };
      const [m, n] = [facing(i), facing(i + 1)];
      for (const [p, q] of [[a, m], [b, n], [c, m], [b, n], [d, n], [c, m]]) out.push(...p, ...q, 0);
    }
  }
  return out;
}

/** A flat outline with holes, pushed up from the ground, with a cut edge. Its y points north. */
export function raised({ rings, triangles }, height, cut) {
  const out = [];
  const inner = [];
  for (const ring of rings) {
    const count = ring.length;
    const at = (i) => ring[(i + count) % count];
    // The solid is always on the left.
    const left = ring.map((p, i) => {
      const q = at(i + 1);
      const l = Math.hypot(q[0] - p[0], q[1] - p[1]) || 1;
      return [-(q[1] - p[1]) / l, (q[0] - p[0]) / l];
    });
    const corners = ring.map((p, i) => {
      const [a, b] = [left[(i + count - 1) % count], left[i]];
      const dot = a[0] * b[0] + a[1] * b[1];
      const s = cut / Math.max(1 + dot, 0.35);
      return { inset: [p[0] + (a[0] + b[0]) * s, p[1] + (a[1] + b[1]) * s], isSmooth: dot > 0.8, mean: unit([a[0] + b[0], a[1] + b[1], 0]) };
    });
    inner.push(...corners.map(({ inset }) => inset));
    for (let i = 0; i < count; i++) {
      const j = (i + 1) % count;
      const face = (k) => (corners[k].isSmooth ? corners[k].mean : left[i]);
      const push = (p, y, n, up) => out.push(p[0], y, -p[1], ...unit([-n[0], up, n[1]]), 0);
      const quad = (p, q, y, r, s, z, up) => {
        push(p, y, face(i), up), push(q, y, face(j), up), push(r, z, face(i), up);
        push(q, y, face(j), up), push(s, z, face(j), up), push(r, z, face(i), up);
      };
      quad(ring[i], ring[j], 0, ring[i], ring[j], height - cut, 0);
      quad(ring[i], ring[j], height - cut, corners[i].inset, corners[j].inset, height, 1);
    }
  }
  for (const i of triangles) out.push(inner[i][0], height, -inner[i][1], 0, 1, 0, 0);
  return out;
}

/** A plate with round corners, for `raised`. */
export function plate(width, length, corner) {
  const ring = [];
  for (const [sx, sy, turn] of [[1, 1, 0], [-1, 1, 1], [-1, -1, 2], [1, -1, 3]]) {
    for (let k = 0; k <= 5; k++) {
      const a = ((turn + k / 5) * TAU) / 4;
      ring.push([sx * (width / 2 - corner) + corner * Math.cos(a), sy * (length / 2 - corner) + corner * Math.sin(a)]);
    }
  }
  return { rings: [ring], triangles: ring.slice(2).flatMap((_, i) => [0, i + 1, i + 2]) };
}

/** A pipe along a curve, which gives a place for each part of the way. */
export function pipe(curve, radius, steps = 28, sides = 10) {
  const out = [];
  const rings = [];
  for (let k = 0; k <= steps; k++) {
    const t = k / steps;
    const along = unit(sub(curve(Math.min(t + 0.01, 1)), curve(Math.max(t - 0.01, 0))));
    const side = unit(cross(along, Math.abs(along[1]) > 0.95 ? [1, 0, 0] : [0, 1, 0]));
    const up = cross(side, along);
    const middle = curve(t);
    rings.push(
      Array.from({ length: sides + 1 }, (_, i) => {
        const a = (i / sides) * TAU;
        const n = side.map((s, j) => s * Math.cos(a) + up[j] * Math.sin(a));
        return [...middle.map((m, j) => m + n[j] * radius), ...n, t];
      }),
    );
  }
  for (let k = 0; k < steps; k++) {
    for (let i = 0; i < sides; i++) {
      const [a, b, c, d] = [rings[k][i], rings[k][i + 1], rings[k + 1][i], rings[k + 1][i + 1]];
      out.push(...a, ...b, ...c, ...b, ...d, ...c);
    }
  }
  return out;
}

export const straight = (a, b) => (t) => a.map((x, i) => x + (b[i] - x) * t);

/** A curve from one place to another, pulled towards two others. */
export const bent = (a, b, c, d) => (t) =>
  a.map((x, i) => (1 - t) ** 3 * x + 3 * (1 - t) ** 2 * t * b[i] + 3 * (1 - t) * t * t * c[i] + t ** 3 * d[i]);

/** Moves a shape: first tilted towards the south, then turned, then shifted. */
export function moved(shape, { tilt = 0, turn = 0, by = [0, 0, 0] }) {
  const [ct, st, cy, sy] = [Math.cos(tilt), Math.sin(tilt), Math.cos(turn), Math.sin(turn)];
  const rotate = ([x, y, z]) => {
    const [v, w] = [y * ct - z * st, y * st + z * ct];
    return [x * cy + w * sy, v, -x * sy + w * cy];
  };
  const out = [];
  for (let i = 0; i < shape.length; i += 7) {
    const p = rotate(shape.slice(i, i + 3));
    out.push(p[0] + by[0], p[1] + by[1], p[2] + by[2], ...rotate(shape.slice(i + 3, i + 6)), shape[i + 6]);
  }
  return out;
}

export const nut = () =>
  turned([["hex", 1, 0], ["hex", 1, 0.52], ["round", 0.85, 0.62], ["round", 0.66, 0.62], ["round", 0.6, 0.56], ["round", 0.6, 0]]);

export const tile = () => turned([["hex", 1.135, -0.5], ["hex", 1.135, -0.035], ["hex", 1.1, 0], ["round", 0, 0]]);

export const disc = () => turned([["round", 0.61, 0], ["round", 0, 0]]);

/** A mast on three legs with three antennas. */
export function mast() {
  const height = 2.3;
  const parts = [turned([["hex", 0.5, 0], ["hex", 0.5, 0.16], ["hex", 0.44, 0.2], ["round", 0, 0.2]])];
  const leg = (k, y) => {
    const a = (k / 3) * TAU + 0.5;
    const r = 0.3 - (0.22 * y) / height;
    return [r * Math.sin(a), y + 0.15, r * Math.cos(a)];
  };
  for (let k = 0; k < 3; k++) {
    parts.push(pipe(straight(leg(k, 0), leg(k, height)), 0.028, 1, 6));
    for (let s = 0; s < 6; s++) {
      const y = (s / 6) * height;
      parts.push(pipe(straight(leg(k, y), leg(k + 1, y + height / 6)), 0.014, 1, 4));
    }
    const panel = raised(plate(0.2, 0.72, 0.04), 0.09, 0.02);
    const turn = (k / 3) * TAU + 0.5;
    parts.push(moved(panel, { tilt: Math.PI / 2, turn, by: [0.2 * Math.sin(turn), height - 0.05, 0.2 * Math.cos(turn)] }));
  }
  parts.push(pipe(straight([0, height, 0], [0, height + 0.62, 0]), 0.018, 1, 6));
  return parts.flat();
}

/** A globe of wires, for the internet. */
export function globe() {
  const parts = [turned([["hex", 0.45, 0], ["hex", 0.45, 0.12], ["hex", 0.4, 0.16], ["round", 0, 0.16]])];
  const r = 0.52;
  const y = 0.78;
  for (let k = 0; k < 4; k++) {
    const a = (k / 4) * Math.PI + 0.3;
    parts.push(pipe((t) => [r * Math.sin(t * TAU) * Math.cos(a), y + r * Math.cos(t * TAU), r * Math.sin(t * TAU) * Math.sin(a)], 0.02, 28, 5));
  }
  for (const h of [-0.27, 0, 0.27]) {
    const w = Math.sqrt(r * r - h * h);
    parts.push(pipe((t) => [w * Math.sin(t * TAU), y + h, w * Math.cos(t * TAU)], 0.02, 28, 5));
  }
  return parts.flat();
}

const LEAN = { tilt: 0.95, by: [0, 0.62, 0] };
/** The phone and its screen, turned so that they face the visitor. */
export const phone = (turn) => moved(raised(plate(0.62, 1.16, 0.12), 0.1, 0.025), { ...LEAN, turn });
export const screen = (turn) => {
  // How far along it is means how far down on the screen, for the lines of text.
  const flat = raised(plate(0.52, 1.02, 0.07), 0.012, 0.002).map((v, i, all) => (i % 7 === 6 ? all[i - 4] : v));
  return moved(moved(flat, { by: [0, 0.098, 0] }), { ...LEAN, turn });
};
