// The programs for the graphics card: metal and rust with one lamp, the glow of the core and of what moves.

const HEAD = `#version 300 es
precision highp float;
precision highp int;
precision highp sampler2DShadow;
`;

const MOVE = `
uniform float uWave;
uniform vec3 uTap;
uniform int uKind;
in vec3 aPlace; in vec3 aFacing; in float aAlong;
in vec4 iPlace;    // Where it is, and its scale.
in vec4 iLook;     // Stretch upwards, rust, heat, and a number that makes each one different.
out float vWave;
float ring(float d, float at, float wide) { float x = (d - at) / wide; return exp(-x * x); }
vec3 moved() {
  vec3 p = aPlace * iPlace.w * vec3(1., iLook.x, 1.) + iPlace.xyz;
  vWave = 0.;
  if (uKind == 0) {
    float d = length(iPlace.xz);
    float w = ring(d, uWave * 7.5, 1.3) * exp(-uWave * .55) * smoothstep(0., .1, uWave);
    float t = ring(length(iPlace.xz - uTap.xy), uTap.z * 6., .9) * exp(-uTap.z * 2.4) * .6;
    p.y += w * .55 + t * .4;
    vWave = w + t;
  }
  return p;
}
`;

export const SURFACE = [
  HEAD + `uniform mat4 uView; uniform mat4 uSun;` + MOVE + `
out vec3 vPlace; out vec3 vFacing; out vec3 vOwn; out vec3 vShape; out vec4 vSun; out float vAlong; flat out vec4 vLook;
void main() {
  vec3 p = moved();
  vPlace = p; vFacing = aFacing; vShape = aPlace; vAlong = aAlong; vLook = iLook;
  vOwn = aPlace * iPlace.w * vec3(1., iLook.x, 1.) + iPlace.xyz * vec3(1., 0., 1.) + iLook.w * vec3(3.7, 5.1, 1.3);
  vSun = uSun * vec4(p + aFacing * .03, 1.);
  gl_Position = uView * vec4(p, 1.);
}`,
  HEAD + `
uniform int uKind;
uniform vec3 uEye; uniform float uTime; uniform float uCore; uniform float uAge;
uniform vec4 uSpark; uniform vec3 uSparkColor;
uniform vec4 uFog;       // Middle, where it starts, where nothing is left.
uniform vec4 uPipe;      // Head, direction, strength, rest.
uniform vec2 uLamp;
uniform sampler2D uNoise; uniform sampler2D uRubbed; uniform sampler2DShadow uShadow;
in vec3 vPlace; in vec3 vFacing; in vec3 vOwn; in vec3 vShape; in vec4 vSun; in float vAlong; in float vWave; flat in vec4 vLook;
out vec4 color;

vec3 hot(float t) { t = max(t, 0.); return vec3(2.6 * t, 1.15 * t * t, .5 * t * t * t * t); }
float box(vec2 p, vec2 b, float w) { vec2 q = 1. - smoothstep(b - w, b + w, abs(p)); return q.x * q.y; }
// What stands around the metal: a dim hall with a long cold lamp and a low warm one.
vec3 hall(vec3 d, float r) {
  vec3 c = mix(vec3(.022, .018, .017), vec3(.075, .082, .095), smoothstep(-.2, 1., d.y));
  vec2 p = d.xz / max(d.y, .1);
  float w = .12 + r * 1.1;
  c += vec3(1.5, 1.62, 1.8) * box(p - vec2(.55 + uLamp.x, -.5 + uLamp.y), vec2(.2, 2.6), w * .8) / (1. + r * 2.5);
  c += vec3(1.3, .62, .3) * box(p - vec2(-1.7 + uLamp.x, .4), vec2(.3, 1.8), w) / (1. + r * 1.6);
  return c;
}
float shade() {
  vec3 s = vSun.xyz / vSun.w * .5 + .5;
  if (any(greaterThan(abs(s - .5), vec3(.499)))) return 1.;
  float t = 0.; const float e = 1.1 / 1024.;
  for (int x = 0; x < 2; x++) for (int y = 0; y < 2; y++) t += texture(uShadow, vec3(s.xy + (vec2(x, y) * 2. - 1.) * e, s.z - .0015));
  vec2 rim = abs(s.xy - .5);
  return mix(t * .25, 1., smoothstep(.42, .49, max(rim.x, rim.y)));
}
vec3 lit(vec3 n, vec3 v, vec3 l, vec3 base, vec3 f0, float a, float most) {
  float nl = dot(n, l); if (nl <= 0.) return vec3(0.);
  vec3 h = normalize(l + v); float nh = max(dot(n, h), 0.), nv = max(dot(n, v), .05);
  float q = nh * nh * (a * a - 1.) + 1.;
  float d = a * a / (3.14 * q * q);
  float k = a * .5; float g = 1. / ((nl * (1. - k) + k) * (nv * (1. - k) + k) * 4.);
  vec3 f = f0 + (1. - f0) * pow(1. - max(dot(h, v), 0.), 5.);
  return (base / 3.14 + f * min(d * g, most)) * nl;
}
void main() {
  vec3 n = normalize(vFacing), v = normalize(uEye - vPlace);
  float away = smoothstep(uFog.z, uFog.w, length(vPlace.xz - uFog.xy));
  vec3 dark = vec3(.0065, .0055, .0055);
  if (away >= 1.) { color = vec4(dark, 1.); return; }

  if (uKind == 2) { // The melt inside a nut.
    vec2 p = vShape.xz; float r = length(p);
    float a = texture(uNoise, p * .33 + vec2(uTime * .013, -uTime * .009) + vLook.w).r;
    float b = texture(uNoise, p * .55 - vec2(uTime * .017, uTime * .011) + a * .25).g;
    float t = 1.02 - r * r * 1.5 + (a + b - 1.) * 1.9;
    float heat = vLook.z;
    vec3 crust = vec3(.02, .012, .01) * (.5 + a);
    color = vec4(mix(crust + hot(t * heat) * heat * 1.25, dark, away), 1.);
    return;
  }
  if (uKind == 4) { // The screen of the phone.
    float bars = step(.5, fract(vAlong * 9.)) * step(abs(vAlong), .4);
    color = vec4(vec3(.02) + vLook.z * mix(vec3(.55, .2, .06), vec3(2.2, 1.5, .9), bars), 1.);
    return;
  }

  // The side from which the texture is laid on.
  vec3 q = vOwn * .21, w = abs(n); vec2 uv; vec3 tx, ty;
  if (w.y > .55) { uv = q.xz; tx = vec3(1, 0, 0); ty = vec3(0, 0, 1); }
  else if (w.x > w.z) { uv = q.zy; tx = vec3(0, 0, 1); ty = vec3(0, 1, 0); }
  else { uv = q.xy; tx = vec3(1, 0, 0); ty = vec3(0, 1, 0); }
  vec4 s = texture(uNoise, uv), f = texture(uNoise, uv * 3.7 + .31);
  const float e = 1.5 / 512.;
  vec4 sx = texture(uNoise, uv + vec2(e, 0)), sy = texture(uNoise, uv + vec2(0, e));

  float rubbed = texture(uRubbed, vPlace.xz / 24. + .5).r;
  float much = vLook.y - rubbed * 1.15;
  float h = s.r * .72 + f.g * .28, hx = sx.r * .72 + f.g * .28, hy = sy.r * .72 + f.g * .28;
  float edge = 1. - much;
  float rust = smoothstep(edge - .035, edge + .035, h);
  float rx = smoothstep(edge - .035, edge + .035, hx), ry = smoothstep(edge - .035, edge + .035, hy);
  vec2 bump = vec2(rx - rust, ry - rust) * .9 + rust * vec2(sx.g - s.g, sy.g - s.g) * 6. + (1. - rust) * vec2(sx.b - s.b, sy.b - s.b) * .22;
  vec3 m = normalize(n - (tx * bump.x + ty * bump.y));

  float tone = uKind == 0 ? .3 : 1.; // The ground is darker than what stands on it.
  vec3 steel = vec3(.6, .62, .65) * tone * (.6 + .6 * s.b) * (1. - .35 * smoothstep(edge - .16, edge, h));
  vec4 g = texture(uNoise, uv * 11.3 + .7);
  vec3 ox = mix(vec3(.05, .017, .01), vec3(.40, .115, .028), smoothstep(.25, .8, s.g * .45 + f.r * .3 + g.g * .25));
  ox = mix(ox, vec3(.62, .25, .07), smoothstep(.55, .95, f.g * .6 + g.r * .4) * .55) * mix(.42, 1.15, step(.5, tone));
  float rough = mix(.27 + .2 * s.b, .93, rust);
  vec3 base = mix(vec3(0.), ox, rust), f0 = mix(steel, vec3(.035), rust);

  // Seams between plates and the ground below them get no light.
  float deep = uKind == 0 ? smoothstep(-.16, .0, vShape.y) : 1.;
  float low = uKind == 0 ? 1. : .45 + .55 * smoothstep(0., .5, vPlace.y);

  vec3 sun = normalize(vec3(-.55, .8, -.5));
  vec3 c = lit(m, v, sun, base, f0, rough * rough, uKind == 0 ? .5 : 4.) * vec3(2.7, 2.65, 2.6) * shade();
  vec3 up = hall(m, 1.);
  c += base * (up * .8 + vec3(.05)) * low;
  float fres = pow(1. - max(dot(m, v), 0.), 5.);
  vec3 r = reflect(-v, m);
  c += hall(r, rough) * (f0 + (max(vec3(1. - rough), f0) - f0) * fres) * low * mix(1., .25, rust) * (uKind == 0 ? 1. : 2.1);

  vec3 to = vec3(0., .95, 0.) - vPlace; float d2 = dot(to, to);
  c += lit(m, v, normalize(to), base * 1.6, f0, max(rough * rough, .2), 8.) * hot(.95) * uCore * 5. / (.7 + d2);
  to = uSpark.xyz - vPlace; d2 = dot(to, to);
  c += lit(m, v, normalize(to), base * 1.6, f0, max(rough * rough, .2), 8.) * uSparkColor * uSpark.w / (.12 + d2);
  c *= deep;

  if (uKind == 0) c += hot(vWave * 1.1) * (.06 * vWave + 1.6 * vWave * (1. - smoothstep(-.12, .0, vShape.y)));
  if (uKind == 1) { // The inside of a nut catches the light of its melt.
    float inside = 1. - smoothstep(.6, .72, length(vShape.xz));
    c += hot(.8) * vLook.z * inside * .55 * smoothstep(-.1, .5, vShape.y);
  }
  if (uKind == 3) {
    float x = (uPipe.x - vAlong) * uPipe.y;
    float g = x > 0. ? exp(-x * 4.5) : exp(x * 45.);
    c += hot(.35 + g) * g * uPipe.z * 1.6 + hot(.5) * uPipe.w * (.55 + .45 * s.r);
  }
  color = vec4(mix(c, dark, away), 1.);
}`,
];

export const SHADOW = [
  HEAD + `uniform mat4 uSun;` + MOVE + `void main() { gl_Position = uSun * vec4(moved(), 1.); }`,
  HEAD + `void main() {}`,
];

export const POINTS = [
  HEAD + `uniform mat4 uView; uniform float uSize; in vec4 aSpot; in vec4 aTint; out vec4 vTint;
void main() { gl_Position = uView * vec4(aSpot.xyz, 1.); gl_PointSize = clamp(aSpot.w * uSize / gl_Position.w, 1., 900.); vTint = aTint; }`,
  HEAD + `in vec4 vTint; out vec4 color;
void main() {
  float r = length(gl_PointCoord * 2. - 1.); if (r > 1.) discard;
  float g = vTint.a > .5 ? pow(1. - r, 2.) : smoothstep(.12, .0, abs(r - .8));
  color = vec4(vTint.rgb * g, 0.);
}`,
];

const SCREEN = HEAD + `out vec2 uv; void main() { uv = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 2.; gl_Position = vec4(uv * 2. - 1., 0., 1.); }`;

export const SHRINK = [SCREEN, HEAD + `uniform sampler2D uFrom; uniform float uFirst; in vec2 uv; out vec4 color;
void main() {
  vec2 e = .75 / vec2(textureSize(uFrom, 0));
  vec3 c = vec3(0.);
  for (int i = 0; i < 4; i++) {
    vec3 s = min(texture(uFrom, uv + e * (vec2(i & 1, i >> 1) * 2. - 1.)).rgb, vec3(14.));
    c += uFirst > .5 ? s * smoothstep(.7, 2.4, max(s.r, max(s.g, s.b))) : s;
  }
  color = vec4(c * .25, 1.);
}`];

export const GROW = [SCREEN, HEAD + `uniform sampler2D uFrom; in vec2 uv; out vec4 color;
void main() {
  vec2 e = 1. / vec2(textureSize(uFrom, 0));
  vec3 c = texture(uFrom, uv).rgb * 4.;
  for (int i = 0; i < 4; i++) c += texture(uFrom, uv + e * (vec2(i & 1, i >> 1) * 2. - 1.)).rgb * 2.;
  color = vec4(c / 12., 1.);
}`];

export const FINISH = [SCREEN, HEAD + `uniform sampler2D uFrom; uniform sampler2D uBloom; uniform float uTime; in vec2 uv; out vec4 color;
void main() {
  vec3 c = texture(uFrom, uv).rgb + texture(uBloom, uv).rgb * .2;
  c *= 1.1;
  c = clamp(c * (2.51 * c + .03) / (c * (2.43 * c + .59) + .14), 0., 1.);
  c = pow(c, vec3(1. / 2.2));
  float g = fract(sin(dot(gl_FragCoord.xy + fract(uTime) * 61., vec2(12.9898, 78.233))) * 43758.5453);
  vec2 q = uv - .5; c *= 1. - dot(q, q) * .8;
  color = vec4(c + (g - .5) * .022, 1.);
}`];
