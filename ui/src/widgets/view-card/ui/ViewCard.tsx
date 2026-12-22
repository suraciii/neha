import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, createUniqueId, For, Match, Show, Switch } from "solid-js";
import type { Card, ViewCardAction, ViewCardNode, ViewCardTab } from "@/shared/api";
import { t } from "@/shared/i18n";
import { createCopyFeedback } from "@/shared/lib/interaction";
import { sameJson } from "@/shared/lib/primitives";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import Markdown from "@/shared/ui/Markdown";
import Meter from "@/shared/ui/Meter";
import TabBar, { Tab, TabPanel } from "@/shared/ui/TabBar";
import { viewCardReference } from "./viewCardReference";
import "./ViewCard.css";

export interface ViewCardProps {
  card: Card;
  /**
   * Appends or fills a `prompt` action's visible text into the conversation
   * composer. Omitted on read-only Conversations, archived Boards, model-blocked
   * Chats, or inert composers, which hides `prompt` actions while keeping `copy`.
   */
  onPrompt?: (text: string) => void;
}

function formatMeterNumber(value: number): string {
  if (Number.isInteger(value)) return String(value);
  return String(Number(value.toFixed(2)));
}

// One declarative presentational Card rendered directly from Neha's closed
// catalog of paper-ink primitives: zero eval, zero iframe, no raw HTML, remote
// images, or unsafe URL schemes.
export default function ViewCard(props: ViewCardProps) {
  const titleId = createUniqueId();
  const parsed = createMemo(() => viewCardReference(props.card), {
    equals: sameJson,
  });

  return (
    <Show when={parsed()} fallback={<CardPlaceholder kind={props.card.kind} />}>
      {(view) => {
        const visibleActions = () =>
          (view().actions ?? []).filter(
            (action) => action.kind !== "prompt" || props.onPrompt !== undefined,
          );
        return (
          <section class="view-card" data-view-card="" aria-labelledby={titleId}>
            <header class="view-card__head">
              <h3 class="view-card__title" id={titleId}>
                {view().title}
              </h3>
              <Show when={view().subtitle}>
                {(subtitle) => <p class="view-card__subtitle">{subtitle()}</p>}
              </Show>
            </header>

            <div class="view-card__body">{renderNodes(view().body, view().title)}</div>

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
  );
}

function renderNodes(nodes: readonly ViewCardNode[], cardTitle: string): JSX.Element {
  return <For each={nodes}>{(node) => renderNode(node, cardTitle)}</For>;
}

function renderNode(node: ViewCardNode, cardTitle: string): JSX.Element {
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
          {renderNodes(node.items, cardTitle)}
        </div>
      );
    }
    case "text":
      return (
        <div class={node.muted ? "view-card__text view-card__text--muted" : "view-card__text"}>
          <Markdown text={node.text} headingBase={4} />
        </div>
      );
    case "metric": {
      const tone = node.tone ?? "neutral";
      const valueClass =
        tone === "success"
          ? "view-card__metric-value view-card__metric-value--success"
          : tone === "danger"
            ? "view-card__metric-value view-card__metric-value--danger"
            : "view-card__metric-value";
      return (
        <div class="view-card__metric">
          <span class="view-card__metric-label">{node.label}</span>
          <span class={valueClass}>{node.value}</span>
          <Show when={node.note}>
            {(note) => <span class="view-card__metric-note">{note()}</span>}
          </Show>
        </div>
      );
    }
    case "detail":
      return (
        <DetailRow label={node.label} note={node.note ?? undefined} class="view-card__detail">
          {node.value}
        </DetailRow>
      );
    case "badge":
      return (
        <Badge tone={node.tone ?? "neutral"} class="view-card__badge">
          <span class="view-card__badge-label" title={node.label}>
            {node.label}
          </span>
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
      return <CardTabs label={cardTitle} items={node.items} />;
    case "fold":
      return (
        <Disclosure
          title={node.title}
          defaultOpen={node.default_open === true}
          class="view-card__fold"
        >
          <div class="view-card__fold-body">{renderNodes(node.body, cardTitle)}</div>
        </Disclosure>
      );
  }
}

function CardTabs(props: { label: string; items: readonly ViewCardTab[] }) {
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
            {renderNodes(tab.body, props.label)}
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
            iconEnd="arrow-up-right"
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
    </Switch>
  );
}
