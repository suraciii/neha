// The shared modal stack: every DialogShell registers its open layer here so
// surfaces behind it can react to whether the main stream is really
// interactive. Nested dialogs keep the depth above zero until the last layer
// unmounts, and an unmount always releases its own layer.
import { createEffect, createSignal, onCleanup } from "solid-js";

const [depth, setDepth] = createSignal(0, { ownedWrite: true });

export function modalStackDepth(): number {
  return depth();
}

export function isModalOpen(): boolean {
  return depth() > 0;
}

export function registerModalLayer(): () => void {
  setDepth((current) => current + 1);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    setDepth((current) => Math.max(0, current - 1));
  };
}

// Registers one covering layer while `active` holds, releasing it when the
// condition turns false or the owning component unmounts. Mode changes that
// swap one covering surface for another therefore keep exactly one layer.
export function useModalLayer(active: () => boolean): void {
  let release: (() => void) | null = null;
  const releaseCurrent = (): void => {
    if (release === null) return;
    const current = release;
    release = null;
    current();
  };
  createEffect(
    () => active(),
    (isActive) => {
      releaseCurrent();
      if (isActive) release = registerModalLayer();
    },
  );
  onCleanup(releaseCurrent);
}
