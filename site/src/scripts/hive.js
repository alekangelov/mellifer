// The hive: one WebGL2 honeycomb for the whole page. Cells are real geometry
// (rim, wall, honey surface), instanced; every cell has a heat that eases
// towards what the director (main.js) asks for. No library.

const R3 = Math.sqrt(3);
const COLS = 36;
const ROWS = 23;
const MAX_SPRITES = 1200;

const COMB_VS = `#version 300 es
precision highp float;
layout(location=0) in vec3 aP;
layout(location=1) in vec3 aN;
layout(location=2) in float aPart;
layout(location=3) in vec4 iA;
layout(location=4) in vec3 iH;
uniform mat4 uVP;
uniform float uTime;
uniform vec4 uBoom[8]; // x, y, how far it has run, how strong
out float vB;
out vec3 vW; out vec3 vN; out vec3 vL;
flat out float vPart; flat out vec3 vH; flat out float vSeed;
void main(){
  vec3 p = aP;
  float fill = mix(-1.25, -.3, smoothstep(0., 1., iH.x));
  if (aPart > 1.5) p.z = fill + .02 * sin(uTime * 1.1 + iA.z * 40.);
  p.z += iA.w;
  // a landing: a ring runs out and lifts the cells it passes
  vB = 0.;
  for (int i = 0; i < 8; i++) {
    float e = distance(iA.xy, uBoom[i].xy) - uBoom[i].z;
    vB += uBoom[i].w * exp(-e * e * (e > 0. ? .5 : .12));
  }
  p.z += vB * 1.5;
  vL = vec3(aP.xy, p.z - iA.w - vB * 1.5 - fill);
  vW = p + vec3(iA.xy, 0.);
  vN = aN; vPart = aPart; vH = iH; vSeed = iA.z;
  gl_Position = uVP * vec4(vW, 1.);
}`;

const COMB_FS = `#version 300 es
precision highp float;
in vec3 vW; in vec3 vN; in vec3 vL; in float vB;
flat in float vPart; flat in vec3 vH; flat in float vSeed;
uniform vec3 uEye; uniform vec3 uPtr; uniform vec2 uKey; uniform vec3 uMoon; uniform vec4 uVeil; uniform vec2 uRes; uniform float uSpill; uniform float uFade; uniform float uTime; uniform float uFog; uniform float uFront;
out vec4 o;
// Light has no colour here: white, a little cool, like a screen in a dark room.
const vec3 HONEY = vec3(.62, .67, .74);
const vec3 DEEP = vec3(.11, .125, .15);
float hash(vec2 p){ return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453); }
void main(){
  vec3 n = normalize(vN), v = normalize(uEye - vW);
  float h = vH.x, s = vH.y * uSpill;
  h *= .96 + .04 * sin(uTime * (.6 + vSeed * .5) + vSeed * 50.);
  vec3 wax = vec3(.048, .05, .053) * (.75 + .5 * vSeed);
  vec3 c = vec3(0.);
  // a cool moon from the upper left; never honey
  vec3 L = normalize(vec3(-.55, .7, .5));
  float dif = max(dot(n, L), 0.);
  float spec = pow(max(dot(n, normalize(L + v)), 0.), 42.);
  float open = vPart < .5 ? smoothstep(-1., -.1, vL.z + mix(-1.25, -.3, smoothstep(0., 1., vH.x))) : vPart < 1.5 ? exp(min(vL.z, 1.3) * 1.1 - 1.5) : .12;
  vec2 uv = gl_FragCoord.xy / uRes;
  float veil = mix(.1, 1., smoothstep(uVeil.z, uVeil.w, dot(uv, uVeil.xy)));
  open *= max(veil, uFront);
  c += (wax * (dif * 1.3 + .1) + vec3(.8, .88, 1.) * spec * .28) * uKey.x * open * exp(-dot(vW.xy - uMoon.xy, vW.xy - uMoon.xy) / (uMoon.z * uMoon.z));
  // the pointer is a torch
  vec3 d = uPtr - vW; float dl = dot(d, d); vec3 ld = d / sqrt(dl);
  float tor = max(dot(n, ld), 0.) / (1. + dl * .9);
  float ts = pow(max(dot(n, normalize(ld + v)), 0.), 30.) / (1. + dl * .5);
  c += (wax * tor * 5. + vec3(.95, .97, 1.) * ts * .55) * uKey.y * open;
  // light from inside
  float r = length(vL.xy);
  if (vPart > 1.5) {
    // Honey is a liquid: the light sits under the surface and bends on its
    // way out, the surface climbs the wall and mirrors a window above.
    float men = smoothstep(.45, .8, r), e = smoothstep(0., .75, h);
    vec2 rip = .05 * vec2(sin(vL.y * 6. + uTime * .25 + vSeed * 40.), cos(vL.x * 5. + uTime * .2 + vSeed * 23.));
    vec3 q = normalize(vec3(rip - vL.xy / max(r, .001) * men * .9, 1.));
    vec3 tr = refract(-v, q, .69);
    vec2 f = vL.xy + tr.xy / max(-tr.z, .2) * .55;
    float pool = exp(-dot(f, f) * 3.);
    c += h * mix(mix(DEEP, HONEY * .95, e), vec3(.9, .95, 1.) * 2.6, pool * e) * mix(1., .34, men);
    float F = .03 + .97 * pow(1. - max(dot(q, v), 0.), 5.);
    float box = smoothstep(.945, .992, dot(reflect(-v, q), normalize(vec3(-.35, .75, .55))));
    c += vec3(.9, .95, 1.) * box * (.12 + F) * 1.7 * e * smoothstep(.15, .6, h);
  } else if (vPart > .5) {
    float up = max(vL.z, 0.);
    c += h * mix(DEEP, HONEY, exp(-up * 5.)) * exp(-up * 2.6) * 1.5;
  } else {
    float inner = (1. - smoothstep(.8, .95, r)) * step(-.5, n.z - .1);
    c += h * vec3(.4, .44, .5) * (.1 + .5 * inner) + h * vec3(.8, .86, 1.) * pow(max(dot(n, normalize(L + v)), 0.), 24.) * .5;
    c += s * HONEY * (.035 + .2 * max(1. - n.z, 0.) + .1 * (1. - inner));
  }
  if (vPart < 1.5) c += s * DEEP * .12 * (vPart < .5 ? 1. : .2 + 1.6 * smoothstep(.1, 1.2, vL.z));
  if (vPart < .5) c += vB * vec3(.5, .56, .64) * (.1 + .5 * dif + spec);
  else c += vB * DEEP * .9 * (vPart > 1.5 ? .5 : 1.);
  // finished work waits for you: flat and still, a little brighter
  c *= 1. + .25 * smoothstep(.2, .7, vH.z);
  // the moon and the torch reach only so far; the rest is night
  float dist = length(uEye - vW);
  c *= exp(-max(dist - uFog, 0.) * .11) * uFade;
  float m = max(c.r, max(c.g, c.b)) + 1e-5;
  c *= (1. - exp(-m * 1.55)) / m;
  c = pow(c, vec3(1. / 2.2));
  c += (hash(gl_FragCoord.xy + fract(uTime)) - .5) * .018 * step(.002, c.r + c.b);
  o = vec4(max(c, 0.), uFront * uFade);
}`;

const GLOW_VS = `#version 300 es
precision highp float;
layout(location=0) in vec2 aP;
layout(location=3) in vec4 iA;
layout(location=4) in vec3 iH;
uniform mat4 uVP; uniform float uSize; uniform vec3 uX; uniform vec3 uY;
out vec2 vP; flat out vec2 vH;
void main(){
  float h = iH.x;
  vP = aP; vH = iH.xz;
  float s = h < .012 ? 0. : uSize * (.65 + .35 * h);
  gl_Position = uVP * vec4(vec3(iA.xy, .1) + (uX * aP.x + uY * aP.y) * s, 1.);
}`;
const GLOW_FS = `#version 300 es
precision highp float;
in vec2 vP; flat in vec2 vH; uniform float uGlow; out vec4 o;
void main(){
  float d = length(vP);
  if (d > 1.) discard;
  float g = exp(-d * d * 5.) * (1. - d) + .35 * exp(-d * d * 40.);
  vec3 k = vec3(.46, .51, .58) * g * vH.x * uGlow;
  k += (fract(sin(dot(gl_FragCoord.xy, vec2(12.9898, 78.233))) * 43758.5453) - .5) * .008 * smoothstep(0., .01, k.r);
  o = vec4(max(k, 0.), 0.);
}`;

const BEE_VS = `#version 300 es
precision highp float;
layout(location=0) in vec2 aP;
layout(location=3) in vec4 iP;
layout(location=4) in vec4 iD;
uniform mat4 uVP; uniform vec3 uX; uniform vec3 uY;
out vec2 vP; flat out vec4 vD;
void main(){
  vP = aP; vD = iD;
  vec3 w = vec3(iD.xy, 0.);
  vec2 t = vec2(dot(w, uX), dot(w, uY));
  t = length(t) > 1e-5 ? normalize(t) : vec2(1., 0.);
  vec2 q = vec2(aP.x * t.x - aP.y * t.y, aP.x * t.y + aP.y * t.x) * iP.w;
  gl_Position = uVP * vec4(iP.xyz + uX * q.x + uY * q.y, 1.);
}`;
const BEE_FS = `#version 300 es
precision highp float;
in vec2 vP; flat in vec4 vD; uniform float uTime; out vec4 o;
float ell(vec2 p, vec2 r){ return (length(p / r) - 1.) * min(r.x, r.y); }
void main(){
  float d = length(vP);
  float px = fwidth(vP.x) * 1.2;
  if (d > 1.) discard;
  vec3 honey = vec3(1., .72, .1); // the bees are the only colour on the page
  if (vD.w < .25) { // a grain of the trail
    float a = exp(-d * d * 4.) * (1. - d) * vD.z;
    o = vec4(honey * a, a); return;
  }
  float glow = exp(-d * d * 6.) * .12 * (1. - d);
  vec2 p = vP * 1.9;
  float beat = .75 + .25 * sin(uTime * 90. + vD.z * 50.);
  vec2 w = vec2(p.x - .1, abs(p.y));
  float a = .62;
  vec2 q = vec2(w.x * cos(a) + (w.y - .1) * sin(a), -w.x * sin(a) + (w.y - .1) * cos(a));
  float wing = smoothstep(.1, -.08, ell(q - vec2(.02, .34), vec2(.2, .42 * beat)));
  float body = smoothstep(px, -px, ell(p - vec2(-.16, 0.), vec2(.46, .235)));
  float thorax = smoothstep(px, -px, ell(p - vec2(.2, 0.), vec2(.19, .2)));
  float head = smoothstep(px, -px, ell(p - vec2(.4, 0.), vec2(.12, .13)));
  float stripe = smoothstep(-px * 3.2, px * 3.2, abs(fract((p.x + .6) * 3.2) - .5) - .25);
  vec3 col = honey * glow + vec3(.75, .8, .85) * wing * .42;
  float al = max(wing * .25, glow);
  vec3 b = mix(vec3(.07, .035, .01), honey * 1.05, stripe) * (.72 + .5 * smoothstep(.25, -.1, abs(p.y)));
  col = mix(col, b, body); al = max(al, body);
  col = mix(col, vec3(.42, .24, .06), thorax); al = max(al, thorax);
  col = mix(col, vec3(.08, .05, .03), head); al = max(al, head);
  o = vec4(col, al) * clamp(vD.w - .25, 0., 1.);
}`;

function program(gl, vs, fs) {
  const p = gl.createProgram();
  for (const [t, src] of [[gl.VERTEX_SHADER, vs], [gl.FRAGMENT_SHADER, fs]]) {
    const s = gl.createShader(t);
    gl.shaderSource(s, src);
    gl.compileShader(s);
    gl.attachShader(p, s);
  }
  gl.linkProgram(p);
  p.finish = () => {
    if (!gl.getProgramParameter(p, gl.LINK_STATUS)) {
      throw new Error(gl.getProgramInfoLog(p) + gl.getAttachedShaders(p).map((s) => gl.getShaderInfoLog(s)).join());
    }
    p.u = {};
    for (let i = 0; i < gl.getProgramParameter(p, gl.ACTIVE_UNIFORMS); i++) {
      const n = gl.getActiveUniform(p, i).name;
      p.u[n] = gl.getUniformLocation(p, n);
    }
  };
  return p;
}

// One open cell: hexagonal outside, a little rounder inside, like wax.
function cell(seg) {
  const v = [];
  const hex = (a, r) => {
    const k = Math.PI / 3;
    const m = ((((a + Math.PI / 6) % k) + k) % k) - k / 2;
    return (r * Math.cos(k / 2)) / Math.cos(m);
  };
  const ring = (r, round, z) => (i) => {
    const a = (i / seg) * Math.PI * 2 + Math.PI / 6;
    const q = hex(a, r) * (1 - round) + r * 0.93 * round;
    return [Math.cos(a) * q, Math.sin(a) * q, z, a];
  };
  const rings = [
    [ring(1.0, 0, -1.4), -1, 0],
    [ring(1.0, 0, -0.07), -0.75, 0.66],
    [ring(0.925, 0.08, 0), -0.05, 1],
    [ring(0.86, 0.22, -0.015), 0.35, 0.93],
    [ring(0.8, 0.34, -0.1), 0.95, 0.3],
  ];
  const put = (p, n, part) => v.push(p[0], p[1], p[2], ...n, part);
  const nr = (p, k, z) => [-Math.cos(p[3]) * k, -Math.sin(p[3]) * k, z];
  for (let j = 0; j < 4; j++) {
    const [A, ak, az] = rings[j], [B, bk, bz] = rings[j + 1];
    for (let i = 0; i < seg; i++) {
      const a = A(i), b = A(i + 1), c = B(i), d = B(i + 1);
      for (const [p, k, z] of [[a, ak, az], [b, ak, az], [c, bk, bz], [b, ak, az], [d, bk, bz], [c, bk, bz]]) put(p, nr(p, k, z), 0);
    }
  }
  const T = ring(0.8, 0.34, -0.1), B = ring(0.77, 0.34, -1.4), F = ring(0.79, 0.34, 0);
  for (let i = 0; i < seg; i++) {
    const a = T(i), b = T(i + 1), c = B(i), d = B(i + 1);
    for (const p of [a, b, c, b, d, c]) put(p, nr(p, 1, 0.05), 1);
  }
  const rimWall = v.length / 7;
  for (let i = 0; i < seg; i++) for (const p of [[0, 0, 0], F(i), F(i + 1)]) put(p, [0, 0, 1], 2);
  return { data: new Float32Array(v), rimWall, count: v.length / 7 };
}

const norm = (a) => { const l = Math.hypot(...a) || 1; return a.map((x) => x / l); };
const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];

export class Hive {
  constructor(canvas) {
    const gl = canvas.getContext('webgl2', { alpha: true, antialias: true, premultipliedAlpha: true, powerPreference: 'high-performance' });
    if (!gl) throw new Error('no webgl2');
    Object.assign(this, { gl, canvas, scale: 1, compiled: false, nb: 0 });
    this.comb = program(gl, COMB_VS, COMB_FS);
    this.glow = program(gl, GLOW_VS, GLOW_FS);
    this.bee = program(gl, BEE_VS, BEE_FS);

    const pos = [];
    this.at = new Map();
    this.near = [];
    for (let r = -ROWS; r <= ROWS; r++) {
      for (let c = -COLS; c <= COLS; c++) {
        this.at.set(c + ',' + r, pos.length / 4);
        const seed = Math.abs(Math.sin(c * 127.1 + r * 311.7) * 43758.5453) % 1;
        pos.push((c + (r & 1) * 0.5) * R3, r * 1.5, seed, (seed - 0.5) * 0.16);
      }
    }
    for (let r = -ROWS; r <= ROWS; r++) {
      for (let c = -COLS; c <= COLS; c++) {
        const o = r & 1;
        this.near.push([[1, 0], [-1, 0], [o, 1], [o - 1, 1], [o, -1], [o - 1, -1]].map(([a, b]) => this.at.get(c + a + ',' + (r + b)) ?? -1));
      }
    }
    this.pos = new Float32Array(pos);
    this.n = pos.length / 4;
    this.heat = new Float32Array(this.n);
    this.want = new Float32Array(this.n);
    this.hs = new Float32Array(this.n * 3);
    // 0 working, 1 finished
    this.white = new Float32Array(this.n);
    this.whiten = new Map();

    this.geo = cell(Math.min(innerWidth, innerHeight) < 600 ? 18 : 30);
    const buf = (data, use = gl.STATIC_DRAW) => {
      const b = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, b);
      gl.bufferData(gl.ARRAY_BUFFER, data, use);
      return b;
    };
    // each entry: buffer, stride, then [location, size, offset, divisor]
    const vao = (...parts) => {
      const a = gl.createVertexArray();
      gl.bindVertexArray(a);
      for (const [b, stride, ...at] of parts) {
        gl.bindBuffer(gl.ARRAY_BUFFER, b);
        for (const [i, n, off, div] of at) {
          gl.enableVertexAttribArray(i);
          gl.vertexAttribPointer(i, n, gl.FLOAT, false, stride, off);
          gl.vertexAttribDivisor(i, div);
        }
      }
      gl.bindVertexArray(null);
      return a;
    };
    const mesh = [buf(this.geo.data), 28, [0, 3, 0, 0], [1, 3, 12, 0], [2, 1, 24, 0]];
    const quad = [buf(new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1])), 8, [0, 2, 0, 0]];
    const cells = [buf(this.pos), 16, [3, 4, 0, 1]];
    this.hbuf = buf(this.hs, gl.DYNAMIC_DRAW);
    this.sprites = new Float32Array(MAX_SPRITES * 8);
    this.bbuf = buf(this.sprites, gl.DYNAMIC_DRAW);
    this.fpos = new Float32Array(6 * 4);
    this.fbuf = buf(this.fpos, gl.DYNAMIC_DRAW);
    const heat = [this.hbuf, 12, [4, 3, 0, 1]];
    this.vComb = vao(mesh, cells, heat);
    this.vGlow = vao(quad, cells, heat);
    this.vBee = vao(quad, [this.bbuf, 32, [3, 4, 0, 1], [4, 4, 16, 1]]);
    this.vFront = vao(mesh, [this.fbuf, 16, [3, 4, 0, 1]], [buf(new Float32Array(18)), 12, [4, 3, 0, 1]]);
    this.resize();
  }

  /** Shaders compile in the background; true once they can be used. */
  ready() {
    if (this.compiled) return true;
    const gl = this.gl;
    const ext = gl.getExtension('KHR_parallel_shader_compile');
    const all = [this.comb, this.glow, this.bee];
    if (ext && !all.every((p) => gl.getProgramParameter(p, ext.COMPLETION_STATUS_KHR))) return false;
    all.forEach((p) => p.finish());
    return (this.compiled = true);
  }

  resize() {
    const c = this.canvas;
    const dpr = Math.min(devicePixelRatio || 1, innerWidth < 700 ? 1.6 : 1.75) * this.scale;
    this.w = c.clientWidth || innerWidth;
    this.h = c.clientHeight || innerHeight;
    const w = Math.round(this.w * dpr), h = Math.round(this.h * dpr);
    if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
  }

  /** The cell nearest to a place on the comb. */
  cellAt(x, y) {
    const r = Math.round(y / 1.5);
    return this.at.get(Math.round(x / R3 - (r & 1) * 0.5) + ',' + r) ?? 0;
  }
  xy(i) { return [this.pos[i * 4], this.pos[i * 4 + 1]]; }

  camera({ x, y, z = 0, d, pitch, yaw, sx, sy }) {
    const s = Math.sin(pitch);
    const back = [Math.sin(yaw) * s, -Math.cos(yaw) * s, Math.cos(pitch)];
    const eye = [x + back[0] * d, y + back[1] * d, z + back[2] * d];
    const X = norm(cross([-Math.sin(yaw), Math.cos(yaw), 0], back)), Y = cross(back, X);
    const f = 1 / Math.tan(0.3), a = this.w / this.h, near = 0.4, far = 140;
    const A = (far + near) / (near - far), B = (2 * far * near) / (near - far);
    const m = new Float32Array(16);
    for (let i = 0; i < 4; i++) {
      const vx = i < 3 ? X[i] : -dot(X, eye), vy = i < 3 ? Y[i] : -dot(Y, eye), vz = i < 3 ? back[i] : -dot(back, eye);
      m[i * 4] = (f / a) * vx - sx * vz;
      m[i * 4 + 1] = f * vy - sy * vz;
      m[i * 4 + 2] = A * vz + (i === 3 ? B : 0);
      m[i * 4 + 3] = -vz;
    }
    Object.assign(this, { eye, X, Y, Z: back, vp: m, d, f, a, sx, sy });
  }

  /** World to CSS pixels. */
  project(x, y, z = 0) {
    const m = this.vp;
    const w = m[3] * x + m[7] * y + m[11] * z + m[15];
    return [
      ((m[0] * x + m[4] * y + m[8] * z + m[12]) / w * 0.5 + 0.5) * this.w,
      (0.5 - (m[1] * x + m[5] * y + m[9] * z + m[13]) / w * 0.5) * this.h,
      w,
    ];
  }

  /** CSS pixels to the plane z above the comb. */
  unproject(cx, cy, z = 0) {
    const vx = (((cx / this.w) * 2 - 1 - this.sx) * this.a) / this.f, vy = (1 - (cy / this.h) * 2 - this.sy) / this.f;
    const dir = [0, 1, 2].map((i) => this.X[i] * vx + this.Y[i] * vy - this.Z[i]);
    const t = (z - this.eye[2]) / dir[2];
    return t > 0 && t < 90 ? [this.eye[0] + dir[0] * t, this.eye[1] + dir[1] * t] : null;
  }

  /** A place in front of the lens: right, up (in units at that depth), away. */
  lens(x, y, z) {
    const lx = x - (this.sx * this.a / this.f) * z, ly = y - (this.sy / this.f) * z;
    return [0, 1, 2].map((i) => this.eye[i] + this.X[i] * lx + this.Y[i] * ly - this.Z[i] * z);
  }

  sprite(...v) {
    if (this.nb < MAX_SPRITES) this.sprites.set(v, this.nb++ * 8);
  }

  /** A bee between two places, `t` of the way, with its trail behind it. */
  fly(a, b, t, seed, { size = 0.42, high = 1.8, trail = 26, fade = 1 } = {}) {
    if (t <= 0 || t >= 1) return;
    const dx = b[0] - a[0], dy = b[1] - a[1], len = Math.hypot(dx, dy) || 1;
    const nx = -dy / len, ny = dx / len, bow = (seed - 0.5) * len * 0.5;
    const at = (k) => {
      const e = k * k * (3 - 2 * k), s = Math.sin(Math.PI * k);
      const o = bow * s + Math.sin(k * 21 + seed * 30) * 0.13 * s + Math.sin(k * 9 + seed * 11) * 0.3 * s;
      return [a[0] + dx * e + nx * o, a[1] + dy * e + ny * o, -0.2 + s ** 0.6 * high + Math.sin(k * 16 + seed * 20) * 0.1 * s];
    };
    const p = at(t), q = at(Math.min(t + 0.012, 1));
    const ends = Math.min(1, t * 14, (1 - t) * 14) * fade;
    for (let i = 1; i <= trail; i++) {
      const k = t - i * Math.min(0.011, (size * 0.17) / len);
      if (k <= 0) break;
      const g = at(k), f = 1 - i / trail;
      this.sprite(g[0], g[1], g[2], size * (0.18 + 0.14 * f), 1, 0, 0.34 * f * f * ends, 0);
    }
    this.sprite(p[0], p[1], p[2], size, q[0] - p[0], q[1] - p[1], seed, 0.25 + ends);
  }

  render(s) {
    const gl = this.gl, { dt, time } = s, H = this.heat, W = this.want;
    const k = 1 - Math.exp(-dt / (s.ease ?? 0.42)), off = 1 - Math.exp(-dt / Math.min(s.ease ?? 0.42, 0.13));
    for (let i = 0; i < this.n; i++) {
      H[i] += (W[i] - H[i]) * (W[i] < H[i] ? off : k);
      if (H[i] < 0.004 && W[i] < 0.004) H[i] = 0;
    }
    for (let i = 0; i < this.n; i++) {
      let t = 0, w = 0;
      const nb = this.near[i];
      for (let j = 0; j < 6; j++) if (nb[j] >= 0) { t += H[nb[j]] * (1 - 0.4 * this.white[nb[j]]); w += H[nb[j]] * this.white[nb[j]]; }
      const goal = this.whiten.get(i) ?? 0;
      this.white[i] += (goal - this.white[i]) * (1 - Math.exp(-dt / 0.3));
      this.hs[i * 3] = H[i];
      this.hs[i * 3 + 1] = Math.min(t * 0.4, 1.4);
      // an empty cell takes the colour of the light beside it
      const own = Math.min(H[i] * 3, 1);
      this.hs[i * 3 + 2] = this.white[i] * own + (t > 0.01 ? Math.min(w / t, 1) : 0) * (1 - own);
    }
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.depthMask(true);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    if (s.fade < 0.004) { this.nb = 0; return; }
    gl.bindBuffer(gl.ARRAY_BUFFER, this.hbuf);
    gl.bufferSubData(gl.ARRAY_BUFFER, 0, this.hs);

    const u = this.comb.u;
    gl.useProgram(this.comb);
    gl.disable(gl.BLEND);
    gl.enable(gl.DEPTH_TEST);
    gl.uniformMatrix4fv(u.uVP, false, this.vp);
    gl.uniform3fv(u.uEye, this.eye);
    gl.uniform3fv(u.uPtr, s.ptr);
    gl.uniform2f(u.uKey, s.key, s.torch);
    gl.uniform1f(u.uFade, s.fade);
    gl.uniform3fv(u.uMoon, s.moon ?? [0, 0, 1e3]);
    gl.uniform1f(u.uTime, time % 1000);
    gl.uniform1f(u.uFog, this.d + (s.fog ?? 2));
    gl.uniform1f(u.uFront, 0);
    gl.uniform4fv(u['uBoom[0]'], s.booms);
    gl.uniform1f(u.uSpill, s.spill ?? 1);
    gl.uniform4fv(u.uVeil, s.veil ?? [0, 0, -2, -1]);
    gl.uniform2f(u.uRes, this.canvas.width, this.canvas.height);
    gl.bindVertexArray(this.vComb);
    gl.drawArraysInstanced(gl.TRIANGLES, 0, this.geo.count, this.n);

    gl.enable(gl.BLEND);
    gl.depthMask(false);
    gl.disable(gl.DEPTH_TEST);
    gl.blendFunc(gl.ONE_MINUS_DST_COLOR, gl.ONE);
    const billboard = (p) => {
      gl.useProgram(p);
      gl.uniformMatrix4fv(p.u.uVP, false, this.vp);
      gl.uniform3fv(p.u.uX, this.X);
      gl.uniform3fv(p.u.uY, this.Y);
    };
    billboard(this.glow);
    gl.uniform1f(this.glow.u.uSize, s.glowSize ?? 4.6);
    gl.uniform1f(this.glow.u.uGlow, (s.glow ?? 0.3) * s.fade);
    gl.bindVertexArray(this.vGlow);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, this.n);

    if (this.nb) {
      gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
      billboard(this.bee);
      gl.uniform1f(this.bee.u.uTime, time % 1000);
      gl.bindBuffer(gl.ARRAY_BUFFER, this.bbuf);
      gl.bufferSubData(gl.ARRAY_BUFFER, 0, this.sprites, 0, this.nb * 8);
      gl.bindVertexArray(this.vBee);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, this.nb);
      this.nb = 0;
    }

    if (s.front?.length) {
      gl.disable(gl.BLEND);
      gl.enable(gl.DEPTH_TEST);
      gl.depthMask(true);
      gl.clear(gl.DEPTH_BUFFER_BIT);
      s.front.forEach((f, i) => this.fpos.set(f, i * 4));
      gl.bindBuffer(gl.ARRAY_BUFFER, this.fbuf);
      gl.bufferSubData(gl.ARRAY_BUFFER, 0, this.fpos);
      gl.useProgram(this.comb);
      gl.uniform2f(u.uKey, 1.15, s.torch);
      gl.uniform1f(u.uFog, 90);
      gl.uniform3f(u.uMoon, 0, 0, 1e4);
      gl.uniform1f(u.uFront, 1);
      gl.uniform1f(u.uFade, 1);
      gl.bindVertexArray(this.vFront);
      gl.drawArraysInstanced(gl.TRIANGLES, 0, this.geo.rimWall, s.front.length);
    }
    gl.bindVertexArray(null);
  }
}
