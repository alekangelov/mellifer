// The director. Scroll decides how awake the hive is: every section has a
// progress of 0 to 1 while it is pinned, `g` runs through all of them, and from
// those come the camera, the heat of each cell and the CSS variables.
import { Hive } from './hive.js';

const root = document.documentElement;
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
const lin = (x, a, b) => clamp((x - a) / (b - a));
const ramp = (x, a, b) => { const t = lin(x, a, b); return t * t * (3 - 2 * t); };
const out = (t) => 1 - (1 - t) ** 3;
const mix = (a, b, t) => a + (b - a) * t;
/** Up between a and b, down between c and d. */
const hump = (x, a, b, c, d) => ramp(x, a, b) * (1 - ramp(x, c, d));

if (root.classList.contains('live')) start();

function start() {
  const params = new URLSearchParams(location.search);
  const scenes = $$('[data-scene]').map((el) => ({ el, id: el.id, p: 0, stage: $('.stage', el), words: $('.words', el) }));
  const S = Object.fromEntries(scenes.map((s) => [s.id, s]));
  const PIN = 0.8; // the pinned part of a scene; the rest leads to the next one
  let vh = innerHeight, vw = innerWidth, portrait = false;

  let lastY = scrollY, shape = '';
  function measure() {
    const was = shape && where(lastY);
    for (const t of Object.values(tag).flat()) t.wide = 0;
    vh = innerHeight; vw = document.documentElement.clientWidth;
    portrait = vw / vh < 0.85;
    for (const s of scenes) {
      const r = s.el.getBoundingClientRect();
      s.top = r.top + scrollY;
      s.run = Math.max(r.height - s.stage.offsetHeight, 1);
    }
    for (const r of rolls) r.wide = $$('i', r).map((i) => i.offsetWidth);
    hive?.resize();
    // A turned phone or a dragged window stays in the scene it was in.
    const now = vw + '/' + S.lid.run;
    if (shape && now !== shape) { scrollTo({ top: whereIs(was), behavior: 'instant' }); lastY = scrollY; }
    shape = now;
  }

  /** The place on the page for a `g`: `where` the other way round. */
  function whereIs(g) {
    const i = Math.min(Math.floor(g), scenes.length - 1), s = scenes[i], f = g - i;
    const next = scenes[i + 1]?.top ?? s.top + s.run + vh;
    return f <= PIN ? s.top + s.run * (f / PIN) : mix(s.top + s.run, next, (f - PIN) / (1 - PIN));
  }

  function where(y) {
    let i = 0;
    while (i < scenes.length - 1 && y >= scenes[i + 1].top) i++;
    const s = scenes[i], d = y - s.top;
    if (d <= s.run) return i + PIN * clamp(d / s.run);
    const next = scenes[i + 1]?.top ?? s.top + s.run + vh;
    return i + PIN + (1 - PIN) * clamp((d - s.run) / Math.max(next - s.top - s.run, 1));
  }

  const vars = new WeakMap();
  /** Writes a CSS variable only when it changed. */
  function set(el, name, v) {
    const s = typeof v === 'number' ? String(Math.round(v * 1e4) / 1e4) : v;
    let m = vars.get(el);
    if (!m) vars.set(el, (m = {}));
    if (m[name] !== s) { m[name] = s; el.style.setProperty(name, s); }
  }
  /** On or off: the CSS takes it there in its own time, and out faster than in. */
  function step(el, name, v) {
    set(el, name, v > 0.5 ? 1 : 0);
    set(el, name + '-t', v > 0.5 ? '.9s' : '.3s');
  }
  function text(el, t) { if (el.textContent !== t) el.textContent = t; }

  // ------------------------------------------------------------- places
  let hive = null;
  const HOME = [0, 0];
  const BOX = [[0.8, 8.4], [6.9, 6.1], [8.6, -0.8]];
  const GPU = BOX[1];
  const HUB = [-22.5, -9];
  const TASK = [[-5.6, 1.5], [-2.9, 5.8], [2.7, 5.9], [5.6, 1.6], [3.4, -3.6]].map(([x, y]) => [HUB[0] + x, HUB[1] + y]);
  const LAND = [20, -10];
  const LINE = [[23.5, 3], [24.5, -3.6], [20, -9.5]];

  // g, then where the camera looks, from how far, and how it is tilted.
  // sx and sy move the picture on the screen; the last two are for phones.
  const L = LINE[2];
  const CAMS = [
    [0, { x: 1.8, y: 3.6, d: 22, pitch: 0.72, yaw: -0.2, sx: 0.36, sy: -0.02 }, { d: 34, sx: -0.1, sy: 0.42 }],
    [0.8, { x: 4, y: 5, d: 15, pitch: 0.6, yaw: -0.06, sx: 0.5, sy: 0.24 }, { d: 22, sx: 0.1, sy: 0.5 }],
    [1, { x: GPU[0], y: GPU[1], d: 16, pitch: 0.5, yaw: 0.12, sx: 0.62, sy: 0.26 }, { d: 24, sx: 0.3, sy: 0.6 }],
    [1.1, { x: GPU[0], y: GPU[1], d: 16, pitch: 0.5, yaw: 0.12, sx: 0.62, sy: 0.26 }, { d: 23, sx: 0.3, sy: 0.6 }],
    [1.34, { x: GPU[0], y: GPU[1], d: 18, pitch: 0.42, yaw: 0.12, sx: 0, sy: 0.14 }, { d: 39, sy: 0.2 }],
    [1.54, { x: GPU[0], y: GPU[1], d: 18, pitch: 0.42, yaw: 0.12, sx: 0, sy: 0.14 }, { d: 39, sy: 0.2 }],
    [1.7, { x: GPU[0], y: GPU[1], d: 16, pitch: 0.5, yaw: 0.12, sx: 0.62, sy: 0.26 }, { d: 24, sx: 0.3, sy: 0.6 }],
    [1.82, { x: GPU[0], y: GPU[1], d: 16, pitch: 0.5, yaw: 0.12, sx: 0.62, sy: 0.26 }, { d: 24, sx: 0.3, sy: 0.6 }],
    // a small light at the edge, while the page is about something else
    [2.06, { x: GPU[0], y: GPU[1], d: 62, pitch: 0.3, yaw: 0.1, sx: 0.88, sy: 0.66 }, { sx: 0.76, sy: 0.74, d: 74 }],
    [2.76, { x: GPU[0], y: GPU[1], d: 62, pitch: 0.3, yaw: 0, sx: 0.88, sy: 0.66 }, { sx: 0.76, sy: 0.74, d: 74 }],
    // the plan: straight from above, so the split reads as a drawing
    [3, { x: HUB[0], y: HUB[1] + 0.9, d: 23, pitch: 0.12, yaw: 0, sx: 0.28, sy: 0.04 }, { d: 36, sx: 0, sy: 0.2 }],
    [3.24, { x: HUB[0], y: HUB[1] + 0.9, d: 27.5, pitch: 0.02, yaw: 0, sx: 0.26, sy: -0.03 }, { d: 42, sx: 0, sy: 0.12 }],
    [3.56, { x: HUB[0], y: HUB[1] + 0.9, d: 26.5, pitch: 0.02, yaw: 0, sx: 0.26, sy: -0.03 }, { d: 41, sx: 0, sy: 0.12 }],
    [3.76, { x: HUB[0], y: HUB[1], d: 17, pitch: 0.3, yaw: 0, sx: 0.36, sy: 0.2 }, { d: 21, sx: 0, sy: 0.24 }],
    [3.835, { x: HUB[0], y: HUB[1], d: 17, pitch: 0.3, yaw: 0, sx: 0.36, sy: 0.2 }, { d: 21, sx: 0, sy: 0.24 }],
    [3.97, { x: HUB[0], y: HUB[1], d: 62, pitch: 0.3, yaw: -0.1, sx: -0.88, sy: -0.76 }, { d: 74, sx: 0.76, sy: 0.74 }],
    [4.8, { x: HUB[0], y: HUB[1], d: 62, pitch: 0.3, yaw: 0, sx: -0.88, sy: -0.76 }, { d: 74, sx: 0.76, sy: 0.74 }],
    [5, { x: HUB[0], y: HUB[1], d: 43, pitch: 0.34, yaw: 0.1, sx: 0.66, sy: 0.32 }, { d: 50, sx: 0.36, sy: -0.66 }],
    [5.75, { x: HUB[0], y: HUB[1], d: 46, pitch: 0.34, yaw: 0.1, sx: 0.67, sy: 0.32 }, { d: 48, sx: 0.36, sy: -0.66 }],
    [6, { x: LAND[0], y: LAND[1], d: 15, pitch: 1.14, yaw: 0.1, sx: 0.14, sy: -0.32 }, { d: 22, sx: 0, sy: -0.3 }],
    [6.8, { x: LAND[0], y: LAND[1] + 2, d: 14, pitch: 1.04, yaw: 0, sx: 0.36, sy: -0.22 }, { d: 22, sx: 0, sy: -0.3 }],
    [7.06, { x: L[0], y: L[1], d: 17, pitch: 0.7, yaw: -0.1, sx: 0, sy: 0 }, { d: 24 }],
    [7.66, { x: L[0], y: L[1], d: 50, pitch: 0.36, yaw: 0.1, sx: 0, sy: 0 }, { d: 64 }],
    [8, { x: L[0], y: L[1], d: 54, pitch: 0.34, yaw: 0.12, sx: 0, sy: 0 }, { d: 68 }],
  ];
  function camera(g) {
    let i = 0;
    while (i < CAMS.length - 2 && g >= CAMS[i + 1][0]) i++;
    const [a, A, Ap] = CAMS[i], [b, B, Bp] = CAMS[i + 1], t = ramp(g, a, b), c = {};
    for (const k in A) {
      const p = portrait && k in Ap ? Ap[k] : A[k], q = portrait && k in Bp ? Bp[k] : B[k];
      c[k] = k === 'd' ? p * (q / p) ** t : mix(p, q, t);
    }
    return c;
  }

  // ------------------------------------------------------------- booms
  // Something lands: the comb lifts in a ring, and the camera feels it.
  const booms = [], wave = new Float32Array(32);
  function boom([x, y], pow) {
    booms.push({ x, y, pow, at: clock });
    if (booms.length > 8) booms.shift();
  }
  /** Each once, as the page passes it on the way down. */
  const HITS = [
    [1.32, GPU, 1.1],
    [2.972, HUB, 1.2],
    ...TASK.map((t, k) => [3.2 + k * 0.0176, t, 0.4]),
    [3.608, HUB, 1.5],
    [4.93, HUB, 0.9],
    [5.5, HUB, 0.9],
    [6.035, LINE[0], 0.8],
    [6.205, LINE[1], 0.9],
    [6.375, LINE[2], 1.3],
    [7.06, L, 1.6],
    [7.53, L, 1.1],
  ].map(([at, to, pow]) => ({ at, to, pow, last: -9 }));
  let gone = null;
  function hits(g, now) {
    if (gone !== null && g > gone && g - gone < 0.3) for (const h of HITS) {
      if (gone < h.at && g >= h.at && now - h.last > 0.8) { h.last = now; boom(h.to, h.pow); }
    }
    gone = g;
  }
  /** The rings for the comb, and how hard the camera is hit. */
  function shake(cam, now) {
    let kick = 0;
    wave.fill(0);
    booms.forEach((b, i) => {
      const age = now - b.at;
      if (age > 3) return;
      wave.set([b.x, b.y, 26 * (1 - Math.exp(-age * 1.1)), b.pow * Math.min(age * 14, 1) * Math.exp(-age * 1.7)], i * 4);
      kick += b.pow * Math.exp(-age * 5.5) * Math.cos(age * 17) * Math.min(age * 30, 1);
    });
    kick = clamp(kick, -1.6, 1.6);
    cam.d *= 1 - 0.075 * kick;
    cam.sy += 0.016 * kick;
  }

  // -------------------------------------------------------------- hero
  const form = $('#prompt'), ask = $('#ask');
  const WORDS = ['Fix the flaky checkout test', 'Why is the build slow?', 'Upgrade to Swift 6.2'];
  let typed = 0, own = false, task = WORDS[0], sent = [], lit = [0, 0, 0], sendAt = Infinity;
  const born = performance.now() / 1000;
  function send(now, to) {
    sent.push({ at: now, to });
    boom(HOME, 1);
    if (sent.length > 14) sent.shift();
  }
  ask.addEventListener('input', () => { own = true; });
  ask.addEventListener('focus', () => { own = true; ask.placeholder = 'Type a task, press Enter'; });
  form.addEventListener('submit', (e) => {
    e.preventDefault();
    own = true;
    task = ask.value.trim() || task;
    ask.value = '';
    send(clock, [(sent.length + 1) % 3]);
    form.classList.remove('hit'); void form.offsetWidth; form.classList.add('hit');
  });
  /** The page types the first prompt itself, unless the visitor does. */
  function type(t) {
    if (own || typed < 0) return;
    const n = Math.floor((t - 0.6) * 28), w = WORDS[0];
    if (n > typed && n <= w.length) { typed = n; ask.value = w.slice(0, n); }
    if (n > w.length + 5) {
      typed = -1; ask.value = ''; ask.placeholder = 'Type a task, press Enter';
      form.classList.add('hit');
      send(clock, [0, 1, 2, 1, 0, 1, 2, 0, 1]);
    }
  }

  // ----------------------------------------------------------- the DOM
  const tag = {
    boxes: $$('#boxes li'), tasks: $$('#tasks li'), remote: $('#remote'), goal: $('#goal'), last: $('#last'),
  };
  const goalB = $('b', tag.goal), clockEl = $$('#clock span'), yoursL = $$('#yours h2 span'), remoteI = $('i', tag.remote);
  const rolls = $$('.roll'), folds = $$('.fold'), nums = $$('.num'), says = $$('.say');
  const place = (el, p, a) => {
    set(el, 'opacity', a);
    if (a > 0.004) el.style.transform = `translate3d(${p[0].toFixed(1)}px,${p[1].toFixed(1)}px,0)`;
  };
  const put = (el, w, a, dy = 0, z = 0) => {
    const p = hive.project(w[0], w[1], z);
    if (a > 0.004) el.wide ||= el.offsetWidth;
    place(el, [Math.max(10, Math.min(p[0], vw - (el.wide || 0) - (portrait ? 24 : 72))), Math.max(p[1] + dy, 186)], a);
  };

  const dom = {
    hero(p, g) {
      const o = ramp(g, 0.14, 0.8);
      set(S.hero.el, '--o', o);
      S.hero.el.classList.toggle('under', o > 0.02);
    },
    lid(p, g) {
      const el = S.lid.el, shut = ramp(p, 0.12, 0.33), open = ramp(p, 0.74, 0.88);
      const o = 1 - shut + open;
      set(el, '--open', o);
      set(el, '--lit', clamp(ramp(o, 0.1, 0.75)));
      set(el, '--back', p > 0.5 ? 1 : 0);
      set(el, '--body', Math.max(1 - ramp(p, 0.32, 0.38), ramp(p, 0.66, 0.77)));
      set(el, '--in', ramp(g, 0.6, 0.94));
      set(el, '--show', ramp(p, 0.8, 0.94));
      const v = [hump(g, 0.86, 0.96, 1.22, 1.29), hump(p, 0.44, 0.49, 0.61, 0.66), hump(g, 1.67, 1.73, 1.79, 1.84)];
      says.forEach((s, i) => { step(s, '--v', v[i]); });
      step(el, '--n', v[2]);
      const m = Math.round(23 * 60 + 41 + 462 * lin(p, 0.44, 0.59)) % 1440;
      text(clockEl[0], String(Math.floor(m / 60)).padStart(2, '0'));
      text(clockEl[1], String(m % 60).padStart(2, '0'));
      step(el, '--c', hump(p, 0.37, 0.42, 0.64, 0.68));
      const state = p > 0.66 ? 'waiting for you' : 'working';
      if (remoteI.textContent !== state) { remoteI.textContent = state; tag.remote.wide = 0; }
    },
    window(p, g) {
      const el = S.window.el;
      set(el, '--in', ramp(g, 1.86, 2.04));
      set(el, '--t', lin(p, 0.08, 0.68));
      set(el, '--app', ramp(p, 0.02, 0.18));
      set(el, '--pane', ramp(p, 0.56, 0.76));
      set(el, '--drop', ramp(p, 0.6, 0.74));
      step(el, '--h', ramp(p, 0.72, 0.8));
      set(el, '--pan', ramp(p, 0.84, 1));
      set(el, '--e', ramp(g, 2.75, 2.815));
    },
    swarm(p, g) {
      const el = S.swarm.el;
      step(el, '--a', hump(p, -0.1, 0.03, 0.5, 0.6));
      step(el, '--b', ramp(p, 0.76, 0.84) * (1 - ramp(g, 3.77, 3.825)));
      const done = p > 0.76;
      text(goalB, done ? goalB.dataset.b : goalB.dataset.a);
      tag.goal.classList.toggle('done', done);
    },
    review(p, g) {
      const el = S.review.el;
      step(el, '--in', ramp(g, 3.88, 3.94) * (1 - ramp(g, 4.75, 4.82)));
      folds.forEach((f, i) => set(f, '--f', ramp(p, 0.12 + i * 0.07, 0.34 + i * 0.07)));
      const n = Math.round(mix(39, 3, ramp(p, 0.14, 0.56)));
      text($('#files'), String(n));
      text($('#fileword'), n === 3 ? 'worth reading' : 'files changed');
      set(el, '--claim', ramp(p, 0.58, 0.66));
      el.classList.toggle('stamped', p > 0.75);
    },
    numbers(p, g) {
      const r = ramp(g, 5.24, 5.36), q = [0, 1, 2].map((k) => ramp(g, 5.46 + k * 0.012, 5.56 + k * 0.012));
      set(S.numbers.el, '--roll', r);
      set(S.numbers.el, '--next', q[1]);
      // each digit rolls by itself, and is as wide as what it shows
      [q[0], q[1], r + q[2]].forEach((at, k) => {
        const w = rolls[k].wide, i = Math.min(Math.floor(at), w.length - 2);
        set(rolls[k], '--at', at);
        set(rolls[k], 'width', `${mix(w[i], w[i + 1], at - i).toFixed(1)}px`);
      });
      const a = [ramp(g, 4.88, 5.0), ramp(g, 5.5, 5.58)], b = [ramp(g, 5.71, 5.785), ramp(g, 5.71, 5.785)];
      nums.forEach((n, i) => { step(n, '--i', a[i]); set(n, '--e', b[i]); n.classList.toggle('off', a[i] < 0.02 || b[i] > 0.98); });
    },
    yours(p, g) {
      yoursL.forEach((s, i) => step(s, '--v', ramp(g, 5.97 + i * 0.17, 6.1 + i * 0.17)));
      step(S.yours.el, '--n', ramp(p, 0.58, 0.72));
      set(S.yours.el, '--e', ramp(g, 6.74, 6.815));
    },
    close(p) {
      step(S.close.el, '--v', ramp(p, 0.6, 0.72));
      const d = new Date(), h = d.getHours();
      text($('#bye'), h > 5 && h < 18 ? 'Go outside.' : 'Good night.');
      text($('#now'), `It’s ${d.toTimeString().slice(0, 5)}`);
    },
  };

  // ------------------------------------------------------- light and bees
  const warm = (i, h) => { hive.want[i] = Math.max(hive.want[i], h); };
  const disc = (x, y, r, fn) => {
    for (let i = 0; i < hive.n; i++) {
      const d = Math.hypot(hive.pos[i * 4] - x, hive.pos[i * 4 + 1] - y);
      if (d < r) fn(i, d);
    }
  };
  // The cells round each box, nearest first: one more is lit for each chat.
  let around = [];
  const FLIGHT = 1.7;
  // four, three, two, one
  const TEN = [0, 1, 2, 3].flatMap((r) => Array.from({ length: 4 - r }, (_, j) => [HUB[0] + (j - (3 - r) / 2) * Math.sqrt(3), HUB[1] + (r - 1) * 1.5]));
  let opened = 0, awakeAt = 0;

  const lamp = () => [L[0], L[1] - (portrait ? 12.5 : 9.6)];

  function light(g, now) {
    const W = hive.want;
    W.fill(0);
    hive.whiten.clear();
    let fade = 0, key = 0, moon = null, spill = 1, hush = 0, veil = null, glow = 0.3, glowSize = 4.6, ease = 0.42;
    const front = [];

    if (g < 1.02) { // hero
      const o = ramp(g, 0.1, 0.86), t = now - born;
      fade = ramp(now - awakeAt, 0, 0.8);
      const heard = sent.length ? ramp(now - sent[0].at, 0, 2.2) : 0;
      key = (0.15 + 0.42 * heard) * (1 - ramp(g, 0.1, 0.62)); moon = [4, 5, 5 + 7 * heard];
      veil = portrait ? [0, 1, 0.38, 0.62] : [1, 0, mix(0.4, -0.3, o), mix(0.62, 0, o)];
      // The laptop comes up on plain black: the comb is gone before it.
      const bare = ramp(g, 0.35, 0.65);
      hush = bare; spill = 1 - 0.8 * bare;
      const a = 1 - ramp(g, 0.3, 0.62);
      warm(hive.cellAt(...HOME), (0.55 + 0.35 * ramp(t, 0.2, 1.4)) * a);
      lit = [0, 0, 0];
      const wake = (now - awakeAt - 0.15) * 15;
      if (wake > 0 && wake < 40) disc(HOME[0], HOME[1], wake + 3, (i, d) => {
        const e = Math.abs(d - wake);
        if (e < 3) warm(i, (1 - wake / 40) * a * (1 - e / 3) * (0.3 + 0.6 * hive.pos[i * 4 + 2]));
      });
      for (const s of sent) {
        const age = now - s.at;
        // the comb hears it: a ring that runs out from the cell
        const r = age * 13;
        if (r < 34) {
          const q = (1 - r / 34) ** 1.6 * a;
          disc(HOME[0], HOME[1], r + 1.8, (i, d) => {
            const e = Math.abs(d - r);
            if (e < 1.8) warm(i, q * (1 - e / 1.8) * (0.35 + 0.65 * hive.pos[i * 4 + 2]));
          });
        }
        s.to.forEach((b, n) => {
          const f = (age - 0.35 - n * 0.15) / FLIGHT;
          hive.fly(HOME, BOX[b], f, (0.2 + n * 0.29 + (s.at % 1) * 0.1) % 1, { size: 0.62, high: 3 });
          if (f >= 1) lit[b]++;
        });
      }
      BOX.forEach((b, k) => {
        for (let j = 0; j < Math.min(lit[k], 14); j++) warm(around[k][j], j ? 0.8 * a : k === 1 ? 1 : a);
        text($('i', tag.boxes[k]), lit[k] ? `${lit[k]} working` : 'idle');
        tag.boxes[k].classList.toggle('on', !!lit[k]);
        // and back and forth, while they work
        if (lit[k] && k === Math.floor(now / 7) % 3) {
          const f = (now % 7) / 5;
          hive.fly(BOX[k], HOME, f, 0.7 - k * 0.2, { size: 0.5, high: 2.2, trail: 12, fade: a });
        }
      });
    }
    if (g > 0.86 && g < 3) { // the lid, and the light it leaves on
      const p = S.lid.p, m = ramp(g, 0.86, 1.02), c = hive.cellAt(...GPU);
      const dark = hump(p, 0.16, 0.36, 0.65, 0.76), far = ramp(g, 1.84, 2.02);
      if (g >= 1.02) { fade = 1; key = 0; }
      // Out with its scene: nothing stays on in a corner.
      warm(c, m * (1 - ramp(g, 1.8, 1.88)));
      // It finished and waits for you.
      if (g > 1.54 && g < 1.88) hive.whiten.set(c, 1);
      if (g >= 1.02) { hush = 1; spill = 0.2; }
      glow = 0.3 + 0.2 * dark; glowSize = 4.6 + 3.4 * dark;
      if (dark > 0.02) {
        for (let k = 0; k < 1; k++) {
          const f = (now * 0.12 + k * 0.45) % 1.35, ang = k * 2.3 + Math.floor(now * 0.12 + k * 0.45) * 1.7;
          const out = [GPU[0] + Math.cos(ang) * 9, GPU[1] + Math.sin(ang) * 6];
          hive.fly(k & 1 ? GPU : out, k & 1 ? out : GPU, f, (k * 0.37 + 0.2) % 1, { size: 0.62, high: 1.4, fade: dark });
        }
      }
    }
    if (g > 2.7 && g < 6.1) { // the swarm, and its light through what follows
      const p = S.swarm.p, hub = hive.cellAt(...HUB), rest = ramp(g, 3.84, 4);
      const come = ramp(g, 2.92, 2.99);
      hive.fly(GPU, HUB, lin(g, 2.76, 2.97), 0.42, { size: 1.1, high: 5 });
      if (g < 4.02) {
        fade = 1; spill = mix(0.2, 1, come) * (1 - 0.8 * rest); glow = 0.3;
        key = 0.36 * ramp(g, 2.82, 3.0) * (1 - ramp(p, 0.72, 0.9)); moon = [HUB[0], HUB[1] + 1, 11]; hush = clamp(1 - ramp(g, 2.84, 2.96) + rest);
      } else {
        // Ten idle chats: ten dim cells. One of them lights up while its
        // answer streams. And "322 ms to open" takes 322 ms.
        fade = 1; key = 0; hush = 1; spill = 0.2; glow = 0.4;
        const there = ramp(g, 4.88, 4.98) * (1 - ramp(g, 5.68, 5.74));
        glow = mix(0.4, 0.14, there);
        if (g > 5.5) opened ||= now; else opened = 0;
        if (opened) ease = 0.05;
        if (there > 0) TEN.forEach((t, k) => {
          const c = hive.cellAt(...t), up = opened && now - opened > k * 0.0322;
          if (c === hub) return;
          warm(c, there * (opened ? (up ? 0.6 : 0.02) : 0.2));
          hive.whiten.set(c, 1);
        });
        const busy = hump(g, 5.26, 5.34, 5.46, 5.54);
        if (busy > 0.01) for (let k = 0; k < 1; k++) {
          const n = now * 0.22 + k * 0.34, ang = k * 1.7 + Math.floor(n / 1.3) * 2.1;
          const out = [HUB[0] + Math.cos(ang) * 5.5, HUB[1] + Math.sin(ang) * 5.5];
          hive.fly(k & 1 ? HUB : out, k & 1 ? out : HUB, n % 1.3, (k * 0.37 + 0.2) % 1, { size: 1, high: 2, fade: busy });
        }
      }
      const cool = hump(g, 4.9, 4.98, 5.24, 5.32);
      if (cool > 0.3) hive.whiten.set(hub, 1);
      warm(hub, (1 - 0.8 * cool) * (g < 4.4 ? (come * (1 - ramp(p, 0.3, 0.42) * 0.6) + ramp(p, 0.7, 0.76)) * (1 - ramp(g, 3.79, 3.86)) : ramp(g, 4.88, 4.98) * (1 - ramp(g, 5.68, 5.74))));
      if (p > 0.755 && g < 4.63) hive.whiten.set(hub, 1);
      if (g < 4) TASK.forEach((t, k) => {
        const from = 0.1 + k * 0.022, back = 0.52 + k * 0.026;
        for (let b = 0; b < 3; b++) {
          const lag = b * 0.02;
          hive.fly(HUB, t, (p - from - lag) / 0.17, 0.35 + b * 0.15, { size: 0.62, high: 1.4 });
          hive.fly(t, HUB, (p - back - lag) / 0.14, 0.65 - b * 0.15, { size: 0.62, high: 1.4 });
        }
        const on = ramp(p, from + 0.15, from + 0.2) * (1 - ramp(p, back + 0.02, back + 0.08));
        const c = hive.cellAt(...t);
        warm(c, on);
        // the work spreads over the cells beside it
        hive.near[c].forEach((n, j) => n >= 0 && j < 2 + (k * 3) % 4 && warm(n, 0.62 * on * ramp(p, from + 0.19 + j * 0.03, from + 0.23 + j * 0.03)));
      });
    }
    if (g > 5.74 && g < 7.1) { // yours: moonlight, and three cells
      const go = ramp(g, 6.84, 7.08);
      hive.fly(HUB, LINE[0], lin(g, 5.755, 5.985), 0.6, { size: 1, high: 2 });
      fade = 1; key = mix(1.2 * ramp(g, 5.77, 6.0), 0.05, go); moon = [LAND[0], LAND[1] + 6, 17]; spill = mix(0.2, 1, ramp(g, 5.9, 6)); hush = 1 - ramp(g, 5.84, 5.96);
      veil = go < 0.5 ? (portrait ? [0, -1, -0.78, -0.42] : [1, -1, -0.3, 0.3]) : null;
      LINE.forEach((l, k) => {
        const v = (k ? ramp(g, 5.98 + k * 0.17, 6.1 + k * 0.17) : ramp(g, 5.96, 6.03)) * (k < 2 ? 1 - go : 1), c = hive.cellAt(...l);
        warm(c, v);
        hive.near[c].slice(0, 2 + k).forEach((n) => n >= 0 && warm(n, 0.5 * v));
      });
    }
    if (g >= 6.98) { // everything, then nothing but the one
      const p = S.close.p, off = ramp(p, 0.84, 0.99);
      // An island of light grows out of the last cell. A clearing opens in it
      // for the words, and at the end the clearing swallows the rest.
      const r = 1.5 + 20 * lin(p, 0.01, 0.5) ** 1.5, wide = portrait ? 0.66 : 1.45;
      const hole = -4 + 15.6 * ramp(p, 0.4, 0.64) * (portrait ? 0.98 : 1) + 18 * off;
      fade = 1; key = 0.05 * (1 - off); glow = 0.07; ease = 0.34; hush = off; moon = [L[0], L[1], 30];
      if (p > 0) for (let i = 0; i < hive.n; i++) {
        const x = hive.pos[i * 4] - L[0], y = hive.pos[i * 4 + 1] - L[1], seed = hive.pos[i * 4 + 2] || 0.8;
        const a = Math.atan2(y, x), d = Math.hypot(x / wide, y);
        const edge = r * (1 + 0.13 * Math.sin(a * 3 + 1) + 0.09 * Math.sin(a * 5 + 4)) - seed * 2.5;
        if (d > edge) continue;
        W[i] = Math.max(W[i], clamp((edge - d) / 3) * (0.12 + 0.88 * seed) * clamp((d - hole + seed * 1.5) / 2.4));
      }
      spill = 1 - 0.75 * off;
      warm(hive.cellAt(...lamp()), ramp(p, 0.5, 0.7));
      for (let k = 0; k < 12; k++) {
        const f = (now * 0.09 + k * 0.618) % 1.2, n = Math.floor(now * 0.09 + k * 0.618);
        const a = k * 2.4 + n * 1.9, b = a + 0.9 + (k % 3) * 0.3, X = 21 * (wide / 1.45);
        hive.fly([L[0] + Math.cos(a) * X, L[1] + Math.sin(a) * 14], [L[0] + Math.cos(b) * X, L[1] + Math.sin(b) * 14], f, (k * 0.29) % 1, { size: 0.95, high: 3, fade: (1 - off) * ramp(p, 0.15, 0.4) });
      }
    }
    return { fade, key, moon: moon ?? [0, 0, 1e3], glow, glowSize, ease, front, spill, hush, veil };
  }

  function labels(g) {
    const p = S.swarm.p, on = g < 1.02;
    const a = on ? 1 - ramp(g, 0.1, 0.34) : 0;
    BOX.forEach((b, k) => put(tag.boxes[k], [b[0], b[1] + 0.9], a * ramp(clock - born, 0.8 + k * 0.12, 1.6 + k * 0.12), 0, 1));
    if (on) {
      const h = hive.project(HOME[0], HOME[1] - 1.1, 0);
      const half = form.offsetWidth / 2;
      place(form, [clamp(h[0], half + 16, vw - half - 16), portrait ? Math.min(h[1], S.hero.words.offsetTop - form.offsetHeight - 14) : h[1]], a);
    }
    form.style.visibility = a > 0.02 ? 'visible' : 'hidden';
    put(tag.remote, [GPU[0], GPU[1] + 0.95], g > 1 && g < 2 ? hump(g, 1.0, 1.05, 1.17, 1.24) + hump(g, 1.65, 1.71, 1.765, 1.8) : 0, 0, 1);
    const s = g > 2.8 && g < 4;
    put(tag.goal, [HUB[0], HUB[1] + 0.9], s ? hump(g, 2.96, 3.02, 3.81, 3.87) * (p > 0.42 && p < 0.7 ? 1 - hump(p, 0.42, 0.46, 0.66, 0.7) * 0.6 : 1) : 0, 0, 1);
    TASK.forEach((t, k) => put(tag.tasks[k], [t[0], t[1] + 0.9], s ? hump(p, 0.24 + k * 0.022, 0.29 + k * 0.022, 0.53 + k * 0.026, 0.58 + k * 0.026) : 0, 0, 1));
  }

  // The last light has the name of what you asked for.
  const lastB = $('b', tag.last);
  function lastLabel() {
    text(lastB, task);
    put(tag.last, [lamp()[0] + 1.7, lamp()[1]], ramp(S.close.p, 0.9, 1), 62);
  }

  // Tabbing to something goes to where it can be seen.
  document.addEventListener('focusin', (e) => {
    const at = e.target.closest?.('[data-at]'), el = at?.closest('[data-scene]');
    if (!el || !e.target.matches(':focus-visible')) return;
    const g = scenes.findIndex((s) => s.el === el) + PIN * Number(at.dataset.at);
    if (Math.abs(where(scrollY) - g) > 0.09) requestAnimationFrame(() => scrollTo({ top: whereIs(g), behavior: 'instant' }));
  });

  // A link to a scene goes to where its words are.
  const LAND_AT = { lid: 0.04, window: 0.9, swarm: 0.06, review: 0.06, numbers: 0.1, yours: 0.85, close: 0.76 };
  const go = (hash) => {
    const i = scenes.findIndex((s) => '#' + s.id === hash);
    if (i >= 0) scrollTo({ top: whereIs(i + PIN * (LAND_AT[scenes[i].id] ?? 0)), behavior: 'instant' });
    return i >= 0;
  };
  document.addEventListener('click', (e) => {
    const a = e.target.closest?.('a[href^="#"]');
    if (!a || e.ctrlKey || e.metaKey || e.shiftKey || !scenes.some((s) => '#' + s.id === a.hash)) return;
    e.preventDefault();
    history.replaceState({ y: scrollY }, '');
    if (location.hash !== a.hash) history.pushState(null, '', a.hash);
    go(a.hash);
  });
  // Back goes to where you were, not to the top of that scene.
  addEventListener('popstate', (e) => {
    const y = e.state?.y;
    requestAnimationFrame(() => { if (y === undefined) go(location.hash); else scrollTo({ top: y, behavior: 'instant' }); });
  });
  let arrive = location.hash && scrollY >= 0 && performance.getEntriesByType('navigation')[0]?.type === 'navigate';

  const dots = $$('.dots a'), dotNav = $('.dots');
  let here = -1;

  // -------------------------------------------------------------- frames
  const ptr = { x: vw * 0.7, y: vh * 0.4, torch: 0, want: 0, w: [0, 0, 1.2] };
  addEventListener('pointermove', (e) => { ptr.x = e.clientX; ptr.y = e.clientY; ptr.want = e.pointerType === 'mouse' ? 1 : 0; }, { passive: true });
  document.addEventListener('pointerleave', () => { ptr.want = 0; });

  let gs = null, last = 0, clock = born, slow = 0, seen = 0, front = false;
  const hold = params.has('hold'); // for pictures: full quality, whatever it costs
  function frame(ms) {
    requestAnimationFrame(frame);
    const now = ms / 1000, dt = Math.min(now - last, 0.1);
    last = now; clock = now;
    lastY = scrollY;
    const want = where(lastY);
    // The wheel comes in steps; the page doesn't.
    gs = gs === null || Math.abs(want - gs) > 1.5 ? want : gs + (want - gs) * (1 - Math.exp(-dt / 0.13));
    if (Math.abs(want - gs) < 1e-5) gs = want;
    const g = gs;
    scenes.forEach((s, i) => {
      s.p = clamp((g - i) / PIN);
      const near = g > i - 0.5 && g < i + 1.05;
      if (near || s.near) dom[s.id]?.(s.p, g);
      s.near = near;
    });
    type(now - born);
    const at = Math.min(Math.floor(want + 0.12), scenes.length - 1);
    if (at !== here) { dots[here]?.removeAttribute('aria-current'); dots[at].setAttribute('aria-current', 'true'); here = at; dotNav.classList.toggle('away', scenes[at].id === 'window'); }
    if (!hive?.ready()) return;
    if (!front) { front = true; awakeAt = now; boom(HOME, 1.7); around = BOX.map((b) => { const l = []; disc(b[0], b[1], 5, (i, d) => l.push([d, i])); return l.sort((x, y) => x[0] - y[0]).map((x) => x[1]); }); root.classList.add('awake'); }
    const cam = camera(g);
    // The camera is still when the page is. It only leans a little to the pointer.
    const lean = ptr.want ? 1 : 0;
    ptr.lx = mix(ptr.lx ?? 0, (ptr.x / vw - 0.5) * lean, 1 - Math.exp(-dt / 0.6));
    ptr.ly = mix(ptr.ly ?? 0, (ptr.y / vh - 0.5) * lean, 1 - Math.exp(-dt / 0.6));
    cam.yaw += ptr.lx * 0.03;
    cam.pitch += ptr.ly * 0.02;
    const settle = g < 1 ? 1 - out(clamp((now - awakeAt) / 2)) : 0;
    cam.d *= 1 + 0.45 * settle;
    cam.pitch -= 0.3 * settle;
    hits(g, now);
    shake(cam, now);
    hive.camera(cam);
    const l = light(g, now);
    ptr.torch = mix(ptr.torch, ptr.want, 1 - Math.exp(-dt / 0.5));
    const w = hive.unproject(ptr.x, ptr.y, 1.2);
    if (w) { const k = 1 - Math.exp(-dt / 0.14); ptr.w[0] = mix(ptr.w[0], w[0], k); ptr.w[1] = mix(ptr.w[1], w[1], k); }
    l.front = l.front.map(([x, y, z, s]) => { const q = hive.lens(portrait ? x * 0.5 : x * (vw / vh / 1.6), y, z); return [q[0], q[1], s, q[2]]; });
    hive.render({ ...l, booms: wave, dt, time: now - born, ptr: ptr.w, torch: ptr.torch * (1 - l.hush) });
    labels(g);
    lastLabel();

    // Slow for a while: fewer pixels. Still slow: the stills take over.
    if (hold || document.hidden) return;
    seen++;
    slow = slow * 0.95 + (dt > 0.024 ? 0.05 : 0);
    if (seen > 60 && slow > 0.6) {
      seen = 0; slow = 0;
      if (hive.scale > 0.55) { hive.scale *= 0.78; hive.resize(); } else if (dt > 0.05) { stop(); }
    }
  }
  function stop() {
    hive = null;
    root.classList.add('nogl');
  }

  lastY = scrollY;
  measure();
  addEventListener('resize', measure);
  document.fonts?.ready.then(measure);
  addEventListener('load', () => { measure(); if (arrive) go(location.hash); arrive = false; });
  requestAnimationFrame(frame);
  // The words first, then the graphics card.
  const boot = () => {
    try {
      const canvas = $('#hive');
      hive = new Hive(canvas);
      canvas.addEventListener('webglcontextlost', (e) => { e.preventDefault(); stop(); });
    } catch { stop(); }
  };
  requestAnimationFrame(() => setTimeout(boot, 30));
}
