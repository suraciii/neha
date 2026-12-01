// The official live renderer's 3D body geometry. The minified geometry asset
// is loaded lazily from /geometry and only powers the front preview; it is the
// same body mesh the desktop projects, not a hand-drawn variant. When it is
// unavailable the preview keeps the exact still body.
export interface BodyRotation {
  yaw: number;
  pitch: number;
  roll: number;
}

interface GeometryModule {
  Qk(name: string): unknown;
  KA(config: unknown, rotation: BodyRotation, size: number): unknown;
  qI(geometry: unknown): string[];
}

const BODY_NAME: Record<string, string> = {
  blob: "sphere",
  flower: "starFlower",
  heart: "heartChubby",
  star: "star6",
};

// These bodies are special-cased in the desktop renderer with painted stems or
// a different projection; keep the exact still for them until that path lands.
const FALLBACK = new Set(["sphere", "pumpkin", "turkey"]);

let modulePromise: Promise<GeometryModule | null> | null = null;
let loadedModule: GeometryModule | null = null;
const CACHE = new Map<string, string>();

function isTest(): boolean {
  try {
    return import.meta.env.MODE === "test";
  } catch {
    return false;
  }
}

export function bodyName(shape: string): string {
  return BODY_NAME[shape] ?? shape;
}

export function loadGeometry(): Promise<GeometryModule | null> {
  if (modulePromise != null) return modulePromise;
  modulePromise = (async () => {
    if (isTest()) return null;
    try {
      const url = new URL(
        `${import.meta.env.BASE_URL}geometry/grok-geometry.js`,
        window.location.href,
      ).href;
      const loaded = (await import(/* @vite-ignore */ url)) as Partial<GeometryModule>;
      if (
        typeof loaded.Qk !== "function" ||
        typeof loaded.KA !== "function" ||
        typeof loaded.qI !== "function"
      ) {
        return null;
      }
      loadedModule = loaded as GeometryModule;
      return loadedModule;
    } catch {
      modulePromise = null;
      return null;
    }
  })();
  return modulePromise;
}

export function geometryPaths(shape: string, rotation: BodyRotation, size = 128): string[] | null {
  if (loadedModule == null) return null;
  const body = bodyName(shape);
  if (FALLBACK.has(body)) return null;
  const key = `${body}:${rotation.yaw.toFixed(1)}:${rotation.pitch.toFixed(1)}:${rotation.roll.toFixed(1)}:${size}`;
  const cached = CACHE.get(key);
  if (cached != null) return [cached];
  try {
    const config = loadedModule.Qk(body);
    if (config == null) return null;
    const paths = loadedModule.qI(loadedModule.KA(config, rotation, size));
    const path = paths[0];
    if (path == null) return null;
    if (CACHE.size > 512) CACHE.clear();
    CACHE.set(key, path);
    return [path];
  } catch {
    return null;
  }
}
