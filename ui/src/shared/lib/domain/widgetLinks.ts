import { createSignal } from "solid-js";
import type { EntityRefKind, ResolvedEntity } from "@/shared/api";
import type { EntityLinkTarget } from "./entityLink";
import { classifyWidgetLink } from "./widgetLink";

type WidgetLookupResolution =
  { status: "resolved"; entity: ResolvedEntity } | { status: "loading" } | { status: "missing" };

/** The narrow port the widget/page link host needs from the entity resolver. */
export interface WidgetLinkResolver {
  resolve?(id: string, kind: EntityRefKind): Promise<ResolvedEntity | null>;
  lookup?(id: string, kind?: EntityRefKind): WidgetLookupResolution;
  open(entity: ResolvedEntity): void;
}

export type WidgetLinkPending =
  { kind: "external"; url: string } | { kind: "entity"; raw: string; target: EntityLinkTarget };

export interface WidgetLinkControllerOptions {
  resolver: () => WidgetLinkResolver | null;
  /** Runs after a successful resolve and right before the entity opens. */
  beforeOpen?: (entity: ResolvedEntity) => void | Promise<void>;
  /** Override for tests; defaults to the browser's transient activation. */
  hasUserActivation?: () => boolean;
}

export interface WidgetLinkController {
  pending(): WidgetLinkPending | null;
  unavailable(): boolean;
  handleLink(raw: unknown): void;
  confirmEntity(): void;
  dismiss(): void;
  reset(): void;
  dispose(): void;
}

export function defaultHasUserActivation(): boolean {
  if (typeof navigator === "undefined") return false;
  const activation = (navigator as Navigator & { userActivation?: { isActive?: boolean } })
    .userActivation;
  return activation?.isActive === true;
}

export function createWidgetLinkController(
  options: WidgetLinkControllerOptions,
): WidgetLinkController {
  const [pending, setPending] = createSignal<WidgetLinkPending | null>(null);
  const [unavailable, setUnavailable] = createSignal(false);
  const hasActivation = options.hasUserActivation ?? defaultHasUserActivation;
  let sequence = 0;
  let disposed = false;

  async function runEntity(target: EntityLinkTarget, seq: number): Promise<void> {
    setUnavailable(false);
    setPending(null);
    const resolver = options.resolver();
    let entity: ResolvedEntity | null = null;
    if (resolver !== null) {
      if (resolver.resolve !== undefined) {
        try {
          entity = await resolver.resolve(target.id, target.kind);
        } catch {
          entity = null;
        }
      } else if (resolver.lookup !== undefined) {
        const resolution = resolver.lookup(target.id, target.kind);
        entity = resolution.status === "resolved" ? resolution.entity : null;
      }
    }
    if (disposed || seq !== sequence) return;
    if (resolver === null || entity === null || entity.navigable === false) {
      setUnavailable(true);
      return;
    }
    try {
      await options.beforeOpen?.(entity);
    } catch {
      if (!disposed) setUnavailable(true);
      return;
    }
    if (seq !== sequence) return;
    try {
      resolver.open(entity);
    } catch {
      if (!disposed) setUnavailable(true);
    }
  }

  function handleLink(raw: unknown): void {
    if (disposed) return;
    const classified = classifyWidgetLink(raw);
    if (classified.kind === "ignored") return;
    const seq = ++sequence;
    setUnavailable(false);
    if (classified.kind === "external") {
      setPending({ kind: "external", url: classified.url });
      return;
    }
    if (!hasActivation()) {
      setPending({ kind: "entity", raw: classified.raw, target: classified.target });
      return;
    }
    void runEntity(classified.target, seq);
  }

  function confirmEntity(): void {
    if (disposed) return;
    const current = pending();
    if (current === null || current.kind !== "entity") return;
    const seq = ++sequence;
    void runEntity(current.target, seq);
  }

  function dismiss(): void {
    setPending(null);
  }

  function reset(): void {
    sequence += 1;
    setPending(null);
    setUnavailable(false);
  }

  function dispose(): void {
    disposed = true;
  }

  return {
    pending,
    unavailable,
    handleLink,
    confirmEntity,
    dismiss,
    reset,
    dispose,
  };
}
