// Ink: the illustrations on this site are drawn at load time. Each stroke is a
// filled outline whose width follows pen pressure and whose path follows a
// small tremor. The tremor comes from ink.heme, compiled to WebAssembly; the
// same integer hash runs in JavaScript on pages that don't load the module.
(() => {
  "use strict";
  const NS = "http://www.w3.org/2000/svg";
  let pen = null;
  try {
    const bytes = Uint8Array.from(atob(window.HEME.motion), c => c.charCodeAt(0));
    pen = new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
  } catch { /* Fall back to the JavaScript port below. */ }
  const grain = (seed, i) => {
    let h = (Math.imul(seed, 374761393) + Math.imul(i, 668265263)) | 0;
    h = Math.imul(h ^ (h >> 13), 1274126177);
    h = h ^ (h >> 16);
    return (h & 65535) / 32767.5 - 1;
  };
  const tremor = pen ? pen.tremor : (seed, t) => {
    const i = Math.trunc(t), f = t - i, e = f * f * (3 - 2 * f);
    return grain(seed, i) * (1 - e) + grain(seed, i + 1) * e;
  };
  const pressure = pen ? pen.pressure : u => .55 + .45 * u * (1 - u) * 4;
  // Heme arrays are a 4-byte length followed by the payload. Allocate three
  // buffers once and stream every stroke through them.
  let engine = null;
  if (pen && pen.ink_stroke) {
    try {
      const SRC = 8192, MID = 3 * 8192, DST = 4 * 8192;
      const src = pen.ink_buffer(SRC), mid = pen.ink_buffer(MID), dst = pen.ink_buffer(DST);
      engine = (pts, seed, w, amp) => {
        const dv = new DataView(pen.memory.buffer);
        const n = Math.min(pts.length, SRC / 2);
        for (let i = 0; i < n; i++) { dv.setFloat64(src + 4 + 16 * i, pts[i][0], true); dv.setFloat64(src + 12 + 16 * i, pts[i][1], true); }
        const m = pen.ink_stroke(src, n, mid, dst, seed, w, amp);
        const view = new DataView(pen.memory.buffer);
        let d = "M";
        for (let i = 0; i < 2 * m; i++) {
          if (i) d += "L";
          d += view.getFloat64(dst + 4 + 16 * i, true).toFixed(1) + " " + view.getFloat64(dst + 12 + 16 * i, true).toFixed(1);
        }
        return d + "Z";
      };
    } catch { engine = null; }
  }

  const C = {oat: "#EADFC6", ink: "#1F1D2B", blue: "#3346A0", ochre: "#EBA43A", pink: "#F27A90", teal: "#3D9284", paper: "#FBF6EA",
    red: "#3346A0", vein: "#3346A0"};
  // Risograph grain: speckle every coloured fill as if it were printed.
  function ensureGrain() {
    if (document.getElementById("riso")) return;
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("aria-hidden", "true");
    svg.setAttribute("style", "position:absolute;width:0;height:0;overflow:hidden");
    svg.innerHTML = '<filter id="riso" x="-5%" y="-5%" width="110%" height="110%">' +
      '<feTurbulence type="fractalNoise" baseFrequency=".95" numOctaves="2" seed="4" result="n"/>' +
      '<feColorMatrix in="n" type="matrix" values="0 0 0 0 0  0 0 0 0 0  0 0 0 0 0  0 0 0 -1.5 1.75" result="m"/>' +
      '<feComposite in="SourceGraphic" in2="m" operator="in"/></filter>';
    document.body.append(svg);
  }
  let clipId = 0;

  function resample(pts, step = 2.5) {
    const out = [pts[0]];
    for (let i = 1; i < pts.length; i++) {
      const [x0, y0] = pts[i - 1], [x1, y1] = pts[i];
      const n = Math.max(1, Math.ceil(Math.hypot(x1 - x0, y1 - y0) / step));
      for (let k = 1; k <= n; k++) out.push([x0 + (x1 - x0) * k / n, y0 + (y1 - y0) * k / n]);
    }
    return out;
  }
  const fmt = p => p[0].toFixed(1) + " " + p[1].toFixed(1);

  class Sheet {
    constructor(svg, seed) { this.svg = this.root = svg; this.seed = seed; this.n = 0; this.layers = []; }
    // Start a printing plate. Later shapes go into this group.
    layer(name, cls) {
      const g = document.createElementNS(NS, "g");
      g.dataset.plate = name;
      if (cls) g.setAttribute("class", cls);
      this.root.append(g);
      this.svg = g;
      this.layers.push(g);
      return g;
    }
    next() { return this.seed * 31 + (++this.n) * 7919; }
    el(tag, attrs) {
      const e = document.createElementNS(NS, tag);
      for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
      this.svg.append(e);
      return e;
    }
    // A pressure-sensitive stroke along a polyline.
    stroke(pts, {w = 2.4, amp = 1.1, color = this.pen || C.ink, seed = this.next()} = {}) {
      if (engine && pts.length > 1) return this.el("path", {d: engine(pts, seed | 0, w, amp), fill: color});
      const p = resample(pts);
      let total = 0;
      const len = [0];
      for (let i = 1; i < p.length; i++) len.push(total += Math.hypot(p[i][0] - p[i - 1][0], p[i][1] - p[i - 1][1]));
      const L = [], R = [];
      for (let i = 0; i < p.length; i++) {
        const a = p[Math.max(0, i - 1)], b = p[Math.min(p.length - 1, i + 1)];
        let nx = -(b[1] - a[1]), ny = b[0] - a[0];
        const m = Math.hypot(nx, ny) || 1; nx /= m; ny /= m;
        const s = len[i], o = tremor(seed, s / 24) * amp;
        const half = w * pressure(total ? s / total : .5) * (.92 + .08 * tremor(seed + 5, s / 7)) / 2;
        const cx = p[i][0] + nx * o, cy = p[i][1] + ny * o;
        L.push([cx + nx * half, cy + ny * half]);
        R.push([cx - nx * half, cy - ny * half]);
      }
      const d = "M" + L.map(fmt).join("L") + "L" + R.reverse().map(fmt).join("L") + "Z";
      return this.el("path", {d, fill: color});
    }
    // A flat fill, printed slightly off the line work.
    fill(pts, color, {dx = 0, dy = 0, amp = 2.2, seed = this.next(), opacity = 1, blend} = {}) {
      const p = resample([...pts, pts[0]], 4);
      const d = "M" + p.map((q, i) => fmt([q[0] + dx + tremor(seed, i / 9) * amp, q[1] + dy + tremor(seed + 3, i / 9) * amp])).join("L") + "Z";
      const e = this.el("path", {d, fill: color, opacity});
      if (color !== C.paper && color !== C.ink) e.style.mixBlendMode = blend || "multiply";
      else if (blend) e.style.mixBlendMode = blend;
      return e;
    }
    // Parallel pen lines clipped to a shape. Two angles give cross-hatching.
    hatch(pts, {angle = 45, gap = 6, w = 1.05, color = C.ink, amp = .5} = {}) {
      const id = "hatch-" + (++clipId) + "-" + this.seed;
      const clip = document.createElementNS(NS, "clipPath");
      clip.id = id;
      const shape = document.createElementNS(NS, "path");
      shape.setAttribute("d", "M" + pts.map(fmt).join("L") + "Z");
      clip.append(shape);
      this.svg.append(clip);
      const g = document.createElementNS(NS, "g");
      g.setAttribute("clip-path", `url(#${id})`);
      this.svg.append(g);
      const xs = pts.map(p => p[0]), ys = pts.map(p => p[1]);
      const cx = (Math.min(...xs) + Math.max(...xs)) / 2, cy = (Math.min(...ys) + Math.max(...ys)) / 2;
      const R = Math.hypot(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys)) / 2 + 4;
      const a = angle * Math.PI / 180, ux = Math.cos(a), uy = Math.sin(a), vx = -uy, vy = ux;
      const keep = this.svg;
      this.svg = g;
      for (let o = -R; o <= R; o += gap) {
        this.stroke([[cx + vx * o - ux * R, cy + vy * o - uy * R], [cx + vx * o + ux * R, cy + vy * o + uy * R]], {w, amp, color});
      }
      this.svg = keep;
      return g;
    }
    // Stippled shading: denser toward the lower right, like an engraving.
    stipple(cx, cy, r, {n = 160, color = C.ink, size = 1.1} = {}) {
      let k = 0;
      for (let i = 0; k < n && i < n * 6; i++) {
        const u = (grain(this.seed + 11, i) + 1) / 2, v = (grain(this.seed + 13, i) + 1) / 2;
        const rr = Math.sqrt(u) * r, t = v * Math.PI * 2;
        const x = cx + rr * Math.cos(t), y = cy + rr * Math.sin(t);
        const shade = ((x - cx) + (y - cy)) / (2 * r) + .5;
        if ((grain(this.seed + 17, i) + 1) / 2 > shade * 1.1) continue;
        this.el("circle", {cx: x.toFixed(1), cy: y.toFixed(1), r: size, fill: color});
        k++;
      }
    }
    // Halftone dots whose size follows a direction, clipped to a shape.
    halftone(pts, {color = C.blue, gap = 8, angle = 20, max = 3.4, from = [0, 0], to = [.7, .7]} = {}) {
      const xs = pts.map(p => p[0]), ys = pts.map(p => p[1]);
      const x0 = Math.min(...xs), x1 = Math.max(...xs), y0 = Math.min(...ys), y1 = Math.max(...ys);
      const inside = (x, y) => { let c = false; for (let i = 0, j = pts.length - 1; i < pts.length; j = i++) { const [xi, yi] = pts[i], [xj, yj] = pts[j]; if ((yi > y) !== (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi) c = !c; } return c; };
      const g = document.createElementNS(NS, "g");
      g.setAttribute("fill", color); g.setAttribute("opacity", ".8"); g.style.mixBlendMode = "multiply";
      this.svg.append(g);
      const a = angle * Math.PI / 180, ca = Math.cos(a), sa = Math.sin(a);
      const R = Math.hypot(x1 - x0, y1 - y0);
      const cx = (x0 + x1) / 2, cy = (y0 + y1) / 2;
      for (let u = -R; u <= R; u += gap) for (let v = -R; v <= R; v += gap) {
        const x = cx + u * ca - v * sa, y = cy + u * sa + v * ca;
        if (x < x0 || x > x1 || y < y0 || y > y1 || !inside(x, y)) continue;
        // Dots are largest at the corner named by "from" and vanish toward "to".
        const xf = (x - x0) / (x1 - x0 || 1), yf = (y - y0) / (y1 - y0 || 1);
        const t = 1 - (Math.abs(xf - from[0]) * to[0] + Math.abs(yf - from[1]) * to[1]);
        const r = max * Math.max(0, Math.min(1, t));
        if (r < .5) continue;
        const dot = document.createElementNS(NS, "circle");
        dot.setAttribute("cx", x.toFixed(1)); dot.setAttribute("cy", y.toFixed(1)); dot.setAttribute("r", r.toFixed(2));
        g.append(dot);
      }
    }
    text(x, y, value, {size = 15, italic = true, anchor = "middle", color = this.pen || C.ink, mono = false} = {}) {
      const t = this.el("text", {x, y, "font-size": size, "text-anchor": anchor, fill: color,
        "font-family": mono ? "Geist Mono, monospace" : "Source Serif, Georgia, serif", "font-style": italic && !mono ? "italic" : "normal"});
      t.textContent = value;
      return t;
    }
  }
  // Shape helpers return point lists.
  const ellipse = (cx, cy, rx, ry, start = -1.9, over = .32, step = .06) => {
    const pts = [];
    for (let a = start; a <= start + Math.PI * 2 + over; a += step) pts.push([cx + rx * Math.cos(a), cy + ry * Math.sin(a)]);
    return pts;
  };
  const circle = (cx, cy, r, start, over) => ellipse(cx, cy, r, r, start, over);
  function rrect(x, y, w, h, r, over = 14) {
    const pts = [];
    const arc = (cx, cy, a0) => { for (let k = 0; k <= 6; k++) { const a = a0 + k / 6 * Math.PI / 2; pts.push([cx + r * Math.cos(a), cy + r * Math.sin(a)]); } };
    pts.push([x + r, y]);
    pts.push([x + w - r, y]); arc(x + w - r, y + r, -Math.PI / 2);
    pts.push([x + w, y + h - r]); arc(x + w - r, y + h - r, 0);
    pts.push([x + r, y + h]); arc(x + r, y + h - r, Math.PI / 2);
    pts.push([x, y + r]); arc(x + r, y + r, Math.PI);
    pts.push([x + r + over, y]);
    return pts;
  }
  // A rounded room with a doorway in its right wall between y0 and y1.
  function room(x, y, w, h, r, y0, y1) {
    const pts = [[x + w, y1]];
    const arc = (cx, cy, a0) => { for (let k = 0; k <= 6; k++) { const a = a0 + k / 6 * Math.PI / 2; pts.push([cx + r * Math.cos(a), cy + r * Math.sin(a)]); } };
    pts.push([x + w, y + h - r]); arc(x + w - r, y + h - r, 0);
    pts.push([x + r, y + h]); arc(x + r, y + h - r, Math.PI / 2);
    pts.push([x, y + r]); arc(x + r, y + r, Math.PI);
    pts.push([x + w - r, y]); arc(x + w - r, y + r, -Math.PI / 2);
    pts.push([x + w, y0]);
    return pts;
  }
  function spline(pts, k = 10) {
    const out = [];
    for (let i = 0; i < pts.length - 1; i++) {
      const p0 = pts[Math.max(0, i - 1)], p1 = pts[i], p2 = pts[i + 1], p3 = pts[Math.min(pts.length - 1, i + 2)];
      for (let t = 0; t < 1; t += 1 / k) {
        const t2 = t * t, t3 = t2 * t;
        out.push([0, 1].map(j => .5 * (2 * p1[j] + (-p0[j] + p2[j]) * t + (2 * p0[j] - 5 * p1[j] + 4 * p2[j] - p3[j]) * t2 + (-p0[j] + 3 * p1[j] - 3 * p2[j] + p3[j]) * t3)));
      }
    }
    out.push(pts[pts.length - 1]);
    return out;
  }
  function arrow(s, pts, opts = {}) {
    s.stroke(pts, opts);
    const [a, b] = [pts[pts.length - 2], pts[pts.length - 1]];
    const ang = Math.atan2(b[1] - a[1], b[0] - a[0]), l = opts.head || 11;
    s.stroke([[b[0] - l * Math.cos(ang - .5), b[1] - l * Math.sin(ang - .5)], b], {w: opts.w || 2.4});
    s.stroke([[b[0] - l * Math.cos(ang + .5), b[1] - l * Math.sin(ang + .5)], b], {w: opts.w || 2.4});
  }
  function dashed(s, pts, opts = {}) {
    const p = resample(pts, 1.5);
    for (let i = 0; i + 6 < p.length; i += 10) s.stroke(p.slice(i, i + 6), {w: 2, ...opts});
  }
  const bubble = (s, x, y, w, h) => {
    s.fill(rrect(x, y, w, h, 14, 0), C.paper, {dx: 0, dy: 0, amp: .6});
    s.stroke([...rrect(x, y, w, h, 14, 12)]);
    s.stroke([[x + 18, y + h], [x + 10, y + h + 14], [x + 32, y + h]], {w: 2.2});
  };

  // ----- The illustrations -----
  // Heme itself: an iron porphyrin drawn as a skeletal formula. Four pyrrole
  // rings hold the iron; methine bridges join them; side chains reach out.
  function porphyrin(s, cx, cy, k, turn = 0, ghost = false) {
    const P = (x, y) => { const c = Math.cos(turn), n = Math.sin(turn); return [cx + (x * c - y * n) * k, cy + (x * n + y * c) * k]; };
    const rings = [], R = 1.12;
    const bond = (a, b, o = {}) => s.stroke([a, b], {w: 2.1, amp: .35, ...o});
    const double = (a, b, toward) => {
      const m = [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2], d = Math.hypot(toward[0] - m[0], toward[1] - m[1]);
      const f = 5 / d, sh = [(toward[0] - m[0]) * f, (toward[1] - m[1]) * f];
      const t = .16;
      s.stroke([[a[0] + (b[0] - a[0]) * t + sh[0], a[1] + (b[1] - a[1]) * t + sh[1]], [b[0] + (a[0] - b[0]) * t + sh[0], b[1] + (a[1] - b[1]) * t + sh[1]]], {w: 1.6, amp: .3});
    };
    for (let q = 0; q < 4; q++) {
      const a = q * Math.PI / 2, c = [3.05 * Math.cos(a), 3.05 * Math.sin(a)];
      const v = [0, 1, 2, 3, 4].map(j => { const t = a + Math.PI + j * 2 * Math.PI / 5; return [c[0] + R * Math.cos(t), c[1] + R * Math.sin(t)]; });
      rings.push({c, v});
      const pv = v.map(p => P(...p)), pc = P(...c);
      for (let j = 0; j < 5; j++) if (j !== 4 || true) bond(pv[j], pv[(j + 1) % 5]);
      double(pv[2], pv[3], pc);
      if (!ghost) s.hatch(pv, {angle: 35 + q * 20, gap: 5.5, w: .8});
    }
    // meso bridges with alternating double bonds
    const meso = [];
    for (let q = 0; q < 4; q++) {
      const A = rings[q].v, B = rings[(q + 1) % 4].v;
      let best;
      for (const p of [A[1], A[4]]) for (const r of [B[1], B[4]]) if (!best || Math.hypot(p[0] - r[0], p[1] - r[1]) < best.d) best = {p, r, d: Math.hypot(p[0] - r[0], p[1] - r[1])};
      const m = [(best.p[0] + best.r[0]) / 2, (best.p[1] + best.r[1]) / 2], len = Math.hypot(...m), f = (len + .55) / len;
      const M = [m[0] * f, m[1] * f];
      meso.push(M);
      bond(P(...best.p), P(...M)); bond(P(...M), P(...best.r));
      double(P(...best.p), P(...M), P(0, 0));
    }
    // side chains: methyl, vinyl, propionate
    const kinds = ["m", "v", "m", "v", "m", "p", "p", "m"];
    let n = 0;
    for (const {c, v} of rings) for (const j of [2, 3]) {
      const p = v[j], d0 = [p[0] - c[0], p[1] - c[1]], l = Math.hypot(...d0), d = [d0[0] / l, d0[1] / l];
      const kind = kinds[n++], q1 = [p[0] + 1.45 * d[0], p[1] + 1.45 * d[1]];
      bond(P(...p), P(...q1));
      if (kind === "m") continue;
      const sd = j === 2 ? 1 : -1, ang = sd * Math.PI / 3;
      const e = [d[0] * Math.cos(ang) - d[1] * Math.sin(ang), d[0] * Math.sin(ang) + d[1] * Math.cos(ang)];
      const q2 = [q1[0] + 1.35 * e[0], q1[1] + 1.35 * e[1]];
      bond(P(...q1), P(...q2));
      if (kind === "v") { double(P(...q1), P(...q2), P(...p)); continue; }
      const q3 = [q2[0] + 1.4 * d[0], q2[1] + 1.4 * d[1]];
      bond(P(...q2), P(...q3));
      for (const sg of [1, -1]) {
        const g = sg * Math.PI / 3, o = [d[0] * Math.cos(g) - d[1] * Math.sin(g), d[0] * Math.sin(g) + d[1] * Math.cos(g)];
        const O = [q3[0] + 1.2 * o[0], q3[1] + 1.2 * o[1]];
        bond(P(...q3), P(...O));
        const [ox, oy] = P(...O);
        if (!ghost) s.text(ox + o[0] * 10, oy + o[1] * 10 + 5, sg > 0 ? "OH" : "O", {size: 13, italic: false, mono: true});
      }
    }
    // iron and its four nitrogen bonds in red ink
    const fe = P(0, 0);
    if (ghost) { s.fill(circle(fe[0], fe[1], 19), C.pink, {amp: .6}); return {fe, meso: meso.map(m => P(...m))}; }
    for (const {v} of rings) {
      const N = P(...v[0]);
      s.stroke([[fe[0] + (N[0] - fe[0]) * .3, fe[1] + (N[1] - fe[1]) * .3], [N[0] + (fe[0] - N[0]) * .2, N[1] + (fe[1] - N[1]) * .2]], {w: 1.6, amp: .3, color: C.blue});
      s.fill(circle(N[0], N[1], 9.5), C.paper, {amp: .2});
      s.stroke(circle(N[0], N[1], 9.5), {w: 1.6, amp: .3});
      s.text(N[0], N[1] + 4.5, "N", {size: 12.5, italic: false});
    }
    s.fill(circle(fe[0], fe[1], 19), C.paper, {amp: .3});
    s.fill(circle(fe[0], fe[1], 19), C.pink, {amp: .6, opacity: .6});
    s.stroke(circle(fe[0], fe[1], 19), {w: 1.8, amp: .3});
    s.text(fe[0], fe[1] + 6, "Fe", {size: 17, italic: true});
    return {fe, meso: meso.map(m => P(...m))};
  }
  function leader(s, from, to, label, anchor = "start") {
    s.fill(circle(from[0], from[1], 3), C.red, {amp: .2});
    dashed(s, [from, to], {w: 1.1, color: C.red});
    s.text(to[0] + (anchor === "start" ? 6 : -6), to[1] + 4, label, {size: 12.5, mono: true, anchor, color: C.red});
  }
  // ----- Charts from the published measurements -----
  // ratio = fastest alternative median / Heme median, so > 1 favours Heme.
  function ratios(kind) {
    const suites = window.HEME?.benchmarks?.suites;
    if (!suites) return [];
    const best = row => {
      const others = Object.entries(row.metrics).filter(([name]) => name !== row.primary).map(([, m]) => m.ms);
      return Math.min(...others) / row.metrics[row.primary].ms;
    };
    if (kind === "cli") {
      const by = new Map();
      for (const row of suites.cli.rows) {
        if (!by.has(row.primary)) by.set(row.primary, []);
        by.get(row.primary).push(Math.log(best(row)));
      }
      return [...by].map(([label, logs]) => ({label, ratio: Math.exp(logs.reduce((a, b) => a + b, 0) / logs.length), n: logs.length}));
    }
    return suites.compiler.rows.map(row => ({label: row.label, ratio: best(row)}));
  }
  function chart(s, rows, labelWidth) {
    const W = 720, top = 34, rowH = 40, H = top + rows.length * rowH + 44;
    const x0 = labelWidth + (W - labelWidth - 20) * .32, span = W - 30 - x0, k = span / Math.log2(64);
    const x = r => x0 + Math.max(-x0 + labelWidth + 8, Math.min(span, Math.log2(r) * k));
    // grid of ratios
    for (const r of [.25, .5, 2, 4, 16, 64]) {
      const gx = x(r);
      if (gx < labelWidth + 4) continue;
      dashed(s, [[gx, top - 10], [gx, H - 34]], {w: .9, amp: .3});
      s.text(gx, H - 14, (r < 1 ? r : r.toFixed(0)) + "×", {size: 12.5, mono: true});
    }
    s.text(x0, H - 14, "1×", {size: 12.5, mono: true});
    rows.forEach((row, i) => {
      const y = top + i * rowH, end = x(row.ratio), win = row.ratio >= 1;
      const a = Math.min(x0, end), b = Math.max(x0, end) + .01;
      const bar = [[a, y + 6], [b, y + 6], [b, y + rowH - 10], [a, y + rowH - 10]];
      s.fill(bar, win ? C.ochre : C.blue, {amp: .9, dx: 3, dy: 3, opacity: win ? 1 : .8});
      if (b - a > 6) s.hatch(bar, {angle: win ? 45 : -45, gap: 6, w: .7});
      s.stroke([...bar, bar[0], [a + 6, y + 6]], {w: 1.6, amp: .35});
      s.text(labelWidth - 4, y + rowH / 2 + 2, row.label, {size: 14, mono: true, anchor: "end"});
      const tag = row.ratio >= 10 ? row.ratio.toFixed(0) + "×" : row.ratio.toFixed(2) + "×";
      s.text(win ? b + 8 : a - 8, y + rowH / 2 + 2, tag, {size: 14, mono: true, anchor: win ? "start" : "end", italic: false});
    });
    s.stroke([[x0, top - 14], [x0, H - 34]], {w: 2.2, amp: .3});
    s.text(x0 + 8, top - 16, "Heme faster →", {size: 13, anchor: "start"});
    s.text(x0 - 8, top - 16, "← slower", {size: 13, anchor: "end"});
    return `0 0 ${W} ${H}`;
  }
  const ART = {
    // A riso landscape print, laid down plate by plate. The molecule the
    // language is named after rises like a sun over hills and a halftone sky.
    hero(s) {
      const W = 1200, H = 560;
      const wave = (y0, amps, seed, x0 = -20, x1 = W + 20) => {
        const pts = [];
        for (let x = x0; x <= x1; x += 12) {
          let y = y0;
          amps.forEach(([a, f], i) => { y += a * Math.sin(x * f + seed * (i + 1.7)); });
          pts.push([x, y]);
        }
        return pts;
      };
      const at = (pts, x) => { let best = pts[0]; for (const p of pts) if (Math.abs(p[0] - x) < Math.abs(best[0] - x)) best = p; return best[1]; };
      const ground = pts => [...pts, [W + 20, H + 20], [-20, H + 20]];
      const cloud = (cx, cy, w) => {
        const pts = [];
        for (let a = 0; a <= Math.PI * 2 + .01; a += .05) {
          const bump = 1 + .16 * Math.abs(Math.sin(a * 3.5)) + .06 * Math.sin(a * 9);
          pts.push([cx + Math.cos(a) * w * bump, cy + Math.sin(a) * w * .34 * bump]);
        }
        return pts;
      };
      // Plate 1: halftone sky and clouds
      s.layer("sky");
      s.halftone([[0, 0], [W * .42, 0], [W * .3, 300], [0, 360]], {color: C.blue, gap: 12, max: 3.3, from: [0, 0], to: [1.1, 1.2], angle: 15});
      s.halftone([[W * .62, 0], [W, 0], [W, 330], [W * .74, 280]], {color: C.pink, gap: 12, max: 3, from: [1, 0], to: [1.2, 1.3], angle: -15});
      s.layer("clouds", "drift");
      for (const [cx, cy, w] of [[250, 120, 92], [960, 210, 74]]) {
        const c = cloud(cx, cy, w);
        s.fill(c, C.paper, {amp: .4});
        s.halftone(c, {color: C.blue, gap: 7, max: 2, from: [.5, 1], to: [.4, 1.3], angle: 0});
        s.stroke(c, {w: 1.4, amp: .5});
      }
      // Plate 2: the sun, with halo, rays and pink shading
      s.layer("sun");
      s.fill(circle(600, 300, 250, 0, 0), C.ochre, {amp: 3, opacity: .22});
      s.fill(circle(600, 300, 205, 0, 0), C.ochre, {amp: 2.6});
      s.stroke(circle(600, 300, 236, .6, .35), {w: 1.2, amp: .8});
      for (let i = 0; i < 28; i++) {
        const a = Math.PI + i / 27 * Math.PI, r0 = 252 + (i % 2) * 6, r1 = r0 + 14 + (i % 3) * 6;
        s.stroke([[600 + r0 * Math.cos(a), 300 + r0 * Math.sin(a)], [600 + r1 * Math.cos(a), 300 + r1 * Math.sin(a)]], {w: 1.3, amp: .2});
      }
      // Plate 3: a misregistered pink pass, then the ink plate for the molecule
      s.layer("ghost");
      s.pen = C.pink;
      const plate = s.el("g", {transform: "translate(4 3)", opacity: ".85"});
      const keep = s.svg; s.svg = plate;
      porphyrin(s, 600, 292, 17.5, .12, true);
      s.svg = keep; s.pen = null;
      s.layer("molecule");
      porphyrin(s, 600, 292, 17.5, .12);
      // Plate 4: opaque hills, so the sun sets behind them
      s.layer("hills");
      const back = wave(392, [[20, .006], [8, .019]], 1.1);
      const mid = wave(436, [[22, .0045], [9, .014]], 2.3);
      const front = wave(486, [[18, .005], [7, .021]], 3.7);
      for (const [line, ink] of [[back, C.teal], [mid, C.pink], [front, C.blue]]) {
        s.fill(ground(line), C.paper, {amp: 0});
        s.fill(ground(line), ink, {amp: 1.6, opacity: ink === C.blue ? .9 : .78});
        if (ink === C.teal) {
          // a row of pines along the back ridge
          for (const x of [96, 128, 150, 1012, 1040, 1076, 1104]) {
            const y = at(back, x) + 4, h = 26 + (x % 7) * 3;
            const tree = [[x - 10, y], [x, y - h], [x + 10, y]];
            s.fill(tree, C.teal, {amp: .4});
            s.hatch(tree, {angle: 60, gap: 4, w: .6});
            s.stroke([...tree, tree[0]], {w: 1.3, amp: .2});
          }
        }
        s.stroke(line, {w: 1.6, amp: .5});
      }
      // Plate 5: ink details
      s.layer("ink");
      for (let k = 1; k <= 4; k++) s.stroke(wave(436 + k * 10, [[22 - k * 2, .0045], [9, .014]], 2.3, 30, W - 30), {w: .8, amp: .5});
      for (let k = 1; k <= 3; k++) s.stroke(wave(486 + k * 15, [[18, .005], [7, .021]], 3.7, -10, W + 10), {w: 1.2, amp: .6, color: C.paper});
      for (const [x, y, r] of [[214, 300, 4], [1010, 300, 5], [1150, 300, 4], [440, 70, 3], [770, 60, 3], [60, 250, 4]]) {
        s.stroke([[x - r, y], [x + r, y]], {w: 1.5, amp: .2}); s.stroke([[x, y - r], [x, y + r]], {w: 1.5, amp: .2});
      }
      s.fill(circle(1050, 120, 28, 0, 0), C.ochre, {amp: 1});
      s.fill(circle(1063, 111, 25, 0, 0), C.paper, {amp: 1});
      s.layer("birds", "flap");
      for (const [x, y, k] of [[318, 196, 1], [352, 176, .75], [884, 150, .9], [912, 168, .6]]) {
        const bird = s.el("g", {class: "bird", style: `transform-origin:${x}px ${y}px; animation-delay:${(x % 7) * -.13}s`});
        const keep2 = s.svg; s.svg = bird;
        s.stroke(spline([[x - 12 * k, y - 4 * k], [x - 5 * k, y - 6 * k], [x, y]]), {w: 1.6, amp: .2});
        s.stroke(spline([[x, y], [x + 5 * k, y - 6 * k], [x + 12 * k, y - 4 * k]]), {w: 1.6, amp: .2});
        s.svg = keep2;
      }
    },
    // A function drawn as a room. Output goes through the declared door.
    effects(s) {
      s.hatch(room(30, 40, 130, 130, 20, 84, 84).slice(0, -1), {angle: 45, gap: 9, w: .7});
      s.fill(rrect(52, 62, 86, 86, 14, 0), C.paper, {amp: .3});
      s.fill(rrect(52, 62, 86, 86, 14, 0), C.ochre, {amp: 1.2, dx: 4, dy: 4});
      s.stroke(rrect(30, 40, 130, 130, 20, 16), {w: 2.6});
      s.stroke(circle(95, 105, 24), {w: 2.2});
      s.stipple(95, 105, 22, {n: 110});
      s.text(95, 198, "sum — pure", {size: 14});
      s.stroke(room(208, 40, 130, 130, 20, 84, 124), {w: 2.6});
      s.fill(rrect(208, 40, 130, 130, 20, 0), C.teal, {amp: 1.5, dx: 6, dy: 6, opacity: .55});
      s.fill(circle(268, 105, 24), C.pink, {amp: .5});
      arrow(s, spline([[296, 100], [326, 94], [364, 92]]), {w: 2.2, color: C.red});
      s.text(272, 198, "main — console", {size: 14});
    },
    targets(s) {
      s.fill(circle(88, 124, 44), C.ochre, {amp: 1.4, dx: 5, dy: 4});
      s.stroke(circle(88, 124, 44), {w: 2.4});
      s.stipple(88, 124, 42, {n: 160});
      s.text(88, 196, "one source", {size: 13.5});
      arrow(s, spline([[138, 104], [184, 76], [228, 68]]));
      arrow(s, spline([[138, 144], [184, 170], [228, 178]]));
      const sq = [[244, 32], [316, 32], [316, 102], [244, 102]];
      s.fill(sq, C.teal, {amp: 1.4, dx: 5, dy: 5});
      s.hatch(sq, {angle: 45, gap: 7, w: .8});
      s.stroke([...sq, sq[0], [260, 32]], {w: 2.4});
      s.text(280, 124, "native", {size: 13.5});
      const hex = Array.from({length: 7}, (_, i) => [280 + 38 * Math.cos(i * Math.PI / 3 + .52), 176 + 38 * Math.sin(i * Math.PI / 3 + .52)]);
      s.fill(hex.slice(0, 6), C.pink, {amp: 1.2, dx: 5, dy: 5});
      s.stroke(hex, {w: 2.4});
      s.text(280, 236, "wasm", {size: 13.5});
    },
    merge(s) {
      const a = circle(148, 92, 56, 0, 0), b = circle(212, 92, 56, 0, 0);
      s.fill(a, C.ochre, {amp: 1.6}); s.fill(b, C.blue, {amp: 1.6, opacity: .85});
      s.hatch(a, {angle: 45, gap: 8, w: .7});
      s.stroke(circle(148, 92, 56), {w: 1.8}); s.stroke(circle(212, 92, 56), {w: 1.8});
      s.stroke(spline([[60, 18], [92, 70], [150, 140], [176, 190], [180, 244]]), {w: 2.6});
      s.stroke(spline([[300, 18], [262, 74], [206, 140], [182, 190]]), {w: 2.6});
      s.fill(circle(180, 192, 8), C.ink, {amp: .4});
      s.text(56, 50, "ours", {size: 14, anchor: "end"});
      s.text(306, 50, "theirs", {size: 14, anchor: "start"});
    },
    sandbox(s) {
      const outer = rrect(96, 56, 168, 150, 18, 0);
      s.fill(outer, C.teal, {amp: 1.4, dx: 6, dy: 6});
      s.hatch(outer, {angle: 60, gap: 7, w: .7});
      s.fill(rrect(118, 78, 124, 106, 12, 0), C.paper, {amp: .3});
      s.stroke(rrect(96, 56, 168, 150, 18, 16), {w: 2.6});
      s.stroke(rrect(118, 78, 124, 106, 12, 12), {w: 1.6});
      s.fill(circle(180, 131, 26), C.pink, {amp: .8});
      s.fill(rrect(162, 28, 36, 30, 5, 0), C.ochre, {amp: .8, dx: 3, dy: 3});
      s.stroke(rrect(162, 28, 36, 30, 5, 8), {w: 2.2});
      s.stroke(spline([[169, 30], [169, 16], [180, 8], [191, 16], [191, 30]]), {w: 2.2});
      s.text(180, 234, "fresh instance, no imports", {size: 13.5});
    },
    selfhost(s) {
      s.fill(circle(180, 126, 58), C.ochre, {amp: 1.6, dx: 5, dy: 5});
      s.stroke(circle(180, 126, 58), {w: 2.2});
      s.stipple(180, 126, 56, {n: 200, color: C.blue});
      const ring = Array.from({length: 60}, (_, i) => { const a = -1.1 + i / 59 * 5.6; return [180 + 90 * Math.cos(a), 126 + 90 * Math.sin(a)]; });
      arrow(s, ring, {w: 2.6, head: 13, color: C.blue});
      s.fill(rrect(132, 112, 96, 30, 6, 0), C.paper, {amp: .2});
      s.text(180, 133, "heme.heme", {size: 14, mono: true});
    },
    proofs(s) {
      const steps = [[60, 210], [60, 172], [118, 172], [118, 134], [176, 134], [176, 96], [234, 96], [234, 58], [292, 58], [292, 210]];
      s.fill(steps, C.ochre, {amp: 1.4, dx: 6, dy: 6});
      s.hatch(steps, {angle: 45, gap: 8, w: .7});
      s.stroke(steps.slice(0, 9), {w: 2.6});
      s.stroke([[48, 210], [306, 210]], {w: 2});
      s.fill(circle(292, 34, 20), C.pink, {amp: .8});
      s.stroke([[280, 34], [290, 45], [306, 22]], {w: 3.2});
      s.text(150, 238, "each step checked in Lean", {size: 13.5});
    },
    tools(s) {
      s.stroke(rrect(40, 40, 280, 170, 12, 14), {w: 2.6});
      const bar = [[42, 42], [318, 42], [318, 72], [42, 72]];
      s.fill(rrect(40, 40, 280, 170, 12, 0), C.blue, {amp: 1.5, dx: 7, dy: 7, opacity: .35});
      s.fill(bar, C.teal, {amp: 1});
      s.hatch(bar, {angle: 45, gap: 6, w: .7});
      s.stroke([[40, 73], [320, 73]], {w: 1.8});
      s.text(60, 104, "$ hjq '.[] | .name'", {anchor: "start", size: 14, mono: true});
      s.text(60, 130, "$ hgrep -F fn src", {anchor: "start", size: 14, mono: true});
      s.text(60, 156, "$ hwc -l main.heme", {anchor: "start", size: 14, mono: true});
      s.fill(rrect(60, 170, 10, 20, 1, 0), C.pink, {amp: .2});
    },
    "chart-cli"(s) { return chart(s, ratios("cli").sort((a, b) => b.ratio - a.ratio), 90); },
    "chart-native"(s) { return chart(s, ratios("native").sort((a, b) => b.ratio - a.ratio), 210); },
    // report() as a room with two doors. A declared effect opens its door.
    doors(s) {
      const open = new Set((s.host?.dataset.open || "").split(",").filter(Boolean));
      const L = 40, T = 40, R = 300, B = 270, r = 24;
      const doors = [["console", 78, 132], ["args", 176, 230]];
      s.fill(rrect(L, T, R - L, B - T, r, 0), C.oat || "#EADFC6", {amp: 1.2, dx: 8, dy: 8, opacity: .9});
      s.fill(rrect(L + 18, T + 18, R - L - 36, B - T - 36, 14, 0), C.paper, {amp: .4});
      s.hatch(rrect(L, T, R - L, B - T, r, 0), {angle: 50, gap: 8, w: .6});
      s.fill(rrect(L + 18, T + 18, R - L - 36, B - T - 36, 14, 0), C.paper, {amp: .2});
      // walls, with a gap for each door
      s.stroke(room(L, T, R - L, B - T, r, doors[0][1], doors[1][2]), {w: 2.6});
      s.stroke([[R, doors[0][2]], [R, doors[1][1]]], {w: 2.6});
      s.text((L + R) / 2, B + 24, "fn report()", {size: 15, mono: true});
      // the function's core
      s.fill(circle(150, 156, 38), C.ochre, {amp: 1.2, dx: 4, dy: 4});
      s.stipple(150, 156, 36, {n: 120, color: C.ink});
      s.stroke(circle(150, 156, 38), {w: 2.2});
      for (const [name, y0, y1] of doors) {
        const y = (y0 + y1) / 2, isOpen = open.has(name);
        if (isOpen) {
          // the door leaf swings outward
          s.stroke([[R, y0], [R + 34, y0 - 16]], {w: 2.2});
          s.fill([[R, y0], [R + 34, y0 - 16], [R + 34, y1 - 22], [R, y1]], C.teal, {amp: .5, opacity: .7});
          arrow(s, spline([[186, 150 + (y - 156) * .4], [250, y], [R + 70, y]]), {w: 2.2});
        } else {
          const door = [[R - 8, y0], [R + 8, y0], [R + 8, y1], [R - 8, y1]];
          s.fill(door, C.pink, {amp: .4});
          s.hatch(door, {angle: 45, gap: 4, w: .6});
          s.stroke([...door, door[0]], {w: 2});
          s.stroke(spline([[186, 150 + (y - 156) * .4], [240, y], [R - 16, y]]), {w: 2.2});
          s.stroke([[R - 30, y - 10], [R - 14, y + 6]], {w: 3, color: C.pink});
          s.stroke([[R - 14, y - 10], [R - 30, y + 6]], {w: 3, color: C.pink});
        }
        s.text(R - 14, y0 - 8, name, {size: 13, mono: true, anchor: "end"});
      }
      // what lies outside each door
      const bx = 382, by = 66;
      s.fill(rrect(bx, by, 120, 50, 14, 0), open.has("console") ? C.ochre : C.paper, {amp: .8, dx: 4, dy: 4});
      s.stroke(rrect(bx, by, 120, 50, 14, 12), {w: 2});
      s.stroke([[bx + 18, by + 50], [bx + 8, by + 64], [bx + 32, by + 50]], {w: 2});
      s.text(bx + 60, by + 31, "print", {size: 16, mono: true});
      const cards = [[388, 178], [396, 186], [404, 194]];
      for (const [x, y] of cards) {
        s.fill(rrect(x, y, 96, 46, 6, 0), C.paper, {amp: .3});
        if (x === 404) s.fill(rrect(x, y, 96, 46, 6, 0), open.has("args") ? C.blue : C.paper, {amp: .6, opacity: .55});
        s.stroke(rrect(x, y, 96, 46, 6, 8), {w: 1.8});
      }
      s.text(452, 223, "argv", {size: 16, mono: true});
      return "0 0 540 310";
    },
    // A printed ribbon: words, riso stamps and registration marks.
    ticker(s) {
      const words = ["checked effects", "native code", "wasm32", "wasm64", "components", "semantic merge", "content-addressed", "self-hosted", "Lean proofs", "sandboxed eval"];
      const inks = [C.ochre, C.pink, C.teal, C.blue];
      let x = 28;
      words.forEach((word, i) => {
        const cx = x + 14, cy = 32, ink = inks[i % 4];
        const shape = i % 5;
        if (shape === 0) { s.fill(circle(cx, cy, 11), ink, {amp: .5}); s.stroke(circle(cx, cy, 11), {w: 1.5}); }
        else if (shape === 1) {
          const star = Array.from({length: 10}, (_, k) => { const a = -Math.PI / 2 + k * Math.PI / 5, rr = k % 2 ? 5.5 : 13; return [cx + rr * Math.cos(a), cy + rr * Math.sin(a)]; });
          s.fill(star, ink, {amp: .4}); s.stroke([...star, star[0]], {w: 1.4});
        } else if (shape === 2) {
          const hex = Array.from({length: 6}, (_, k) => [cx + 12 * Math.cos(k * Math.PI / 3), cy + 12 * Math.sin(k * Math.PI / 3)]);
          s.fill(hex, ink, {amp: .4}); s.hatch(hex, {angle: 45, gap: 4, w: .5}); s.stroke([...hex, hex[0]], {w: 1.4});
        } else if (shape === 3) {
          const sq = [[cx - 10, cy - 10], [cx + 10, cy - 10], [cx + 10, cy + 10], [cx - 10, cy + 10]];
          s.fill(sq, ink, {amp: .4, dx: 2, dy: 2}); s.stroke([...sq, sq[0]], {w: 1.4});
        } else {
          s.stroke(circle(cx, cy, 9), {w: 1.3}); s.stroke([[cx - 15, cy], [cx + 15, cy]], {w: 1.2}); s.stroke([[cx, cy - 15], [cx, cy + 15]], {w: 1.2});
        }
        s.text(x + 40, cy + 7, word, {size: 21, anchor: "start"});
        x += 40 + word.length * 10.4 + 46;
      });
      return `0 0 ${Math.round(x)} 64`;
    },
    // Source goes through the press and comes out as a Wasm module.
    compile(s) {
      const page = [[20, 26], [92, 26], [108, 42], [108, 134], [20, 134]];
      s.fill(page, C.paper, {amp: .3});
      s.fill(page, C.ochre, {amp: 1, dx: 5, dy: 5, opacity: .75});
      s.stroke([...page, page[0], [34, 26]], {w: 2});
      for (let i = 0; i < 4; i++) s.stroke([[32, 56 + i * 18], [32 + [56, 40, 62, 30][i], 56 + i * 18]], {w: 1.3, amp: .4});
      s.text(64, 156, "main.heme", {size: 12.5, mono: true});
      arrow(s, spline([[116, 80], [136, 74], [154, 80]]), {w: 1.8, head: 8});
      // the roller
      s.fill(circle(198, 62, 26), C.teal, {amp: .6, dx: 3, dy: 3});
      s.hatch(circle(198, 62, 26, 0, 0), {angle: 70, gap: 5, w: .6});
      s.stroke(circle(198, 62, 26), {w: 2});
      s.fill(circle(198, 62, 5), C.ink, {amp: .2});
      s.stroke([[160, 96], [236, 96]], {w: 2.2});
      s.stroke([[166, 104], [230, 104]], {w: 1.2});
      s.text(198, 130, "heme compile", {size: 12.5, mono: true});
      arrow(s, spline([[244, 80], [262, 74], [280, 80]]), {w: 1.8, head: 8});
      const hex = Array.from({length: 7}, (_, i) => [326 + 38 * Math.cos(i * Math.PI / 3 + .52), 78 + 38 * Math.sin(i * Math.PI / 3 + .52)]);
      s.fill(hex.slice(0, 6), C.pink, {amp: .8, dx: 4, dy: 4});
      s.stroke(hex, {w: 2});
      s.text(326, 84, "wasm", {size: 14, mono: true});
      return "0 0 380 170";
    },
    // Base, two branches and a merge. A conflict stamps the merge node.
    branches(s) {
      const state = s.host?.dataset.state || "";
      const y = 58, X = [200, 600, 1000];
      s.stroke(spline([[60, y], [X[0], y]]), {w: 2.2});
      s.stroke(spline([[X[0], y], [X[0] + 180, y - 30], [X[1], y - 34]]), {w: 2.2, color: C.ink});
      s.stroke(spline([[X[0], y], [X[0] + 360, y + 26], [X[2] - 220, y + 30], [X[2], y + 30]]), {w: 2.2});
      s.stroke(spline([[X[1], y - 34], [X[1] + 220, y - 30], [1110, y - 4], [1150, y]]), {w: 2, amp: .8});
      s.stroke(spline([[X[2], y + 30], [1080, y + 26], [1150, y]]), {w: 2, amp: .8});
      for (const [x, yy, ink, label] of [[X[0], y, C.paper, "base"], [X[1], y - 34, C.pink, "ours"], [X[2], y + 30, C.ochre, "theirs"]]) {
        s.fill(circle(x, yy, 13), ink, {amp: .4, dx: 2, dy: 2});
        s.stroke(circle(x, yy, 13), {w: 2});
        s.text(x, yy - 22, label, {size: 14});
      }
      const conflict = state === "conflict", merged = state === "merged";
      s.fill(circle(1160, y, 18), conflict ? C.pink : merged ? C.teal : C.paper, {amp: .5, dx: 3, dy: 3});
      s.stroke(circle(1160, y, 18), {w: 2.4});
      if (conflict) { s.stroke([[1150, y - 10], [1170, y + 10]], {w: 2.6}); s.stroke([[1170, y - 10], [1150, y + 10]], {w: 2.6}); }
      else if (merged) s.stroke([[1150, y], [1157, y + 8], [1171, y - 9]], {w: 2.6});
      s.text(1160, y + 38, conflict ? "conflict" : merged ? "merged" : "merge", {size: 14, anchor: "middle"});
      return "0 -18 1200 130";
    },
    stopwatch(s) {
      s.fill(circle(92, 92, 62), C.blue, {amp: 1, dx: 6, dy: 6, opacity: .55});
      s.fill(circle(92, 92, 62), C.paper, {amp: .4});
      s.halftone(circle(92, 92, 58, 0, 0), {color: C.ochre, gap: 7, max: 2.6, from: [1, 1], to: [.9, .9], angle: 20});
      s.stroke(circle(92, 92, 62), {w: 2.4});
      s.fill(rrect(80, 14, 24, 14, 3, 0), C.ochre, {amp: .4});
      s.stroke(rrect(80, 14, 24, 14, 3, 6), {w: 2});
      s.stroke([[92, 28], [92, 32]], {w: 2});
      for (let i = 0; i < 12; i++) { const a = i * Math.PI / 6; s.stroke([[92 + 50 * Math.cos(a), 92 + 50 * Math.sin(a)], [92 + 56 * Math.cos(a), 92 + 56 * Math.sin(a)]], {w: i % 3 ? 1.2 : 2}); }
      s.stroke([[92, 92], [92 + 34 * Math.cos(-1.1), 92 + 34 * Math.sin(-1.1)]], {w: 2.6, color: C.pink});
      s.stroke([[92, 92], [72, 92]], {w: 2});
      s.fill(circle(92, 92, 5), C.ink, {amp: .2});
      for (const [x, h, ink] of [[184, 70, C.ochre], [212, 30, C.blue], [240, 96, C.ochre], [268, 22, C.blue]]) {
        const bar = [[x, 150 - h], [x + 20, 150 - h], [x + 20, 150], [x, 150]];
        s.fill(bar, ink, {amp: .5}); s.hatch(bar, {angle: 45, gap: 5, w: .6}); s.stroke([...bar, bar[0]], {w: 1.6});
      }
      s.stroke([[176, 150], [298, 150]], {w: 2});
      return "0 0 310 170";
    },
    // A small riso stamp, one shape per tool.
    stamp(s) {
      const i = Number(s.host?.dataset.i || 0), cx = 14, cy = 14;
      const ink = [C.ochre, C.pink, C.teal, C.blue, C.ochre, C.pink, C.teal][i % 7];
      const shapes = [
        () => circle(cx, cy, 10, 0, 0),
        () => Array.from({length: 10}, (_, k) => { const a = -Math.PI / 2 + k * Math.PI / 5, r = k % 2 ? 5 : 11.5; return [cx + r * Math.cos(a), cy + r * Math.sin(a)]; }),
        () => Array.from({length: 6}, (_, k) => [cx + 11 * Math.cos(k * Math.PI / 3), cy + 11 * Math.sin(k * Math.PI / 3)]),
        () => [[cx - 9, cy - 9], [cx + 9, cy - 9], [cx + 9, cy + 9], [cx - 9, cy + 9]],
        () => [[cx, cy - 11], [cx + 11, cy + 9], [cx - 11, cy + 9]],
        () => Array.from({length: 8}, (_, k) => [cx + 10.5 * Math.cos(k * Math.PI / 4 + .39), cy + 10.5 * Math.sin(k * Math.PI / 4 + .39)]),
        () => [[cx - 11, cy], [cx, cy - 11], [cx + 11, cy], [cx, cy + 11]],
      ];
      const pts = shapes[i % 7]();
      s.fill(pts, ink, {amp: .3, dx: 1.5, dy: 1.5});
      s.stroke([...pts, pts[0]], {w: 1.5, amp: .2});
      return "0 0 30 30";
    },
    // An agent reads AGENTS.md and answers in Heme.
    agent(s) {
      const page = [[70, 30], [210, 30], [236, 56], [236, 220], [70, 220]];
      s.fill(page, C.paper, {amp: .3});
      s.fill(page, C.ochre, {amp: 1.4, dx: 7, dy: 7, opacity: .7});
      s.stroke([...page, page[0], [90, 30]], {w: 2.4});
      s.stroke([[210, 30], [210, 56], [236, 56]], {w: 1.8});
      s.text(86, 62, "AGENTS.md", {anchor: "start", size: 13, mono: true});
      for (let i = 0; i < 5; i++) s.stroke([[88, 88 + i * 24], [88 + [120, 96, 128, 80, 110][i], 88 + i * 24]], {w: 1.5, amp: .6});
      s.fill(circle(224, 196, 26), C.pink, {amp: .8});
      s.stroke([[212, 196], [221, 206], [238, 186]], {w: 2.8});
      s.fill(rrect(252, 70, 96, 44, 12, 0), C.teal, {amp: 1, dx: 4, dy: 4});
      s.stroke(rrect(252, 70, 96, 44, 12, 10), {w: 2});
      s.stroke([[264, 114], [258, 128], [278, 114]], {w: 2});
      s.text(300, 98, "use Heme", {size: 15});
    },
    // From source to page: site.heme assembles, ink.heme draws, the browser shows.
    made(s) {
      const page = [[30, 60], [130, 60], [150, 80], [150, 210], [30, 210]];
      s.fill(page, C.paper, {amp: .3});
      s.fill(page, C.teal, {amp: 1.2, dx: 6, dy: 6, opacity: .8});
      s.stroke([...page, page[0], [46, 60]], {w: 2.2});
      s.stroke([[130, 60], [130, 80], [150, 80]], {w: 1.6});
      for (let i = 0; i < 5; i++) s.stroke([[46, 104 + i * 20], [46 + [70, 54, 84, 40, 64][i], 104 + i * 20]], {w: 1.3, amp: .5});
      s.text(90, 238, "site.heme", {size: 14, mono: true});
      arrow(s, spline([[160, 134], [186, 122], [212, 130]]), {w: 2});
      // a pen nib
      const nib = [[262, 70], [292, 110], [276, 190], [262, 206], [248, 190], [232, 110]];
      s.fill(nib, C.ochre, {amp: 1, dx: 5, dy: 5});
      s.hatch(nib, {angle: 45, gap: 6, w: .7});
      s.stroke([...nib, nib[0]], {w: 2.2});
      s.stroke([[262, 120], [262, 196]], {w: 1.6});
      s.fill(circle(262, 120, 6), C.paper, {amp: .2});
      s.stroke(circle(262, 120, 6), {w: 1.4});
      s.text(262, 238, "ink.heme", {size: 14, mono: true});
      arrow(s, spline([[300, 134], [326, 122], [352, 130]]), {w: 2});
      // the page in a browser window
      const win = rrect(364, 56, 196, 152, 10, 0);
      s.fill(win, C.blue, {amp: 1.2, dx: 6, dy: 6, opacity: .45});
      s.fill(win, C.paper, {amp: .3});
      s.stroke(rrect(364, 56, 196, 152, 10, 10), {w: 2.2});
      s.stroke([[364, 80], [560, 80]], {w: 1.6});
      for (const [i, c] of [C.pink, C.ochre, C.teal].entries()) s.fill(circle(378 + i * 12, 68, 3.6), c, {amp: .3});
      s.fill(circle(462, 150, 34, 0, 0), C.ochre, {amp: 1});
      const hill = [[370, 176], [410, 160], [460, 170], [510, 154], [556, 166], [556, 204], [370, 204]];
      s.fill(hill, C.pink, {amp: 1});
      s.stroke(hill.slice(0, 5), {w: 1.4});
      s.text(462, 238, "this page", {size: 14});
    },
    mark(s) {
      for (let q = 0; q < 4; q++) {
        const a = q * Math.PI / 2 + Math.PI / 4;
        s.stroke([[20 + 9 * Math.cos(a), 20 + 9 * Math.sin(a)], [20 + 17 * Math.cos(a), 20 + 17 * Math.sin(a)]], {w: 3, amp: .2});
      }
      s.fill(circle(20, 20, 16.5, 0, 0), C.ochre, {amp: .5});
      s.stroke(circle(20, 20, 16.5, 0, .1), {w: 1.6, amp: .25});
      s.fill(circle(20, 20, 7.5), C.pink, {amp: .3});
      s.stroke(circle(20, 20, 7.5), {w: 1.4, amp: .2});
    },
  };
  const BOX = {hero: "0 0 1200 560", mark: "0 0 40 40", effects: "0 0 380 210", agent: "0 0 380 250", made: "0 0 590 260"};

  const timings = {};
  // Replay a riso press run: each plate rolls across the paper and settles
  // into register. Reduced motion shows the finished print at once.
  const ORDER = ["sky", "clouds", "sun", "hills", "ghost", "molecule", "ink", "birds"];
  const NAMES = {sky: "halftone sky", clouds: "clouds", sun: "sun", hills: "hills", ghost: "pink plate", molecule: "ink plate", ink: "details", birds: "birds"};
  let pressing = 0;
  function press(svg, layers, host) {
    if (matchMedia("(prefers-reduced-motion: reduce)").matches || document.body.classList.contains("paused")) return;
    const run = ++pressing;
    const [, , vw, vh] = svg.getAttribute("viewBox").split(" ").map(Number);
    const defs = document.createElementNS(NS, "defs");
    svg.prepend(defs);
    const note = host.parentNode.querySelector("[data-ink-time]");
    const done = note?.textContent;
    const plates = ORDER.map(n => layers.find(g => g.dataset.plate === n)).filter(Boolean);
    plates.forEach((g, i) => {
      const clip = document.createElementNS(NS, "clipPath");
      clip.id = "roll-" + run + "-" + i;
      const rect = document.createElementNS(NS, "rect");
      rect.setAttribute("x", -40); rect.setAttribute("y", -40); rect.setAttribute("height", vh + 80); rect.setAttribute("width", 0);
      clip.append(rect); defs.append(clip);
      g.setAttribute("clip-path", `url(#${clip.id})`);
      g.style.opacity = "0";
      g.__roll = rect;
    });
    const start = performance.now(), each = 420, gap = 300;
    const ease = t => 1 - Math.pow(1 - t, 3);
    function frame(now) {
      if (run !== pressing || !svg.isConnected) return;
      let active = -1;
      plates.forEach((g, i) => {
        const t = Math.max(0, Math.min(1, (now - start - i * gap) / each));
        if (t > 0 && t < 1) active = i;
        const e = ease(t);
        g.__roll.setAttribute("width", (vw + 80) * e);
        g.style.opacity = String(Math.min(1, t * 3));
        const off = (1 - e) * 7;
        g.style.transform = t < 1 ? `translate(${off}px, ${-off * .6}px)` : "";
        if (t >= 1 && g.hasAttribute("clip-path")) g.removeAttribute("clip-path");
      });
      if (note && active >= 0) note.textContent = `Printing plate ${active + 1} of ${plates.length} · ${NAMES[plates[active].dataset.plate]}`;
      if (now - start < (plates.length - 1) * gap + each + 40) requestAnimationFrame(frame);
      else { defs.remove(); if (note && done) note.textContent = done; }
    }
    requestAnimationFrame(frame);
  }
  function draw(host, seed = 0) {
    const name = host.dataset.ink;
    if (!ART[name] || (!seed && host.querySelector("svg"))) return;
    host.querySelector("svg")?.remove();
    ensureGrain();
    const start = performance.now();
    const svg = document.createElementNS(NS, "svg");
    svg.setAttribute("viewBox", BOX[name] || "0 0 360 250");
    svg.setAttribute("aria-hidden", "true");
    svg.classList.add("ink");
    // Build off-document, grain the whole plate with one filter, attach once.
    const plate = document.createElementNS(NS, "g");
    plate.setAttribute("filter", "url(#riso)");
    svg.append(plate);
    const sheet = new Sheet(plate, name.length * 101 + name.charCodeAt(0) + seed * 7717);
    sheet.host = host;
    const box = ART[name](sheet);
    if (box) svg.setAttribute("viewBox", box);
    host.append(svg);
    timings[name] = performance.now() - start;
    const note = host.parentNode.querySelector("[data-ink-time]");
    if (note) note.textContent = `${engine ? "Heme Wasm" : "JavaScript"} · ${svg.querySelectorAll("path,circle").length} shapes in ${timings[name].toFixed(1)} ms`;
    if (sheet.layers.length) press(svg, sheet.layers, host);
  }
  // Draw the first plates now and the rest as they approach the viewport.
  const lazy = "IntersectionObserver" in window ? new IntersectionObserver(entries => {
    for (const e of entries) if (e.isIntersecting) { lazy.unobserve(e.target); draw(e.target); }
  }, {rootMargin: "600px 0px"}) : null;
  const run = () => {
    document.querySelectorAll("[data-ink]").forEach(host => {
      if (!lazy || host.closest(".mast, .hero, .ticker")) draw(host); else lazy.observe(host);
    });
    // Riso stamps for the tool list, which tools.js fills in.
    const list = document.getElementById("tool-list");
    if (list && !list.dataset.stamped) {
      list.dataset.stamped = "1";
      const stampTools = () => [...list.children].forEach((button, i) => {
        if (button.querySelector(".stamp")) return;
        button.querySelector("svg.i")?.remove();
        const holder = document.createElement("span");
        holder.className = "stamp";
        holder.dataset.ink = "stamp";
        holder.dataset.i = String(i);
        button.prepend(holder);
        draw(holder);
      });
      stampTools();
      new MutationObserver(stampTools).observe(list, {childList: true});
    }
    // The branch graph follows the merge result.
    const graph = document.querySelector('[data-ink="branches"]'), mstatus = document.getElementById("merge-status");
    if (graph && mstatus && !graph.dataset.ready) {
      graph.dataset.ready = "1";
      new MutationObserver(() => {
        const t = mstatus.textContent;
        const state = /conflict/i.test(t) ? "conflict" : /merged|executed|clean/i.test(t) ? "merged" : "";
        if (state !== (graph.dataset.state || "")) { graph.dataset.state = state; if (graph.querySelector("svg")) draw(graph, 1); }
      }).observe(mstatus, {childList: true, characterData: true, subtree: true});
    }
    const reprint = document.getElementById("reprint");
    if (reprint && !reprint.dataset.ready) {
      reprint.dataset.ready = "1";
      let n = 0;
      reprint.addEventListener("click", () => draw(document.querySelector('.hero [data-ink="hero"]'), ++n));
    }
    const view = document.getElementById("view-ink");
    if (view && window.HEME?.ink && !view.dataset.ready) {
      view.dataset.ready = "1";
      view.addEventListener("click", () => window.hemeSource("website/ink.heme", window.HEME.ink,
        "These three functions run as WebAssembly on this page. They give every pen stroke its tremor and pressure."));
    }
  };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", run);
  else run();
  window.hemeInk = {draw, ART, timings, get engine() { return engine ? "wasm" : "js"; }};
})();
