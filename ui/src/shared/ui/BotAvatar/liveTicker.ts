// One animation clock for every live avatar. A roster with many Bots should not
// create one requestAnimationFrame loop per avatar; the shared ticker stops
// itself when the last subscriber leaves.
type Tick = (now: number) => void;

const subscribers = new Set<Tick>();
let frame = 0;

function run(now: number): void {
  frame = 0;
  for (const tick of [...subscribers]) tick(now);
  if (subscribers.size > 0) frame = requestAnimationFrame(run);
}

export function subscribe(tick: Tick): () => void {
  if (typeof requestAnimationFrame !== "function") return () => undefined;
  subscribers.add(tick);
  if (frame === 0) frame = requestAnimationFrame(run);
  return () => {
    subscribers.delete(tick);
    if (subscribers.size === 0 && frame !== 0) {
      cancelAnimationFrame(frame);
      frame = 0;
    }
  };
}
