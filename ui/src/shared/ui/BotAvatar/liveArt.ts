// The live preview animates the same exact official body the identity still
// uses. The still's right-high eye holes are replaced by the create page's
// centred pair, measured from the official renderer (11 x 24 with a 15 gap on
// a 113 body); the body path itself is untouched.
import { BOT_ART, type BotArtShape } from "./avatarArt";

export interface LivePainted {
  d: string;
  fill: string;
}

export interface LiveArt {
  body: string;
  stems: LivePainted[];
  center: { x: number; y: number };
  bodyWidth: number;
  bodyHeight: number;
  bounds: { x: number; y: number; width: number; height: number };
}

const CACHE = new Map<BotArtShape, LiveArt>();

function attributes(value: string): Record<string, string> {
  const result: Record<string, string> = {};
  for (const match of value.matchAll(/([a-zA-Z-]+)="([^"]*)"/g)) {
    if (match[1] !== undefined && match[2] !== undefined) result[match[1]] = match[2];
  }
  return result;
}

// Body paths may mix lines, curves, and arcs. Pairing every number would count
// arc radii and flags as coordinates; walk commands instead and keep the arc's
// endpoint, which is the only point a capsule body needs for its bounds.
function pathBounds(d: string): { x: number; y: number; width: number; height: number } {
  const tokens = d.match(/[a-zA-Z]|-?\d*\.?\d+(?:e[-+]?\d+)?/gi) ?? [];
  let index = 0;
  let command = "M";
  let x = 0;
  let y = 0;
  let startX = 0;
  let startY = 0;
  let hasStart = false;
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  const include = (px: number, py: number) => {
    minX = Math.min(minX, px);
    maxX = Math.max(maxX, px);
    minY = Math.min(minY, py);
    maxY = Math.max(maxY, py);
  };
  const number = () => {
    const value = Number(tokens[index]);
    index += 1;
    return Number.isFinite(value) ? value : 0;
  };
  while (index < tokens.length) {
    const token = tokens[index];
    if (token != null && /^[a-zA-Z]$/.test(token)) {
      command = token;
      index += 1;
      if (command === "Z" || command === "z") {
        x = startX;
        y = startY;
      }
      continue;
    }
    const relative = command === command.toLowerCase();
    const dx = relative ? x : 0;
    const dy = relative ? y : 0;
    switch (command.toUpperCase()) {
      case "M": {
        x = dx + number();
        y = dy + number();
        if (!hasStart) {
          startX = x;
          startY = y;
          hasStart = true;
        }
        include(x, y);
        command = relative ? "l" : "L";
        break;
      }
      case "L": {
        x = dx + number();
        y = dy + number();
        include(x, y);
        break;
      }
      case "H": {
        x = dx + number();
        include(x, y);
        break;
      }
      case "V": {
        y = dy + number();
        include(x, y);
        break;
      }
      case "C": {
        const x1 = dx + number();
        const y1 = dy + number();
        const x2 = dx + number();
        const y2 = dy + number();
        x = dx + number();
        y = dy + number();
        include(x1, y1);
        include(x2, y2);
        include(x, y);
        break;
      }
      case "S":
      case "Q": {
        const x1 = dx + number();
        const y1 = dy + number();
        x = dx + number();
        y = dy + number();
        include(x1, y1);
        include(x, y);
        break;
      }
      case "T": {
        x = dx + number();
        y = dy + number();
        include(x, y);
        break;
      }
      case "A": {
        number();
        number();
        number();
        number();
        number();
        x = dx + number();
        y = dy + number();
        include(x, y);
        break;
      }
      default:
        index += 1;
    }
  }
  if (!Number.isFinite(minX)) return { x: 0, y: 0, width: 1, height: 1 };
  return { x: minX, y: minY, width: maxX - minX, height: maxY - minY };
}

export function liveArt(shape: BotArtShape): LiveArt {
  const cached = CACHE.get(shape);
  if (cached != null) return cached;
  const raw = BOT_ART[shape];
  const group = raw.match(/<g id="grok-bot-still-body">([\s\S]*?)<\/g>/)?.[1];
  const root =
    group == null
      ? raw.match(/<svg[^>]*id="grok-bot-still"[^>]*>[\s\S]*?<path\b([^>]*)>/)?.[1]
      : undefined;
  const paths = Array.from((group ?? "").matchAll(/<path\b([^>]*)>/g)).map((match) =>
    attributes(match[1] ?? ""),
  );
  if (root != null) paths.unshift(attributes(root));
  const first = paths[0]?.d ?? "";
  const body = shape === "blob" ? (first.split("Z")[0] ?? first) : first;
  const outside = raw.split("</defs>")[1] ?? "";
  const painted = Array.from(outside.matchAll(/<path\b([^>]*)>/g))
    .map((match) => attributes(match[1] ?? ""))
    .flatMap((path) => {
      if (path.d == null || path.fill == null || path.d === body) return [];
      return [{ d: path.d, fill: path.fill }];
    });
  const stems = [
    ...paths.slice(1).flatMap((path) => {
      if (path.d == null || path.fill == null) return [];
      return [{ d: path.d, fill: path.fill }];
    }),
    ...painted,
  ];
  const bounds = pathBounds(body);
  const art = {
    body,
    stems,
    center: { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height / 2 },
    bodyWidth: bounds.width,
    bodyHeight: bounds.height,
    bounds,
  };
  CACHE.set(shape, art);
  return art;
}
