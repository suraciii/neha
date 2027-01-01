import {
  createEffect,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { createDiagramLightbox } from "@/entities/file";
import type { Card, Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { CardPlaceholder } from "@/shared/ui/CardPlaceholder";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import Markdown from "@/shared/ui/Markdown";
import {
  confirmSkillDraft,
  dismissSkillDraft,
  SKILL_SAVE_TITLE_MAX_CHARS,
  type SkillSaveCardReference,
  type SkillSaveCardState,
  type SkillSaveCardView,
  type SkillSaveContent,
  skillDetailShow,
  skillDraftShow,
  skillSaveCardHeading,
  skillSaveCardReference,
  skillSaveErrorCode,
  skillSaveExternalHint,
  skillSaveSavedLine,
  skillSaveScriptsLine,
  skillSaveTerminalLine,
  undoSkillSave,
} from "../../model/skillSave";
import "./SkillSaveCard.css";

// The Card as the component renders it. A local result reads ahead of the
// record while the command's append is still on its way; once the derived
// state catches up, the record's own reference (which carries the snapshot a
// saved Card may undo) replaces it.
interface ShownState {
  reference: SkillSaveCardReference;
  state: SkillSaveCardState;
}

export interface SkillSaveCardProps {
  card: Card;
  // The effective state derived from the whole stream. Absent when the Card
  // is rendered alone; a malformed Card then keeps its placeholder.
  view?: SkillSaveCardView;
  commands: Commands;
  // Re-reads the open Conversation's record after a conflict, so a Card that
  // a newer draft replaced shows the state the Space holds.
  onRefreshConversation?: () => Promise<void> | void;
}

interface SkillSaveContentDetailProps {
  content: SkillSaveContent;
  // The saved row names only the Skill's title, so its expanded content also
  // carries the description. The pending card edits the description above the
  // fold, so its expanded content shows the body and scripts alone.
  showDescription: boolean;
}

function SkillSaveContentDetail(props: SkillSaveContentDetailProps) {
  const description = () => props.content.description?.trim() ?? "";
  const diagramLightbox = createDiagramLightbox();
  return (
    <div class="skill-save-card__content">
      <Show when={props.showDescription && description() !== ""}>
        <p class="skill-save-card__description">{description()}</p>
      </Show>
      <div class="skill-save-card__body">
        <Markdown
          text={props.content.body}
          headingBase={4}
          onExpandDiagram={diagramLightbox.open}
        />
      </div>
      <Show when={props.content.scripts.length > 0}>
        <div class="skill-save-card__scripts">
          <h3 class="skill-save-card__label">{t("chat.skillSave.scriptsTitle")}</h3>
          <For each={props.content.scripts}>
            {(script) => (
              <div class="skill-save-card__script">
                <p class="skill-save-card__script-name">{script.name}</p>
                <pre class="skill-save-card__script-source">{script.content}</pre>
              </div>
            )}
          </For>
        </div>
      </Show>
      {diagramLightbox.host()}
    </div>
  );
}

// One Skill save Card: the quiet saved or terminal line, or the pending
// confirmation with inline title and description edits, a step preview, script
// and outside-content notes, and the full draft behind a fold. The Card holds
// only a summary; the body and script sources are read when the reader opens
// them.
export default function SkillSaveCard(props: SkillSaveCardProps) {
  const [local, setLocal] = createSignal<ShownState | null>(null);

  const baseView = (): SkillSaveCardView | null => {
    if (props.view !== undefined) return props.view;
    const parsed = skillSaveCardReference(props.card);
    return parsed === null ? null : { reference: parsed, state: parsed.state, hidden: false };
  };

  const effective = (): ShownState | null => {
    const base = baseView();
    const override = local();
    if (base === null) return override;
    if (override === null) return base;
    // A local result only reads ahead of a still-pending record. A settled
    // record wins, except that a local undo of a saved Card outruns the record
    // until the undone Card arrives.
    if (base.state === "pending") return override;
    if (base.state === "saved" && override.state === "undone") return override;
    return base;
  };

  const reference = () => effective()?.reference ?? null;

  const [title, setTitle] = createSignal(untrack(() => reference()?.title ?? ""));
  const [description, setDescription] = createSignal(untrack(() => reference()?.description ?? ""));
  const [submitting, setSubmitting] = createSignal(false);
  const [dismissing, setDismissing] = createSignal(false);
  const [undoing, setUndoing] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [detailOpen, setDetailOpen] = createSignal(false);
  const [content, setContent] = createSignal<SkillSaveContent | null>(null);
  const [loadingContent, setLoadingContent] = createSignal(false);
  const [contentError, setContentError] = createSignal<string | null>(null);
  const detailId = createUniqueId();
  let loadRequest = 0;
  let shownState: SkillSaveCardState | null = null;
  let shownDraft: string | null = null;

  const busy = () => submitting() || dismissing() || undoing();

  // The reader's edited name and description start from each pending draft
  // once. A record refresh with the same draft must not overwrite words the
  // reader is still typing.
  createEffect(
    () => {
      const current = effective();
      return current !== null && current.state === "pending" ? current.reference : null;
    },
    (pending) => {
      if (pending === null) return;
      if (shownDraft === pending.draft) return;
      shownDraft = pending.draft;
      setTitle(pending.title);
      setDescription(pending.description);
    },
  );

  // Moving to another state closes the expanded content and drops the last
  // error; the next state draws its own view.
  createEffect(
    () => effective()?.state ?? null,
    (next) => {
      if (next === shownState) return;
      shownState = next;
      loadRequest += 1;
      setDetailOpen(false);
      setContent(null);
      setLoadingContent(false);
      setContentError(null);
      setActionError(null);
    },
  );

  onCleanup(() => {
    loadRequest += 1;
  });

  // The Space already holds the latest state when a command answers with a
  // conflict; the record read brings that state into the stream.
  function refreshLatest(): void {
    if (props.onRefreshConversation === undefined) return;
    try {
      void Promise.resolve(props.onRefreshConversation()).catch(() => {});
    } catch {
      // The stale banner already says the Card is out of date; a failed read
      // stays quiet and the record's own event still updates the stream.
    }
  }

  function reportConflict(): void {
    setActionError(t("chat.skillSave.error.stale"));
    refreshLatest();
  }

  async function confirm(): Promise<void> {
    const current = effective();
    if (current === null || current.state !== "pending" || busy()) return;
    setActionError(null);
    const cleanTitle = title().trim();
    const cleanDescription = description().trim();
    if (cleanTitle === "" || cleanDescription === "") {
      setActionError(t("chat.skillSave.error.required"));
      return;
    }
    setSubmitting(true);
    try {
      const result = await confirmSkillDraft(props.commands, {
        draft: current.reference.draft,
        title: cleanTitle,
        description: cleanDescription,
      });
      setLocal({
        state: "saved",
        reference: {
          ...current.reference,
          state: "saved",
          name: result.name.trim() === "" ? current.reference.name : result.name,
          title: result.title,
          description: cleanDescription,
          updated: result.updated,
          skill: result.skill,
          // The confirmation answer names the Skill; the snapshot a saved row
          // may undo arrives with the saved Card in the record.
          snapshot: null,
        },
      });
    } catch (reason) {
      const code = skillSaveErrorCode(reason);
      if (code === "conflict") reportConflict();
      else if (code === "forbidden") setActionError(t("chat.skillSave.error.forbidden"));
      else if (code === "invalid_argument") setActionError(t("chat.skillSave.error.invalid"));
      else setActionError(t("chat.skillSave.error.confirm"));
    } finally {
      setSubmitting(false);
    }
  }

  async function dismiss(): Promise<void> {
    const current = effective();
    if (current === null || current.state !== "pending" || busy()) return;
    setActionError(null);
    setDismissing(true);
    try {
      await dismissSkillDraft(props.commands, current.reference.draft);
      setLocal({
        state: "dismissed",
        reference: {
          ...current.reference,
          state: "dismissed",
          updated: false,
          skill: null,
          snapshot: null,
        },
      });
    } catch (reason) {
      if (skillSaveErrorCode(reason) === "conflict") reportConflict();
      else setActionError(t("chat.skillSave.error.dismiss"));
    } finally {
      setDismissing(false);
    }
  }

  async function undo(): Promise<void> {
    const current = effective();
    if (current === null || current.state !== "saved" || busy()) return;
    const snapshot = current.reference.snapshot;
    if (snapshot === null) return;
    setActionError(null);
    setUndoing(true);
    try {
      await undoSkillSave(props.commands, snapshot);
      setLocal({
        state: "undone",
        reference: { ...current.reference, state: "undone", snapshot: null },
      });
    } catch (reason) {
      if (skillSaveErrorCode(reason) === "conflict") reportConflict();
      else setActionError(t("chat.skillSave.error.undo"));
    } finally {
      setUndoing(false);
    }
  }

  async function loadDraftContent(): Promise<void> {
    const current = effective();
    if (current === null || loadingContent()) return;
    setContentError(null);
    setLoadingContent(true);
    const request = ++loadRequest;
    try {
      const shown = await skillDraftShow(props.commands, current.reference.draft);
      if (request !== loadRequest) return;
      setContent({ description: shown.description, body: shown.body, scripts: shown.scripts });
    } catch {
      if (request !== loadRequest) return;
      setContentError(t("chat.skillSave.error.load"));
    } finally {
      if (request === loadRequest) setLoadingContent(false);
    }
  }

  async function loadSavedContent(): Promise<void> {
    const current = effective();
    if (current === null || current.state !== "saved" || loadingContent()) return;
    setContentError(null);
    setLoadingContent(true);
    const request = ++loadRequest;
    try {
      const shown =
        current.reference.skill !== null
          ? await skillDetailShow(props.commands, current.reference.skill)
          : await skillDraftShow(props.commands, current.reference.draft);
      if (request !== loadRequest) return;
      setContent({
        ...(shown.description !== undefined ? { description: shown.description } : {}),
        body: shown.body,
        scripts: shown.scripts,
      });
    } catch {
      if (request !== loadRequest) return;
      setContentError(t("chat.skillSave.error.load"));
    } finally {
      if (request === loadRequest) setLoadingContent(false);
    }
  }

  function pendingContentToggled(open: boolean): void {
    if (open && content() === null && !loadingContent()) void loadDraftContent();
  }

  function toggleSavedDetail(): void {
    if (detailOpen()) {
      setDetailOpen(false);
      return;
    }
    setDetailOpen(true);
    if (content() === null && !loadingContent()) void loadSavedContent();
  }

  // The inline error and the content beneath a fold or the saved row's View.
  // A read that failed keeps its sentence and offers one more try.
  function contentFeedback(options: { showDescription: boolean; retry: () => void }) {
    return (
      <>
        <Show when={loadingContent()}>
          <p class="skill-save-card__reading" role="status">
            {t("chat.skillSave.reading")}
          </p>
        </Show>
        <Show when={contentError()}>
          {(message) => (
            <Banner
              tone="error"
              role="alert"
              class="skill-save-card__error"
              data-skill-save-error
              action={
                <Button
                  variant="link"
                  size="sm"
                  disabled={loadingContent()}
                  onClick={options.retry}
                >
                  {t("common.retry")}
                </Button>
              }
            >
              {message()}
            </Banner>
          )}
        </Show>
        <Show when={content()}>
          {(loaded) => (
            <SkillSaveContentDetail content={loaded()} showDescription={options.showDescription} />
          )}
        </Show>
      </>
    );
  }

  function actionErrorBanner() {
    return (
      <Show when={actionError()}>
        {(message) => (
          <Banner tone="error" role="alert" class="skill-save-card__error" data-skill-save-error>
            {message()}
          </Banner>
        )}
      </Show>
    );
  }

  function pendingCard(current: () => ShownState) {
    return (
      <Show when={current().state === "pending"}>
        <header class="skill-save-card__head">
          <h2 class="skill-save-card__heading">{skillSaveCardHeading(current().reference)}</h2>
          <Show when={current().reference.scope === "space"}>
            <p class="skill-save-card__scope">{t("chat.skillSave.scope.space")}</p>
          </Show>
        </header>
        <div class="skill-save-card__fields">
          <Field label={t("chat.skillSave.titleLabel")}>
            <Input
              name="skill_save_title"
              value={title()}
              maxlength={SKILL_SAVE_TITLE_MAX_CHARS}
              disabled={busy()}
              onInput={(event) => {
                setTitle(event.currentTarget.value);
                setActionError(null);
              }}
            />
          </Field>
          <Field label={t("chat.skillSave.descriptionLabel")}>
            <Textarea
              name="skill_save_description"
              rows={2}
              value={description()}
              disabled={busy()}
              onInput={(event) => {
                setDescription(event.currentTarget.value);
                setActionError(null);
              }}
            />
          </Field>
        </div>
        <Show when={current().reference.summary_steps.length > 0}>
          <section class="skill-save-card__steps">
            <h3 class="skill-save-card__label">{t("chat.skillSave.steps")}</h3>
            <ol class="skill-save-card__step-list">
              <For each={current().reference.summary_steps}>
                {(step) => <li class="skill-save-card__step">{step}</li>}
              </For>
            </ol>
          </section>
        </Show>
        <Show when={skillSaveScriptsLine(current().reference)}>
          {(line) => (
            <p
              class="skill-save-card__note skill-save-card__note--scripts"
              role="note"
              data-skill-save-scripts
            >
              <Icon name="alert" size="sm" />
              <span>{line()}</span>
            </p>
          )}
        </Show>
        <Show when={skillSaveExternalHint(current().reference)}>
          {(line) => (
            <p class="skill-save-card__note" role="note" data-skill-save-external>
              <Icon name="info" size="sm" />
              <span>{line()}</span>
            </p>
          )}
        </Show>
        <Disclosure
          class="skill-save-card__full"
          summary={t("chat.skillSave.viewFull")}
          data-skill-save-full
          onToggle={pendingContentToggled}
        >
          {contentFeedback({
            showDescription: false,
            retry: () => void loadDraftContent(),
          })}
        </Disclosure>
        {actionErrorBanner()}
        <div class="skill-save-card__actions">
          <Button
            variant="primary"
            size="sm"
            loading={submitting()}
            disabled={busy()}
            onClick={() => void confirm()}
          >
            {current().reference.updated ? t("chat.skillSave.update") : t("chat.skillSave.save")}
          </Button>
          <Button
            variant="quiet"
            size="sm"
            loading={dismissing()}
            disabled={busy()}
            onClick={() => void dismiss()}
          >
            {t("chat.skillSave.cancel")}
          </Button>
        </div>
      </Show>
    );
  }

  function savedCard(current: () => ShownState) {
    return (
      <Show when={current().state === "saved"}>
        <div class="skill-save-card__row">
          <Icon name="check" size="sm" class="skill-save-card__mark" />
          <p class="skill-save-card__line" role="status">
            {skillSaveSavedLine(current().reference)}
          </p>
          <div class="skill-save-card__row-actions">
            <Button
              variant="link"
              size="sm"
              ariaExpanded={detailOpen()}
              ariaControls={detailId}
              onClick={toggleSavedDetail}
            >
              {t("chat.skillSave.view")}
            </Button>
            <Show
              when={current().reference.skill !== null && current().reference.snapshot !== null}
            >
              <Button
                variant="link"
                size="sm"
                loading={undoing()}
                disabled={busy()}
                onClick={() => void undo()}
              >
                {t("chat.skillSave.undo")}
              </Button>
            </Show>
          </div>
        </div>
        <Show when={detailOpen()}>
          <div class="skill-save-card__detail" id={detailId}>
            {contentFeedback({
              showDescription: true,
              retry: () => void loadSavedContent(),
            })}
          </div>
        </Show>
        {actionErrorBanner()}
      </Show>
    );
  }

  function terminalCard(current: () => ShownState) {
    return (
      <Show when={current().state !== "pending" && current().state !== "saved"}>
        <div class="skill-save-card__row skill-save-card__row--terminal">
          <Icon name="dot" size="sm" class="skill-save-card__mark" />
          <p class="skill-save-card__line" role="status">
            {skillSaveTerminalLine(current().state, current().reference.title)}
          </p>
        </div>
      </Show>
    );
  }

  return (
    <Show when={props.view?.hidden !== true} fallback={null}>
      <Show when={effective()} fallback={<CardPlaceholder kind={props.card.kind} />}>
        {(current) => (
          <article
            class={`skill-save-card skill-save-card--${current().state}`}
            data-skill-save-card={current().state}
            aria-label={t("chat.skillSave.aria", { title: current().reference.title })}
          >
            {pendingCard(current)}
            {savedCard(current)}
            {terminalCard(current)}
          </article>
        )}
      </Show>
    </Show>
  );
}
