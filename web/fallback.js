// Orthographic fallback for browsers where WebGL 2 is disabled.
// Model coordinates in mm, +Y towards the drive motors.
export function drawPlan(canvas, pose, ink) {
  const ratio = Math.min(window.devicePixelRatio || 1, 2);
  const w = Math.round(canvas.clientWidth * ratio), h = Math.round(canvas.clientHeight * ratio);
  if (!w || !h) return;
  if (canvas.width !== w) canvas.width = w;
  if (canvas.height !== h) canvas.height = h;
  const ctx = canvas.getContext('2d');
  const pad = Math.min(42 * ratio, h * .075);
  const s = Math.min(w / 532, (h - pad * 2) / 530);
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.clearRect(0, 0, w, h);
  ctx.save();
  ctx.setTransform(s, 0, 0, -s, w / 2 - 260 * s, h / 2 + 262 * s);
  const gradient = (y, end, ...colors) => {
    const g = ctx.createLinearGradient(0, y, 0, end);
    colors.forEach((color, i) => g.addColorStop(i / (colors.length - 1), color));
    return g;
  };
  function fill(color, shadow = 0) {
    if (shadow) {
      ctx.shadowColor = 'rgba(16,30,32,.28)';
      ctx.shadowOffsetY = shadow * s * .55;
      ctx.shadowBlur = shadow * s;
    }
    ctx.fillStyle = color;
    ctx.fill();
    if (shadow) ctx.shadowBlur = ctx.shadowOffsetY = 0;
  }
  function rect(x, y, width, height, r, color, shadow) {
    ctx.beginPath();
    ctx.roundRect(x, y, width, height, r);
    fill(color, shadow);
  }
  function circle(x, y, r, color, shadow) {
    ctx.beginPath();
    ctx.arc(x, y, r, 0, Math.PI * 2);
    fill(color, shadow);
  }
  const steel = '#a8aeae', graphite = '#30383e';
  rect(80, 7, 360, 450, 22, '#aaa69d', 13);
  rect(80, 10, 360, 450, 22, gradient(10, 460, '#c5c2ba', '#e0dbd1'));
  rect(103.5, 32, 313, 226, 7, '#525959', 3);
  rect(111.5, 40, 297, 210, .5, '#fffefa');
  ctx.save();
  ctx.scale(1, -1);
  ctx.drawImage(ink, 111.5, -250, 297, 210);
  ctx.restore();

  rect(180, 370, 160, 60, 30, '#f2efe8', 5);
  for (const x of [244, 276]) {
    for (const y of [383, 417]) circle(x, y, 3.6, graphite);
  }
  function link(start, angle, length, startR, endR) {
    ctx.save();
    ctx.translate(start[0], start[1]);
    ctx.rotate(angle);
    ctx.beginPath();
    ctx.arc(0, 0, startR, Math.PI / 2, 1.5 * Math.PI);
    ctx.arc(length, 0, endR, -Math.PI / 2, Math.PI / 2);
    ctx.closePath();
    fill(gradient(-endR, endR, '#bfbeb8', '#e9e6de', '#f8f6ee', '#edeae1', '#d3d2cc'), 8);
    ctx.lineWidth = .7;
    ctx.strokeStyle = '#b9b9b1';
    ctx.stroke();
    if (length === 260) rect(126, -13, .7, 26, 0, '#c7c5bd');
    ctx.restore();
  }
  const arms = [pose.left, pose.right];
  for (const arm of arms) {
    const [x, y] = arm.base;
    circle(x, y, 26.5, graphite, 4);
    circle(x, y, 24.5, '#5d6668');
    link(arm.base, arm.upper, 180, 21.5, 13);
    for (let i = 0; i < 3; i++) {
      const t = arm.upper + i * Math.PI * 2 / 3;
      circle(x + 13.5 * Math.cos(t), y + 13.5 * Math.sin(t), 3, graphite);
    }
  }
  for (const arm of arms) {
    link(pose.pen, arm.fore, 260, 19, 16);
    const [x, y] = arm.elbow;
    circle(x, y, 9, steel);
    circle(x, y, 7, '#5e686a');
    circle(x, y, 4.6, '#bec5c4');
    circle(x, y, 3.8, graphite);
    circle(x, y, 1.8, '#191e23');
  }
  ctx.translate(pose.pen[0], pose.pen[1]);
  ctx.rotate(pose.toolAngle);
  circle(0, 0, 11, steel);
  circle(0, 0, 8.6, graphite);
  circle(0, 0, 7.25, '#dc672d', 3);
  rect(27.4, 9, 45.2, 29, 2.7, gradient(9, 38, '#23282e', '#42484e'), 6);
  rect(41.5, 15.1, 22, 11, 1.4, '#555d60');
  rect(28, 4.5, 19, 5, 1, steel);
  const orange = gradient(-4, 4, '#bd491b', '#f98544', '#da5a20');
  rect(25.5, -4.5, 24, 9, .9, orange, 2);
  for (const x of [6, 25]) rect(x - 8, -3, 16, 6, .5, orange, 2);
  for (const y of [-8.8, 3.8]) rect(1.8, y, 27.4, 5, 1.1, '#454e52');
  rect(-.4, -.6, 48, 1.2, .6, '#a43318');
  ctx.restore();
}
