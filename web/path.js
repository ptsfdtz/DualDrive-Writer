// Original A4 demo. Coordinates are millimetres from the upper left corner.
// Sample SVG curves once so the pen travels at uniform distance along a stroke.
const drawing = [
  ['轮廓', [
    'M28 18 H269 Q279 18 279 28 V182 Q279 192 269 192 H28 Q18 192 18 182 V28 Q18 18 28 18',
  ]],
  ['山景', [
    'M36 128 L61 103 70 106 89 82 97 85 120 48 139 74 147 71 172 99 188 84 220 121',
    'M71 127 L90 116 100 103 112 107 129 85 142 102 151 101 168 121 180 123',
    'M107 69 L116 65 120 71 125 62 133 66',
    'M189 72 A17 17 0 1 1 189.01 72',
    'M43 138 Q65 134 87 138 T132 138 T177 138 T222 138',
    'M69 149 Q84 146 102 149 T136 149',
    'M117 160 Q128 157 146 160 T182 160',
    'M153 43 Q160 39 165 46 Q170 40 176 41',
  ]],
  ['山', ['M244 52 L244 79','M231 62 L230 82 L257 79','M258 60 L257 83']],
  ['水', ['M244 103 L244 134 Q244 137 236 130','M230 114 L239 112 Q236 124 227 130',
    'M258 106 L248 116','M245 110 Q250 122 263 129']],
];
const parts = [], strokes = [], sections = [];
const lerp = (a, b, u) => a + (b - a) * u;
const smooth = u => u * u * (3 - 2 * u);
let end = 0, prev;
function add(s, duration, sample) {
  parts.push({ start: end, duration, sample, section: s });
  end += duration;
}
function point(stroke, f) {
  const t = Math.min(stroke.length - 1, f * (stroke.length - 1));
  const i = Math.min(stroke.length - 2, Math.floor(t));
  return stroke[i].map((v, k) => lerp(v, stroke[i + 1][k], t - i));
}
for (const [s, [name, paths]] of drawing.entries()) {
  sections.push({ name, start: end });
  for (const path of paths) {
    const curve = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    curve.setAttribute('d', path);
    const length = curve.getTotalLength(), n = Math.ceil(length / .65);
    const stroke = Array.from({ length: n + 1 }, (_, i) => {
      const p = curve.getPointAtLength(length * i / n);
      return [p.x, p.y];
    });
    const from = prev, to = stroke[0];
    if (prev) {
      add(s, .22, u => [...from, 4 * smooth(u)]);
      add(s, .10 + Math.hypot(to[0]-from[0], to[1]-from[1]) / 175,
        u => [lerp(from[0], to[0], smooth(u)), lerp(from[1], to[1], smooth(u)), 4]);
      add(s, .22, u => [...to, 4 * (1 - smooth(u))]);
    }
    const duration = length / (s < 2 ? 88 : 45);
    strokes.push({ stroke, start: end, duration });
    add(s, duration, u => [...point(stroke, u), 0]);
    prev = stroke.at(-1);
  }
}
add(3, .22, u => [...prev, 4 * smooth(u)]);
add(3, .7, () => [...prev, 4]);

export const duration = end;
export { sections };
export function sample(t) {
  const p = parts.find(part => t < part.start + part.duration) || parts.at(-1);
  const f = Math.max(0, Math.min(1, (t - p.start) / p.duration));
  return { coords: p.sample(f), section: p.section };
}
export function trace(ctx, t) {
  ctx.beginPath();
  for (const { stroke, start, duration } of strokes) {
    if (t <= start) break;
    const u = Math.min(1, (t - start) / duration);
    ctx.moveTo(...stroke[0]);
    for (let j = 1; j <= u * (stroke.length - 1); ++j) ctx.lineTo(...stroke[j]);
    if (u < 1) ctx.lineTo(...point(stroke, u));
  }
  ctx.stroke();
}
