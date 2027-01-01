// V8 dimensions in mm. Paper Y points down, FreeCAD Y points up. Angles in radians.
const { sin, cos, atan2, PI } = Math;
const origin = [260, 145, 0];
const clamp = (v, max) => Math.max(0, Math.min(max, v));

// Intersect circles about the motor and the pen, choosing the outward elbow.
// Keep the left shaft angle continuous across -π, as in desktop/src/motion.rs.
function arm(x, y, baseX, side) {
  const dx = x - baseX, dy = y - 400;
  const d2 = dx * dx + dy * dy;
  const a = (d2 + 180 ** 2 - 260 ** 2) / (2 * d2);
  const b = side * Math.sqrt(180 ** 2 / d2 - a * a);
  const ex = baseX + a * dx + b * dy, ey = 400 + a * dy - b * dx;
  let upper = atan2(ey - 400, ex - baseX);
  if (side === 1 && upper > 0) upper -= 2 * PI;
  return {
    base: [baseX, 400, 0], elbow: [ex, ey, 0],
    upper, fore: atan2(ey - y, ex - x),
  };
}

const left0 = arm(...origin.slice(0, 2), 210, 1);
const right0 = arm(...origin.slice(0, 2), 310, -1);
const tool0 = right0.fore - PI / 6;

// Column-major rigid transforms from the centre-of-paper CAD meshes to a pose.
function planar(from, to, angle, rise = 0) {
  const c = cos(angle), s = sin(angle);
  return [
    c, s, 0, 0, -s, c, 0, 0, 0, 0, 1, 0,
    to[0] - c * from[0] + s * from[1], to[1] - s * from[0] - c * from[1], rise, 1,
  ];
}

// Rotate a wheel around the tool's local Y axis, then carry it with the right arm.
function wheel(pen, tool, offset, z, spin) {
  const c = cos(tool), s = sin(tool), c0 = cos(tool0), s0 = sin(tool0);
  const a = cos(spin), b = sin(spin);
  const m = [
    c*a*c0 + s*s0, s*a*c0 - c*s0, -b*c0, 0,
    c*a*s0 - s*c0, s*a*s0 + c*c0, -b*s0, 0,
    c*b, s*b, a, 0,
    pen[0] + offset*c, pen[1] + offset*s, z, 1,
  ];
  const x0 = origin[0] + offset*c0, y0 = origin[1] + offset*s0;
  for (let i = 0; i < 3; ++i) m[12+i] -= x0*m[i] + y0*m[i+4] + z*m[i+8];
  return m;
}

export function solve(paperX = 148.5, paperY = 105, lift = 0) {
  paperX = clamp(paperX, 297);
  paperY = clamp(paperY, 210);
  lift = clamp(lift, 6);
  const x = 111.5 + paperX, y = 250 - paperY, pen = [x, y, 1.7 + lift];
  const left = arm(x, y, 210, 1), right = arm(x, y, 310, -1);
  left.delta = left.upper - left0.upper;
  right.delta = right.upper - right0.upper;
  const toolAngle = right.fore - PI / 6;
  const drumAngle = lift / 10, pulleyAngle = lift / 6;
  const transforms = {
    fixed: planar(origin, origin, 0),
    upperLeft: planar(left.base, left.base, left.delta),
    upperRight: planar(right.base, right.base, right.delta),
    foreLeft: planar(origin, pen, left.fore - left0.fore),
    foreRight: planar(origin, pen, right.fore - right0.fore),
    tool: planar(origin, pen, toolAngle - tool0),
    lift: planar(origin, pen, toolAngle - tool0, lift),
    drum: wheel(pen, toolAngle, 37.5, 111, drumAngle),
    pulleyA: wheel(pen, toolAngle, 6, 153, pulleyAngle),
    pulleyB: wheel(pen, toolAngle, 25, 153, pulleyAngle),
  };
  return { paperX, paperY, lift, pen, left, right, toolAngle, drumAngle, pulleyAngle, transforms };
}

// Optional centred output can share transforms.tool. Regenerate only when lift changes.
// The return spring has five turns and Ø0.61 wire. Keep both ends on their seats.
export function springPath(pose, centred = false) {
  const [x, y] = centred ? origin : pose.pen;
  const path = [];
  for (let i = 0; i <= 200; ++i) {
    const u = i / 200, t = 10 * PI * u;
    path.push([x + 7.315 * cos(t), y + 7.315 * sin(t), 42.32 + pose.lift + (17.26 - pose.lift) * u]);
  }
  return path;
}

// Ø0.8 cord. The common tangent joins the second R6 pulley to the R10 drum.
// The vertical leg shortens by exactly the amount spooled onto the drum.
const beta = PI / 2 - atan2(-42, 12.5) - Math.asin(4 / Math.hypot(12.5, 42));
export function cordPath(pose, centred = false) {
  const [x, y] = centred ? origin : pose.pen;
  const angle = centred ? tool0 : pose.toolAngle;
  const c = cos(angle), s = sin(angle);
  const path = [];
  function add(u, z) { path.push([x + c*u, y + s*u, z]); }
  function arc(cx, cz, r, start, end, count) {
    for (let i = 0; i <= count; ++i) {
      const t = start + (end - start) * i / count;
      add(cx - r * cos(t), cz + r * sin(t));
    }
  }
  const start = 134.9 + pose.lift;
  for (let i = 0; i < 16; ++i) add(0, start + (153 - start) * i / 16);
  arc(6, 153, 6, 0, PI / 2, 24);
  for (let i = 1; i < 16; ++i) add(6 + 19 * i / 16, 159);
  arc(25, 153, 6, PI / 2, beta, 20);
  for (let i = 1; i < 36; ++i) {
    const u = i / 36, r = 6 + 4 * u;
    add(25 + 12.5 * u - r * cos(beta), 153 - 42 * u + r * sin(beta));
  }
  arc(37.5, 111, 10, beta, PI * 1.5 + pose.drumAngle, 48);
  return path;
}
