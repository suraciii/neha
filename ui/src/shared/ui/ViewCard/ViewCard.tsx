import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, createUniqueId, For, Match, Show, Switch } from "solid-js";
import type { Card, ViewCardAction, ViewCardNode, ViewCardTab } from "@/shared/api";
import { t } from "@/shared/i18n";
import { createCopyFeedback } from "@/shared/lib/interaction";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import Markdown from "@/shared/ui/Markdown";
import Meter from "@/shared/ui/Meter";
import { CardPlaceholder } from "@/shared/ui/PageViewer";
import TabBar, { Tab, TabPanel } from "@/shared/ui/TabBar";
import { viewCardReference } from "./viewCardReference";
import "./ViewCard.css";

export interface ViewCardProps {
  card: Card;
  /**
   * Pre-fills the conversation composer with a `prompt` action's visible text.
   * Omitted on read-only Conversations, archived Boards, or when the viewer
   * lacks Post authority, which hides `prompt` actions while keeping `copy`.
   */
  onPrompt?: (text: string) => void;
}

// One declarative presentational Card rendered directly from Neha's closed
// catalog of paper-ink primitives: zero eval, zero iframe, no raw HTML, remote
// images, or unsafe URL schemes.
export default function ViewCard(props: ViewCardProps) {
  const parsed = createMemo(() => viewCardReference(props.card));

  return (
    <Show when={parsed()} fallback={<CardPlaceholder kind={props.card.kind} />}>
      {(view) => {
        const visibleActions = () =>
          (view().actions ?? []).filter(
            (action) => action.kind !== "prompt" || props.onPrompt !== undefined,
          );
        return (
          <article class="view-card" data-view-card="" tabindex={-1}>
            <header class="view-card__head">
              <h3 class="view-card__title">{view().title}</h3>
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
          </article>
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
    case "row":
      return <div class="view-card__row">{renderNodes(node.items, cardTitle)}</div>;
    case "text":
      return (
        <div class={node.muted ? "view-card__text view-card__text--muted" : "view-card__text"}>
          <Markdown text={node.text} />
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
          {node.label}
        </Badge>
      );
    case "meter":
      return (
        <div class="view-card__meter">
          <div class="view-card__meter-head">
            <span class="view-card__meter-label">{node.label}</span>
            <span class="view-card__meter-value">
              {node.value_text ?? `${node.value} / ${node.max}`}
            </span>
          </div>
          <Meter
            label={node.label}
            value={node.value}
            max={node.max}
            tone={node.tone ?? undefined}
            valueText={node.value_text ?? undefined}
          />
        </div>
      );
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
  const activeTab = () => props.items[activeIndex()];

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
      <Show when={activeTab()}>
        {(tab) => (
          <TabPanel
            class="view-card__tabpanel"
            id={`${groupId}-panel-${activeIndex()}`}
            labelledBy={`${groupId}-tab-${activeIndex()}`}
          >
            {renderNodes(tab().body, props.label)}
          </TabPanel>
        )}
      </Show>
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
