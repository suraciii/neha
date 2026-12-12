import { DICE_POSES } from "@/shared/ui/BotAvatar";

type Point = [number, number];
type Vector = [number, number, number];
type Rotation = (v: Vector) => Vector;

const DEG = Math.PI / 180;
const CAMERA = 6.45;

const clamp = (t: number) => Math.max(0, Math.min(1, t));
const mix = (a: number, b: number, t: number) => a + (b - a) * t;

function smooth(t: number) {
  const x = clamp(t);
  return x * x * (3 - 2 * x);
}

function unit([x, y, z]: Vector): Vector {
  const length = Math.hypot(x, y, z);
  return [x / length, y / length, z / length];
}

function rotate([a, b, c]: Vector, angle: number): Rotation {
  const cos = Math.cos(angle);
  const sin = Math.sin(angle);
  const d = 1 - cos;
  return ([x, y, z]) => [
    (cos + a * a * d) * x + (a * b * d - c * sin) * y + (a * c * d + b * sin) * z,
    (b * a * d + c * sin) * x + (cos + b * b * d) * y + (b * c * d - a * sin) * z,
    (c * a * d - b * sin) * x + (c * b * d + a * sin) * y + (cos + c * c * d) * z,
  ];
}

function pose(value: number) {
  const pose = DICE_POSES[value - 1];
  if (!pose) throw new RangeError("Expected a die value from 1 to 20");
  const [x, y, roll] = pose.gaze;
  // The four views center a face, edge, vertex or inverted face, respectively.
  const view = (value - 1) % 4;
  return {
    pitch: view === 1 ? 20.905 : view === 2 ? -37.377 : 0,
    yaw: pose.tilt + (view === 1 ? 90 : view === 3 ? 60 : 0),
    x: x - 128,
    y: y - 128,
    tilt: roll + pose.tilt,
  };
}

// Two staggered triangles and their antipodes form a unit icosahedron.
function project(orient: Rotation) {
  const z = Math.sqrt((5 + 2 * Math.sqrt(5)) / 15);
  const vertices: { position: Vector; point: Point }[] = [];
  for (const [height, start] of [
    [z, -90],
    [z * (Math.sqrt(5) - 2), -30],
  ] as const) {
    const radius = Math.sqrt(1 - height * height);
    for (let i = 0; i < 3; i++) {
      const angle = (start + 120 * i) * DEG;
      const [x, y, depth] = orient([radius * Math.cos(angle), radius * Math.sin(angle), height]);
      for (const sign of [1, -1]) {
        const scale = (sign * 124) / (1 - (sign * depth) / CAMERA);
        vertices.push({
          position: [sign * x, sign * y, sign * depth],
          point: [x * scale, y * scale],
        });
      }
    }
  }
  return vertices;
}

// Clip only the silhouette, so the seams between facets stay sharp.
function roundedHull(points: Point[]) {
  function half(points: Point[]) {
    const chain: Point[] = [];
    for (const p of points) {
      const [x, y] = p;
      while (chain.length >= 2) {
        const a = chain.at(-2);
        const b = chain.at(-1);
        if (!a || !b || (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0]) > 1e-5) break;
        chain.pop();
      }
      chain.push(p);
    }
    chain.pop();
    return chain;
  }
  points.sort(([x, y], [u, v]) => x - u || y - v);
  const hull = half(points).concat(half(points.reverse()));
  const path = new Path2D();
  const first = hull[0];
  const last = hull.at(-1);
  if (!first || !last) return path;
  path.moveTo((first[0] + last[0]) / 2, (first[1] + last[1]) / 2);
  for (const [i, [x, y]] of hull.entries()) {
    const [u, v] = hull[i + 1] ?? first;
    path.arcTo(x, y, (x + u) / 2, (y + v) / 2, 34);
  }
  path.closePath();
  return path;
}

function shade(amount: number) {
  const [r, g, b] = amount > 0 ? ([237, 223, 255] as const) : ([52, 12, 164] as const);
  const t = clamp(Math.abs(amount));
  return `rgb(${Math.round(mix(136, r, t))},${Math.round(mix(79, g, t))},${Math.round(mix(245, b, t))})`;
}

function paintFace(ctx: CanvasRenderingContext2D, a: Point, b: Point, c: Point, [x, y, z]: Vector) {
  const glint = 0.19 * clamp(-0.35 * x - 0.55 * y + 0.76 * z) ** 10;
  const light = -0.28 * x - 0.48 * y + 0.07 * z + glint - 0.1 * (1 - z);
  const tint = ctx.createLinearGradient(-60, -120, 45, 120);
  tint.addColorStop(0, shade(light + 0.17));
  tint.addColorStop(1, shade(light - 0.18));
  const plane = new Path2D();
  plane.moveTo(...a);
  plane.lineTo(...b);
  plane.lineTo(...c);
  plane.closePath();
  ctx.fillStyle = tint;
  ctx.strokeStyle = tint;
  ctx.lineWidth = 1.08;
  ctx.stroke(plane);
  ctx.fill(plane);
  ctx.lineWidth = 0.85;
  ctx.strokeStyle = "rgba(255,255,255,.11)";
  ctx.stroke(plane);
}

function paintBody(ctx: CanvasRenderingContext2D, vertices: ReturnType<typeof project>) {
  const outline = roundedHull(vertices.map(({ point }) => point));
  ctx.lineJoin = "round";
  ctx.clip(outline);
  ctx.fillStyle = "#8750f6";
  ctx.fillRect(-135, -135, 270, 270);

  // Distinct vertices are neighbors exactly when their dot product is positive.
  const dot = (a: Vector, b: Vector) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
  for (const [i, a] of vertices.entries()) {
    for (const [j, b] of vertices.entries()) {
      if (j <= i || dot(a.position, b.position) < 0) continue;
      for (const [k, c] of vertices.entries()) {
        const u = a.position,
          v = b.position,
          w = c.position;
        if (k <= j || dot(u, w) < 0 || dot(v, w) < 0) continue;
        const normal = unit([u[0] + v[0] + w[0], u[1] + v[1] + w[1], u[2] + v[2] + w[2]]);
        if (normal[2] * CAMERA > dot(normal, u)) paintFace(ctx, a.point, b.point, c.point, normal);
      }
    }
  }
  const rim = ctx.createLinearGradient(-25, -120, 25, 120);
  rim.addColorStop(0, "rgba(255,255,255,.34)");
  rim.addColorStop(0.5, "rgba(255,255,255,.05)");
  rim.addColorStop(1, "rgba(62,20,145,.1)");
  ctx.strokeStyle = rim;
  ctx.lineWidth = 3.5;
  ctx.stroke(outline);
}

function paintShadow(ctx: CanvasRenderingContext2D, lift: number, squash: number) {
  const height = lift / 90;
  ctx.save();
  ctx.translate(0, 119);
  ctx.scale(1 + 0.4 * height + squash, 0.129 + 0.055 * height);
  const shadow = ctx.createRadialGradient(0, 0, 0, 0, 0, 94);
  shadow.addColorStop(0, `rgba(62,25,137,${0.21 * (1 - height)})`);
  shadow.addColorStop(0.55, `rgba(78,41,137,${0.09 * (1 - height)})`);
  shadow.addColorStop(1, "rgba(94,57,163,0)");
  ctx.fillStyle = shadow;
  ctx.fillRect(-94, -94, 188, 188);
  ctx.restore();
}

function paintEyes(
  ctx: CanvasRenderingContext2D,
  turn: Rotation,
  x: number,
  y: number,
  tilt: number,
  blink: number,
) {
  const [dx, dy, depth] = turn([0, 0, 1]);
  if (depth < 0.34) return;
  const [ax, ay] = turn([1, 0, 0]);
  const [bx, by] = turn([0, 1, 0]);
  ctx.globalAlpha = smooth((depth - 0.34) / 0.43);
  ctx.transform(ax, ay, bx, by, dx * 94, dy * 94);
  ctx.translate(x, y);
  ctx.rotate(tilt * DEG);
  const eyes = new Path2D();
  for (const center of [-25, 25]) eyes.roundRect(center - 13, -23 * blink, 26, 46 * blink, 13);
  ctx.fillStyle = "white";
  ctx.fill(eyes);
}

export function drawWelcomeDie(
  ctx: CanvasRenderingContext2D,
  from: number,
  to: number,
  progress: number,
  direction: number,
): void {
  // Use the exact resting pose at both ends, including after the last rebound.
  const t = progress === 1 ? 0 : progress;
  const a = pose(progress === 1 ? to : from);
  const b = pose(to);
  const blend = smooth((t - 0.055) / 0.727);
  const pitch = rotate([1, 0, 0], mix(a.pitch, b.pitch, blend) * DEG);
  const yaw = rotate([0, 0, 1], mix(a.yaw, b.yaw, blend) * DEG);
  const axis = unit([0.77 * direction, 0.58 + (to % 3) * 0.105, 0.25 * direction]);
  const turn = rotate(axis, 2 * Math.PI * blend);
  const vertices = project((v) => turn(yaw(pitch(v))));
  const bottom = Math.max(...vertices.map(({ point }) => point[1]));

  const landing = 0.7;
  const air = clamp((t - 0.105) / (landing - 0.105));
  const land = clamp((t - landing) / 0.195);
  const lift = 54 * 4 * air * (1 - air) + 8.5 * 4 * land * (1 - land);
  const prep = Math.sin(Math.PI * clamp(t / 0.132)) ** 2;
  const pulse = (at: number, width: number) => Math.exp(-(((t - at) / width) ** 2));
  const squash = 0.05 * prep + 0.075 * pulse(landing + 0.007, 0.038) + 0.016 * pulse(0.9, 0.033);
  const swing =
    -7 * prep +
    8 * Math.sin(Math.PI * land) +
    1.2 * Math.sin(2 * Math.PI * clamp((t - 0.89) / 0.11));

  const { width, height } = ctx.canvas;
  ctx.save();
  ctx.resetTransform();
  ctx.clearRect(0, 0, width, height);
  ctx.translate(width / 2, height / 2);
  ctx.scale(width / 384, height / 384);
  paintShadow(ctx, lift, squash);
  ctx.translate(direction * lift * 0.155, 117 - lift);
  ctx.scale(1 + squash * 0.56, 1 - squash);
  ctx.translate(0, -mix(bottom - 4, 117, lift / 54));
  ctx.rotate((direction * swing * DEG) / 2);
  paintBody(ctx, vertices);
  paintEyes(
    ctx,
    turn,
    mix(a.x, b.x, blend),
    mix(a.y, b.y, blend),
    mix(a.tilt, b.tilt, blend),
    1 - 0.86 * pulse(landing + 0.014, 0.034),
  );
  ctx.restore();
}
