import type { JSX } from "@solidjs/web";
import { createContext, createMemo, createSignal, Show, useContext } from "solid-js";
import { type MessageKey, t } from "@/shared/i18n";
import {
  botInkColour,
  type EntityRefKind,
  isReadableEntityLabel,
  type ResolvedEntity,
} from "@/shared/lib/domain";
import Icon, { type IconName } from "@/shared/ui/Icon";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";

export type EntityRefResolution =
  { status: "resolved"; entity: ResolvedEntity } | { status: "loading" } | { status: "missing" };

/**
 * The minimal port the Markdown layer needs to render and open inline entity
 * references. App wires the real implementation; without a provider (tests,
 * standalone previews, and the public temporary Chat) every reference degrades
 * to safe plain text.
 */
export interface EntityRefResolver {
  /** Synchronous store lookup; an absent result queues a batch resolution. */
  lookup(id: string, kind?: EntityRefKind): EntityRefResolution;
  /**
   * Resolves one entity through the same L0/L1/L2 path and waits for the
   * current `entity_resolve` batch when it is not cached yet. Optional for
   * lightweight test providers; the real store always implements it.
   */
  resolve?(id: string, kind: EntityRefKind): Promise<ResolvedEntity | null>;
  /** Opens a resolved entity through the existing shell controllers. */
  open(entity: ResolvedEntity): void;
  /** Optional avatar slot so shared Markdown never imports the entities layer. */
  renderAvatar?(entity: ResolvedEntity): JSX.Element | null;
}

const EntityRefContext = createContext<EntityRefResolver | null>(null);

export function EntityRefProvider(props: { value: EntityRefResolver; children: JSX.Element }) {
  return <EntityRefContext value={props.value}>{props.children}</EntityRefContext>;
}

export function useEntityRefResolver(): EntityRefResolver | null {
  return useContext(EntityRefContext);
}

const KIND_LABEL_KEYS: Record<EntityRefKind, MessageKey> = {
  thread: "chat.entityRef.kind.thread",
  task: "chat.entityRef.kind.task",
  group: "chat.entityRef.kind.group",
  board: "chat.entityRef.kind.board",
  page: "chat.entityRef.kind.page",
  file: "chat.entityRef.kind.file",
  bot: "chat.entityRef.kind.bot",
};

const TOOLTIP_FALLBACK_KEYS: Record<"thread" | "task" | "page" | "file", MessageKey> = {
  thread: "chat.entityRef.tooltip.thread",
  task: "chat.entityRef.tooltip.task",
  page: "chat.entityRef.tooltip.page",
  file: "chat.entityRef.tooltip.file",
};

const SAFE_RASTER_MEDIA_TYPES = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);

function kindLabel(kind: EntityRefKind): string {
  return t(KIND_LABEL_KEYS[kind]);
}

// An author's link label is readable only when it is non-empty and not a UUID,
// the target id, or a `neha:` URI; otherwise the localized kind word stands in.
function readableLabel(value: string | undefined, id?: string): string | null {
  return isReadableEntityLabel(value, id) ? (value?.trim() ?? null) : null;
}

function defaultLabel(kind: EntityRefKind, fallbackLabel: string | undefined, id: string): string {
  return readableLabel(fallbackLabel, id) ?? kindLabel(kind);
}

function resolvedLabel(entity: ResolvedEntity, fallbackLabel: string | undefined): string {
  const title = entity.title.trim();
  if (title !== "") return title;
  return readableLabel(fallbackLabel, entity.id) ?? kindLabel(entity.kind);
}

function unavailableLabel(id: string, fallbackLabel: string | undefined): string {
  return readableLabel(fallbackLabel, id) ?? t("chat.entityRef.unavailable");
}

function tooltipLine(entity: ResolvedEntity, label: string): string {
  let line: string;
  if (entity.kind === "bot") {
    line = t("chat.entityRef.tooltip.bot");
  } else if (entity.kind === "group") {
    line = t("chat.entityRef.tooltip.group");
  } else if (entity.kind === "board") {
    line = t("chat.entityRef.tooltip.board");
  } else {
    const subtitle = entity.subtitle?.trim() ?? "";
    line =
      subtitle !== "" && subtitle !== label
        ? `${kindLabel(entity.kind)} · ${subtitle}`
        : t(TOOLTIP_FALLBACK_KEYS[entity.kind]);
  }
  return entity.archived === true ? `${line} · ${t("chat.entityRef.archived")}` : line;
}

function isSafeRasterMedia(mediaType: string | null | undefined): boolean {
  const normalized = mediaType?.split(";")[0]?.trim().toLowerCase();
  return normalized !== undefined && SAFE_RASTER_MEDIA_TYPES.has(normalized);
}

function iconFor(entity: ResolvedEntity): IconName {
  switch (entity.kind) {
    case "task":
      return "tasks";
    case "board":
      return "kanban";
    case "page":
      return "presentation";
    case "file":
      return isSafeRasterMedia(entity.media_type) ? "image" : "file";
    default:
      return "file";
  }
}

function RefPlainLabel(props: {
  kind: EntityRefKind;
  id: string;
  fallbackLabel?: string;
}): JSX.Element {
  return <>{defaultLabel(props.kind, props.fallbackLabel, props.id)}</>;
}

function RefPendingLabel(props: {
  kind: EntityRefKind;
  id: string;
  fallbackLabel?: string;
}): JSX.Element {
  return (
    <span class="md-ref md-ref--pending">
      {defaultLabel(props.kind, props.fallbackLabel, props.id)}
    </span>
  );
}

function RefUnavailableLabel(props: { id: string; fallbackLabel?: string }): JSX.Element {
  return (
    <span class="md-ref md-ref--unavailable">
      {unavailableLabel(props.id, props.fallbackLabel)}
    </span>
  );
}

/** An explicit `[label](neha:<kind>/<id>)` reference. */
export function EntityRefLink(props: {
  kind: EntityRefKind;
  id: string;
  fallbackLabel?: string;
}): JSX.Element {
  const resolver = useEntityRefResolver();
  return (
    <Show
      when={resolver !== null}
      fallback={
        <RefPlainLabel kind={props.kind} id={props.id} fallbackLabel={props.fallbackLabel} />
      }
    >
      <EntityRefLinkWithResolver
        resolver={resolver as EntityRefResolver}
        kind={props.kind}
        id={props.id}
        fallbackLabel={props.fallbackLabel}
      />
    </Show>
  );
}

function EntityRefLinkWithResolver(props: {
  resolver: EntityRefResolver;
  kind: EntityRefKind;
  id: string;
  fallbackLabel?: string;
}): JSX.Element {
  const resolution = createMemo(() => props.resolver.lookup(props.id, props.kind));
  const entity = () => {
    const current = resolution();
    return current.status === "resolved" ? current.entity : null;
  };
  return (
    <>
      <Show when={entity()}>
        {(current) => (
          <ResolvedEntityRef
            resolver={props.resolver}
            entity={current()}
            fallbackLabel={props.fallbackLabel}
          />
        )}
      </Show>
      <Show when={resolution().status === "loading"}>
        <RefPendingLabel kind={props.kind} id={props.id} fallbackLabel={props.fallbackLabel} />
      </Show>
      <Show when={resolution().status === "missing"}>
        <RefUnavailableLabel id={props.id} fallbackLabel={props.fallbackLabel} />
      </Show>
    </>
  );
}

/**
 * A bare UUIDv7 segment inside plain prose. Only a positively resolved entity
 * upgrades to a reference; loading, missing, or no provider leave the original
 * id text character-for-character.
 */
export function BareEntityRef(props: { id: string }): JSX.Element {
  const resolver = useEntityRefResolver();
  return (
    <Show when={resolver !== null} fallback={props.id}>
      <BareEntityRefWithResolver id={props.id} resolver={resolver as EntityRefResolver} />
    </Show>
  );
}

function BareEntityRefWithResolver(props: {
  id: string;
  resolver: EntityRefResolver;
}): JSX.Element {
  const entity = createMemo(() => {
    const resolution = props.resolver.lookup(props.id);
    return resolution.status === "resolved" ? resolution.entity : null;
  });
  return (
    <Show when={entity()} fallback={props.id}>
      {(current) => <ResolvedEntityRef resolver={props.resolver} entity={current()} />}
    </Show>
  );
}

function ResolvedEntityRef(props: {
  resolver: EntityRefResolver;
  entity: ResolvedEntity;
  fallbackLabel?: string;
}): JSX.Element {
  const label = () => resolvedLabel(props.entity, props.fallbackLabel);
  const unavailable = () => props.entity.navigable === false;
  const [button, setButton] = createSignal<HTMLButtonElement>();
  const inkColour = () =>
    botInkColour(props.entity.bot_picture, props.entity.title.trim() || label());
  const className = () => {
    const parts = ["md-ref"];
    if (props.entity.kind === "group" || props.entity.kind === "thread")
      parts.push("md-ref--topic");
    if (props.entity.kind === "bot") {
      parts.push("md-ref--bot", `md-ref--bot-${inkColour()}`);
    }
    return parts.join(" ");
  };
  const tip = useTooltip({
    content: () => (unavailable() ? undefined : tooltipLine(props.entity, label())),
    anchor: button,
    describe: () => true,
    keyboardFocusOnly: true,
  });
  const content = (): JSX.Element => {
    const entity = props.entity;
    const text = label();
    if (entity.kind === "group" || entity.kind === "thread") {
      return (
        <>
          <span class="md-ref__hash" aria-hidden="true">
            #
          </span>
          {text}
        </>
      );
    }
    if (entity.kind === "bot") {
      const avatar = props.resolver.renderAvatar?.(entity) ?? null;
      return (
        <>
          <Show when={avatar}>{(rendered) => <span class="md-ref__bav">{rendered()}</span>}</Show>
          {text}
        </>
      );
    }
    if (
      entity.kind === "task" ||
      entity.kind === "board" ||
      entity.kind === "page" ||
      entity.kind === "file"
    ) {
      return (
        <>
          <Icon name={iconFor(entity)} size="xs" class="md-ref__icon" />
          {text}
        </>
      );
    }
    return <>{text}</>;
  };
  return (
    <>
      <Show
        when={unavailable()}
        fallback={
          <button
            ref={setButton}
            type="button"
            class={className()}
            onMouseEnter={tip.onMouseEnter}
            onMouseLeave={tip.onMouseLeave}
            onPointerDown={(event) => {
              event.stopPropagation();
              tip.onPointerDown();
            }}
            onFocus={tip.onFocusIn}
            onBlur={tip.onFocusOut}
            onClick={(event) => {
              event.preventDefault();
              event.stopPropagation();
              event.currentTarget.focus({ preventScroll: true });
              try {
                props.resolver.open(props.entity);
              } catch {
                // A failed open stays quiet; the reference itself stays readable.
              }
            }}
          >
            {content()}
          </button>
        }
      >
        <span class="md-ref md-ref--unavailable">{label()}</span>
      </Show>
      <Show when={!unavailable()}>
        <TooltipPopover
          anchor={button()}
          open={tip.open()}
          tooltipId={tip.tooltipId}
          content={tooltipLine(props.entity, label())}
          onClose={tip.hide}
        />
      </Show>
    </>
  );
}
