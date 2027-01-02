import type { JSX } from "@solidjs/web";
import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  Match,
  Show,
  Switch,
} from "solid-js";
import {
  createDiagramLightbox,
  FileLightbox,
  type FileLightboxImage,
  fileThumbUrl,
} from "@/entities/file";
import type { Card, FileSummary, ViewCardAction, ViewCardNode, ViewCardTab } from "@/shared/api";
import { t } from "@/shared/i18n";
import { createCopyFeedback } from "@/shared/lib/interaction";
import { sameJson } from "@/shared/lib/primitives";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import Markdown, { type MarkdownDiagram } from "@/shared/ui/Markdown";
import Meter from "@/shared/ui/Meter";
import TabBar, { Tab, TabPanel } from "@/shared/ui/TabBar";
import { viewCardReference } from "./viewCardReference";
import "./ViewCard.css";

type ViewCardImageNode = Extract<ViewCardNode, { kind: "image" }>;
type ViewCardMetricNode = Extract<ViewCardNode, { kind: "metric" }>;
type ViewCardDetailNode = Extract<ViewCardNode, { kind: "detail" }>;

type MetricLayout = "tiles" | "rows" | "stack";

interface MetricGroupLayout {
  wide: { layout: MetricLayout; columns: number };
  narrow: { layout: MetricLayout; columns: number };
  hasNotes: boolean;
}

type BodyBlock =
  | { kind: "node"; node: ViewCardNode; footnote: boolean; title: string }
  | { kind: "metrics"; nodes: readonly ViewCardMetricNode[] }
  | { kind: "details"; nodes: readonly ViewCardDetailNode[] };

export interface ViewCardProps {
  card: Card;
  /**
   * Appends or fills a `prompt` action's visible text into the conversation
   * composer. Omitted on read-only Conversations, archived Boards, model-blocked
   * Chats, or inert composers, which hides `prompt` actions while keeping `copy`.
   */
  onPrompt?: (text: string) => void;
  /**
   * File metadata for the card's images. Their real names, extensions included,
   * travel to the lightbox so desktop open/save keeps an extension.
   */
  files?: Record<string, FileSummary>;
}

function formatMeterNumber(value: number): string {
  if (Number.isInteger(value)) return String(value);
  return String(Number(value.toFixed(2)));
}

function collectImageNodes(nodes: readonly ViewCardNode[], out: ViewCardImageNode[]): void {
  for (const node of nodes) {
    switch (node.kind) {
      case "image":
        out.push(node);
        break;
      case "row":
        collectImageNodes(node.items, out);
        break;
      case "tabs":
        for (const tab of node.items) collectImageNodes(tab.body, out);
        break;
      case "fold":
        collectImageNodes(node.body, out);
        break;
      default:
        break;
    }
  }
}

// The name a reader sees for a picture: the File's real name (extension
// included), then the caption or alt the Card carries, then the quiet fallback.
function cardImageName(
  node: ViewCardImageNode,
  files: Record<string, FileSummary> | undefined,
): string {
  return files?.[node.file_id]?.name ?? node.caption ?? node.alt ?? t("chat.card.image");
}

interface CardRenderContext {
  images: () => readonly ViewCardImageNode[];
  failedImages: () => ReadonlySet<string>;
  files: () => Record<string, FileSummary> | undefined;
  openImage: (node: ViewCardImageNode, trigger: HTMLButtonElement) => void;
  failImage: (fileId: string) => void;
  expandDiagram: (diagram: MarkdownDiagram) => void;
}

// One declarative presentational Card rendered directly from Neha's closed
// catalog of paper-ink primitives: zero eval, zero iframe, no raw HTML, remote
// images, or unsafe URL schemes.
export default function ViewCard(props: ViewCardProps) {
  const titleId = createUniqueId();
  const diagramLightbox = createDiagramLightbox();
  const parsed = createMemo(() => viewCardReference(props.card), {
    equals: sameJson,
  });
  const bodyBlocks = createMemo(() => {
    const view = parsed();
    return view ? layoutBodyBlocks(view.body, view.title) : [];
  });
  const imageNodes = createMemo<ViewCardImageNode[]>(() => {
    const view = parsed();
    if (!view) return [];
    const found: ViewCardImageNode[] = [];
    collectImageNodes(view.body, found);
    return found;
  });
  const [failedImages, setFailedImages] = createSignal<ReadonlySet<string>>(new Set());
  const [lightbox, setLightbox] = createSignal<{
    index: number;
    trigger: HTMLButtonElement;
  } | null>(null);
  const availableImages = createMemo<ViewCardImageNode[]>(() => {
    const failed = failedImages();
    return imageNodes().filter((node) => !failed.has(node.file_id));
  });
  const imageIndexes = createMemo(() => {
    const indexes = new Map<ViewCardImageNode, number>();
    availableImages().forEach((node, index) => {
      indexes.set(node, index);
    });
    return indexes;
  });
  // One gallery for every live picture on the Card, in reading order. Broken
  // images drop out so counts, aria-labels, and Lightbox arrows never step onto
  // an unavailable frame.
  const lightboxImages = createMemo<FileLightboxImage[]>(() =>
    availableImages().map((node) => ({
      id: node.file_id,
      name: cardImageName(node, props.files),
      caption: node.caption ?? undefined,
    })),
  );

  // Reset image failure/lightbox state whenever the Card payload changes so a
  // reused ViewCard instance never carries stale failures from an earlier Card.
  createEffect(parsed, () => {
    setFailedImages((current) => (current.size === 0 ? current : new Set<string>()));
    setLightbox(null);
  });

  function openImage(node: ViewCardImageNode, trigger: HTMLButtonElement) {
    const index = imageIndexes().get(node);
    if (index === undefined) return;
    setLightbox({ index, trigger });
  }

  function failImage(fileId: string) {
    setFailedImages((current) => {
      if (current.has(fileId)) return current;
      const next = new Set(current);
      next.add(fileId);
      return next;
    });
  }

  return (
    <>
      <Show when={parsed()} fallback={<CardPlaceholder kind={props.card.kind} />}>
        {(view) => {
          const context: CardRenderContext = {
            images: availableImages,
            failedImages,
            files: () => props.files,
            openImage,
            failImage,
            expandDiagram: diagramLightbox.open,
          };
          const visibleActions = () =>
            (view().actions ?? []).filter(
              (action) => action.kind !== "prompt" || props.onPrompt !== undefined,
            );
          return (
            <section
              class="view-card"
              data-view-card=""
              data-detail-list={isCompactDetailList(view().body) ? "" : undefined}
              aria-labelledby={titleId}
            >
              <header class="view-card__head">
                <h3 class="view-card__title" id={titleId}>
                  {view().title}
                </h3>
                <Show when={view().subtitle}>
                  {(subtitle) => <p class="view-card__subtitle">{subtitle()}</p>}
                </Show>
              </header>

              <div class="view-card__body">
                <For each={bodyBlocks()}>{(block) => renderBodyBlock(block, context)}</For>
              </div>

              <Show when={visibleActions().length > 0}>
                <footer class="view-card__actions">
                  <For each={visibleActions()}>
                    {(action) => <CardActionControl action={action} onPrompt={props.onPrompt} />}
                  </For>
                </footer>
              </Show>
            </section>
          );
        }}
      </Show>
      <Show when={lightboxImages().length > 0 ? lightbox() : null} keyed>
        {(current) => (
          <FileLightbox
            images={lightboxImages()}
            index={Math.min(current.index, lightboxImages().length - 1)}
            restoreFocus={() => current.trigger}
            onClose={() => setLightbox(null)}
          />
        )}
      </Show>
      {diagramLightbox.host()}
    </>
  );
}

function renderNodes(
  nodes: readonly ViewCardNode[],
  cardTitle: string,
  context: CardRenderContext,
): JSX.Element {
  return <For each={nodes}>{(node) => renderNode(node, cardTitle, context)}</For>;
}

// Scan the top-level body once: only maximal runs of 2–4 metrics become a
// metrics group, and consecutive details share one surface-less grid. Explicit
// row, tabs, and fold bodies keep using renderNodes recursively so their inner
// metrics are never regrouped or resized by this top-level pass.
function layoutBodyBlocks(nodes: readonly ViewCardNode[], title: string): BodyBlock[] {
  const blocks: BodyBlock[] = [];
  let index = 0;
  while (index < nodes.length) {
    const node = nodes[index];
    if (!node) break;
    if (node.kind === "metric") {
      let end = index + 1;
      while (end < nodes.length && nodes[end]?.kind === "metric") end += 1;
      const run = nodes.slice(index, end) as ViewCardMetricNode[];
      if (run.length >= 2 && run.length <= 4) {
        blocks.push({ kind: "metrics", nodes: run });
      } else {
        for (const item of run) {
          blocks.push({ kind: "node", node: item, footnote: false, title });
        }
      }
      index = end;
      continue;
    }
    if (node.kind === "detail") {
      let end = index + 1;
      while (end < nodes.length && nodes[end]?.kind === "detail") end += 1;
      blocks.push({ kind: "details", nodes: nodes.slice(index, end) as ViewCardDetailNode[] });
      index = end;
      continue;
    }
    blocks.push({
      kind: "node",
      node,
      footnote:
        index > 0 && index === nodes.length - 1 && node.kind === "text" && node.muted === true,
      title,
    });
    index += 1;
  }
  return blocks;
}

function renderBodyBlock(block: BodyBlock, context: CardRenderContext): JSX.Element {
  if (block.kind === "metrics") return <CardMetricGroup nodes={block.nodes} />;
  if (block.kind === "details") {
    return (
      <div class="view-card__details">
        <For each={block.nodes}>{(node) => <CardDetailRow node={node} />}</For>
      </div>
    );
  }
  return renderNode(block.node, block.title, context, block.footnote);
}

function renderNode(
  node: ViewCardNode,
  cardTitle: string,
  context: CardRenderContext,
  footnote = false,
): JSX.Element {
  switch (node.kind) {
    case "divider":
      return <hr class="view-card__divider" />;
    case "row": {
      const badgesOnly = node.items.every((item) => item.kind === "badge");
      return (
        <div
          class={badgesOnly ? "view-card__row view-card__row--badges" : "view-card__row"}
          data-count={String(node.items.length)}
        >
          {renderNodes(node.items, cardTitle, context)}
        </div>
      );
    }
    case "text":
      return (
        <div
          class={[
            "view-card__text",
            node.muted ? "view-card__text--muted" : "",
            footnote ? "view-card__footnote" : "",
          ]
            .filter(Boolean)
            .join(" ")}
        >
          <Markdown text={node.text} headingBase={4} onExpandDiagram={context.expandDiagram} />
        </div>
      );
    case "metric":
      return <CardMetric node={node} />;
    case "detail":
      return <CardDetailRow node={node} />;
    case "image":
      return <CardImage node={node} context={context} />;
    case "badge":
      return (
        <Badge tone={node.tone ?? "neutral"} class="view-card__badge">
          <span class="view-card__badge-label">{node.label}</span>
        </Badge>
      );
    case "meter": {
      const reading =
        node.value_text ?? `${formatMeterNumber(node.value)} / ${formatMeterNumber(node.max)}`;
      return (
        <div class="view-card__meter">
          <div class="view-card__meter-head">
            <span class="view-card__meter-label">{node.label}</span>
            <span class="view-card__meter-value">{reading}</span>
          </div>
          <Meter
            label={node.label}
            value={node.value}
            max={node.max}
            tone={node.tone ?? undefined}
            valueText={reading}
          />
        </div>
      );
    }
    case "tabs":
      return <CardTabs label={cardTitle} items={node.items} context={context} />;
    case "fold":
      return (
        <Disclosure
          title={node.title}
          defaultOpen={node.default_open === true}
          class="view-card__fold"
        >
          <div class="view-card__fold-body">{renderNodes(node.body, cardTitle, context)}</div>
        </Disclosure>
      );
  }
}

function detailTextWeight(text: string): number {
  let weight = 0;
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    weight += code > 0x2e7f ? 2 : 1;
  }
  return weight;
}

const ISO_DATE = /\b\d{4}-\d\d-\d\d\b/g;

// A metric note keeps its exact characters; ISO dates are wrapped in an
// inline-block so a date breaks as one unit instead of splitting its digits.
function MetricNote(props: { note: string }) {
  const parts = () => {
    const out: JSX.Element[] = [];
    let last = 0;
    for (const match of props.note.matchAll(ISO_DATE)) {
      const start = match.index ?? 0;
      if (start > last) out.push(props.note.slice(last, start));
      out.push(<span class="view-card__metric-note-date">{match[0]}</span>);
      last = start + match[0].length;
    }
    if (last < props.note.length) out.push(props.note.slice(last));
    return out;
  };
  return <>{parts()}</>;
}

function CardMetric(props: { node: ViewCardMetricNode }) {
  const valueClass = () => {
    const tone = props.node.tone;
    return tone === "success" || tone === "warning" || tone === "danger"
      ? `view-card__metric-value view-card__metric-value--${tone}`
      : "view-card__metric-value";
  };
  return (
    <div class="view-card__metric">
      <span class="view-card__metric-label">{props.node.label}</span>
      <span class={valueClass()}>{props.node.value}</span>
      <Show when={props.node.note}>
        {(note) => (
          <span class="view-card__metric-note">
            <MetricNote note={note()} />
          </span>
        )}
      </Show>
    </div>
  );
}

// Weight the widest label, note, and value in one metric run. A CJK code point
// counts double, matching the conservative threshold table in visual-notes.md.
function metricGroupLayout(nodes: readonly ViewCardMetricNode[]): MetricGroupLayout {
  const count = nodes.length;
  let label = 0;
  let note = 0;
  let value = 0;
  let hasNotes = false;
  for (const node of nodes) {
    label = Math.max(label, detailTextWeight(node.label.trim()));
    value = Math.max(value, detailTextWeight(node.value.trim()));
    const noteText = node.note ?? undefined;
    if (noteText !== undefined && noteText.trim() !== "") {
      hasNotes = true;
      note = Math.max(note, detailTextWeight(noteText.trim()));
    }
  }
  const fits = (limit: number) => Math.max(label, note) <= limit && value <= 6;
  const stacked = value > 8;
  const wide =
    count === 4 && fits(12)
      ? { layout: "tiles" as const, columns: 4 }
      : count === 3 && fits(16)
        ? { layout: "tiles" as const, columns: 3 }
        : (count === 2 || count === 4) && label <= 32 && note <= 36 && value <= 8
          ? { layout: "tiles" as const, columns: 2 }
          : { layout: stacked ? ("stack" as const) : ("rows" as const), columns: 1 };
  const narrow =
    (count === 2 || count === 4) && fits(14)
      ? { layout: "tiles" as const, columns: 2 }
      : { layout: stacked ? ("stack" as const) : ("rows" as const), columns: 1 };
  return { wide, narrow, hasNotes };
}

// The host writes only data-* layout hints; CSS picks the wide or narrow
// branch through the existing @container (max-width: 440px) query.
function CardMetricGroup(props: { nodes: readonly ViewCardMetricNode[] }) {
  const layout = metricGroupLayout(props.nodes);
  return (
    <div
      class="view-card__metrics"
      data-count={String(props.nodes.length)}
      data-wide-layout={layout.wide.layout}
      data-wide-columns={String(layout.wide.columns)}
      data-narrow-layout={layout.narrow.layout}
      data-narrow-columns={String(layout.narrow.columns)}
      data-notes={layout.hasNotes ? "1" : "0"}
    >
      <For each={props.nodes}>{(node) => <CardMetric node={node} />}</For>
    </div>
  );
}

function compactDetailFits({
  label,
  value,
  note,
  url,
}: Extract<ViewCardNode, { kind: "detail" }>): boolean {
  if (typeof value !== "string" || note || url) return false;
  if (label.includes("\n") || value.includes("\n")) return false;
  const labelWeight = detailTextWeight(label.trim());
  const valueWeight = detailTextWeight(value.trim());
  return labelWeight <= 14 && valueWeight <= 22 && labelWeight + valueWeight <= 30;
}

// A short field list can share the narrow delivery measure without stacking
// values. Other Cards keep room for their full layout, even inside a Group.
function isCompactDetailList(body: readonly ViewCardNode[]): boolean {
  return (
    body.some((node) => node.kind === "detail") &&
    body.every(
      (node) => node.kind === "divider" || (node.kind === "detail" && compactDetailFits(node)),
    )
  );
}

function CardDetailRow(props: { node: Extract<ViewCardNode, { kind: "detail" }> }) {
  const node = () => props.node;
  const link = () => node().url ?? undefined;
  const classes = () =>
    [
      "view-card__detail",
      link() ? "view-card__detail--link" : "",
      node().value === undefined ? "view-card__detail--novalue" : "",
      compactDetailFits(node()) ? "view-card__detail--inline" : "",
      node().value !== undefined && node().tone ? `view-card__detail--${node().tone}` : "",
      node().value !== undefined && node().note != null && !node().tone
        ? "view-card__detail--prose"
        : "",
    ]
      .filter(Boolean)
      .join(" ");
  const note = () => {
    const detail = node();
    const noteText = detail.note ?? undefined;
    if (noteText === undefined) return undefined;
    const trimmed = noteText.trim();
    if (trimmed === "" || noteText.includes("\n") || detailTextWeight(trimmed) > 10) {
      return noteText;
    }
    return <Badge tone="subtle">{noteText}</Badge>;
  };
  const content = () => {
    const detail = node();
    if (detail.value === undefined && detail.url === undefined) return undefined;
    return (
      <>
        <Show when={detail.value}>
          {(value) => <span class="view-card__detail-text">{value()}</span>}
        </Show>
        <Show when={detail.url}>
          <Icon name="arrow-up-right" size="sm" class="view-card__detail-arrow" />
        </Show>
      </>
    );
  };
  return (
    <DetailRow
      label={node().label}
      note={note()}
      href={link()}
      target={link() ? "_blank" : undefined}
      rel={link() ? "noopener noreferrer" : undefined}
      title={link()}
      class={classes()}
    >
      {content()}
    </DetailRow>
  );
}

function CardImage(props: { node: ViewCardImageNode; context: CardRenderContext }) {
  const name = () => cardImageName(props.node, props.context.files());
  const failed = () => props.context.failedImages().has(props.node.file_id);
  const total = () => props.context.images().length;
  const label = () => {
    const position = props.context.images().indexOf(props.node);
    const index = position >= 0 ? position + 1 : 1;
    return total() > 1
      ? t("chat.file.viewIndexed", { index, count: total(), name: name() })
      : t("chat.file.view", { name: name() });
  };
  return (
    <figure class="view-card__image-frame">
      <Show
        when={!failed()}
        fallback={
          <div class="view-card__image-unavailable">
            <Icon name="image" size="sm" />
            <span>{t("chat.card.imageUnavailable")}</span>
          </div>
        }
      >
        <button
          type="button"
          class="view-card__image-btn"
          aria-label={label()}
          onClick={(event) => props.context.openImage(props.node, event.currentTarget)}
        >
          <img
            class="view-card__image"
            src={fileThumbUrl(props.node.file_id, "md")}
            alt={props.node.alt ?? ""}
            loading="lazy"
            decoding="async"
            onError={() => props.context.failImage(props.node.file_id)}
          />
        </button>
      </Show>
      <Show when={props.node.caption}>
        {(caption) => <figcaption class="view-card__image-caption">{caption()}</figcaption>}
      </Show>
    </figure>
  );
}

function CardTabs(props: {
  label: string;
  items: readonly ViewCardTab[];
  context: CardRenderContext;
}) {
  const [selected, setSelected] = createSignal(0);
  const groupId = createUniqueId();
  const activeIndex = () => Math.min(selected(), Math.max(0, props.items.length - 1));

  return (
    <div class="view-card__tabs">
      <TabBar label={props.label}>
        <For each={props.items}>
          {(tab, index) => (
            <Tab
              id={`${groupId}-tab-${index()}`}
              controls={`${groupId}-panel-${index()}`}
              selected={activeIndex() === index()}
              onClick={() => setSelected(index())}
            >
              {tab.label}
            </Tab>
          )}
        </For>
      </TabBar>
      <For each={props.items}>
        {(tab, index) => (
          <TabPanel
            class="view-card__tabpanel"
            id={`${groupId}-panel-${index()}`}
            labelledBy={`${groupId}-tab-${index()}`}
            hidden={activeIndex() !== index()}
          >
            {renderNodes(tab.body, props.label, props.context)}
          </TabPanel>
        )}
      </For>
    </div>
  );
}

function CardActionControl(props: { action: ViewCardAction; onPrompt?: (text: string) => void }) {
  const feedback = createCopyFeedback();

  return (
    <Switch>
      <Match when={props.action.kind === "prompt" ? props.action : null}>
        {(prompt) => (
          <Button
            variant="quiet"
            size="sm"
            icon="message"
            onClick={() => props.onPrompt?.(prompt().text)}
          >
            {prompt().text}
          </Button>
        )}
      </Match>
      <Match when={props.action.kind === "copy" ? props.action : null}>
        {(copy) => {
          const state = feedback.state;
          const label = () =>
            state() === "copied"
              ? t("chat.markdown.copied")
              : state() === "failed"
                ? t("chat.markdown.copyFailed")
                : copy().label;
          const icon = () =>
            state() === "copied" ? "check" : state() === "failed" ? "alert" : "copy";
          return (
            <>
              <Button
                variant="quiet"
                size="sm"
                icon={icon()}
                title={copy().text}
                data-state={state()}
                onClick={() => void feedback.copy(copy().text)}
              >
                {label()}
              </Button>
              <span class="sr-only" role="status" aria-live="polite">
                {state() === "copied"
                  ? t("chat.markdown.copied")
                  : state() === "failed"
                    ? t("chat.markdown.copyFailed")
                    : ""}
              </span>
            </>
          );
        }}
      </Match>
      <Match when={props.action.kind === "link" ? props.action : null}>
        {(link) => (
          <Button
            variant="quiet"
            size="sm"
            iconEnd="arrow-up-right"
            href={link().url}
            target="_blank"
            rel="noopener noreferrer"
            title={link().url}
          >
            {link().label}
          </Button>
        )}
      </Match>
    </Switch>
  );
}
