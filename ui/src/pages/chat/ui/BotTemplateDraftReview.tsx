// The compact draft review shared by the Share sheet's copy pane and the Chat
// card's drawer. The owner edits the copy's name and description, unchecks
// anything that should not be shared, confirms any soft scan findings, and
// saves the `.neha-bot` the Space re-validated and exported. A hard-blocked
// draft hides every template field and offers no action.

import { createEffect, createSignal, createUniqueId, onCleanup, Show, untrack } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { BotPicture, BotTemplateStatusResult, Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import {
  type BotTemplate,
  botTemplateExport,
  botTemplatePublish,
  buildEditedBotTemplate,
  downloadBotTemplateBytes,
  hardTemplateWarnings,
  MAX_TEMPLATE_DESCRIPTION_CHARS,
  MAX_TEMPLATE_NAME_CHARS,
  saveBotTemplateFile,
  serializeBotTemplate,
  softTemplateWarnings,
  type TemplateSecretHit,
  templateContents,
  templateErrorText,
  templateLinkIsActive,
  templateLinkIsRevoked,
  uploadBotTemplateBytes,
} from "../model/botTemplate";
import {
  BotTemplateInstructionsOnlyNote,
  BotTemplateRecommendedPlugins,
  BotTemplateScriptWarning,
  BotTemplateSections,
  BotTemplateWarnings,
} from "./BotTemplateDetails";
import BotTemplateLink from "./BotTemplateLink";
import "./BotTemplateDraftReview.css";

export interface BotTemplateDraftReviewProps {
  bot: string;
  botName?: string;
  commands: Commands;
  template: BotTemplate | null;
  warnings: TemplateSecretHit[];
  hardBlocked?: boolean;
  // The Bot's picture when the template carries none (or is hidden).
  picture?: BotPicture | null;
  instructionsOnly?: boolean;
  onBusyChange?: (busy: boolean) => void;
  onSaved?: (fileName: string) => void;
  // The stored digest this review edits. The shared link status compares it
  // with the live snapshot to tell Published, Publish, and Update link apart.
  file?: string;
  // True when this preview came from an immediate raw snapshot rather than a
  // Bot-curated draft, so an optional polish action is offered.
  fromRaw?: boolean;
  onPrepare?: () => void;
  // Whether this deployment serves public template links. A Local or
  // non-serving Space keeps only the offline save action.
  publicPagesEnabled?: boolean;
  // The owner's shared link status for this Bot; null when it is not loaded
  // or this reader is not the owner.
  templateLink?: BotTemplateStatusResult | null;
  // Re-reads the shared link status after a publish, so the card, the panel,
  // and this review show the live link together.
  onPublished?: () => Promise<void> | void;
}

function toggleKey<T>(current: ReadonlySet<T>, key: T, checked: boolean): ReadonlySet<T> {
  const next = new Set(current);
  if (checked) next.delete(key);
  else next.add(key);
  return next;
}

function BlockedDraft(props: { warnings: TemplateSecretHit[] }) {
  return (
    <div class="dialog__body bot-share-copy__body" data-bot-copy data-bot-copy-review="blocked">
      <BotTemplateWarnings warnings={props.warnings} hardBlocked={true} />
    </div>
  );
}

function DraftCopyReview(props: {
  bot: string;
  botName?: string;
  commands: Commands;
  source: BotTemplate;
  initialWarnings: TemplateSecretHit[];
  picture?: BotPicture | null;
  instructionsOnly?: boolean;
  onBusyChange?: (busy: boolean) => void;
  onSaved?: (fileName: string) => void;
  file?: string;
  fromRaw?: boolean;
  onPrepare?: () => void;
  publicPagesEnabled?: boolean;
  templateLink?: BotTemplateStatusResult | null;
  onPublished?: () => Promise<void> | void;
}) {
  const initial = untrack(() => ({
    source: props.source,
    warnings: props.initialWarnings,
  }));
  const source = initial.source;
  const [name, setName] = createSignal(source.name);
  const [description, setDescription] = createSignal(source.description);
  const [editing, setEditing] = createSignal(false);
  const [excludedGuidelines, setExcludedGuidelines] = createSignal<ReadonlySet<number>>(
    new Set<number>(),
  );
  const [excludedSkills, setExcludedSkills] = createSignal<ReadonlySet<number>>(new Set<number>());
  const [excludedPlugins, setExcludedPlugins] = createSignal<ReadonlySet<string>>(
    new Set<string>(),
  );
  const [warnings, setWarnings] = createSignal<TemplateSecretHit[]>(initial.warnings);
  const [revision, setRevision] = createSignal(0);
  const [confirmed, setConfirmed] = createSignal(false);
  const [working, setWorking] = createSignal(false);
  const [publishing, setPublishing] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [savedName, setSavedName] = createSignal<string | null>(null);
  const [publishedDigest, setPublishedDigest] = createSignal<string | null>(null);
  const nameId = createUniqueId();
  const descriptionId = createUniqueId();
  const editId = createUniqueId();
  let nameInput: HTMLInputElement | undefined;
  let disposed = false;
  onCleanup(() => {
    disposed = true;
  });

  createEffect(
    () => working(),
    (busy) => {
      untrack(() => props.onBusyChange)?.(busy);
    },
  );
  createEffect(
    () => editing(),
    (open) => {
      if (open) queueMicrotask(() => nameInput?.focus());
    },
  );

  const hardBlocked = () => hardTemplateWarnings(warnings()).length > 0;
  const softWarnings = () => softTemplateWarnings(warnings());
  const nameMissing = () => name().trim() === "";
  // Any edit invalidates the scan and an earlier confirmation: saving uploads
  // and exports again so the Space's scan is authoritative for this revision.
  function markEdited(): void {
    setRevision((value) => value + 1);
    setConfirmed(false);
    setActionError(null);
    setSavedName(null);
    setPublishedDigest(null);
    setWarnings([]);
  }

  const canSave = () =>
    !working() && !hardBlocked() && !nameMissing() && (softWarnings().length === 0 || confirmed());

  const link = () => props.templateLink ?? null;
  const linkLoaded = () => props.publicPagesEnabled === true && link() !== null;
  const activeLink = () => {
    const current = link();
    return linkLoaded() && current !== null && templateLinkIsActive(current) ? current : null;
  };
  const revokedLink = () => {
    const current = link();
    return linkLoaded() && current !== null && templateLinkIsRevoked(current) ? current : null;
  };
  // The live snapshot already serves this review's file (or the file this
  // review just published): no publish action is offered.
  const publishedForDraft = () => {
    const current = activeLink();
    if (current === null) return false;
    const digest = publishedDigest();
    return (
      (props.file !== undefined && current.snapshot === props.file) ||
      (digest !== null && current.snapshot === digest)
    );
  };
  // A draft with no live snapshot matching it offers Publish when no link is
  // active, and Update link when an active link serves a different snapshot.
  const showPublish = () => linkLoaded() && !publishedForDraft();

  // Skill scripts are included only while their skill stays checked.
  const scripts = () =>
    (source.skills ?? []).reduce(
      (total, skill, index) =>
        excludedSkills().has(index) ? total : total + (skill.scripts?.length ?? 0),
      0,
    );
  const picture = () => source.picture ?? props.picture ?? null;
  const shownName = () => (name().trim() === "" ? source.name : name().trim());
  const hasExclusions = () =>
    (source.guidelines?.length ?? 0) > 0 ||
    (source.skills?.length ?? 0) > 0 ||
    (source.recommended_plugins?.length ?? 0) > 0;

  const contentsSummary = () => {
    const count = scripts();
    // Surface executable content even before the owner expands the review.
    // The full starter list remains inside it.
    const summary = templateContents({
      guidelines: (source.guidelines?.length ?? 0) - excludedGuidelines().size,
      skills: (source.skills?.length ?? 0) - excludedSkills().size,
      starter_prompts: count > 0 ? 0 : (source.starter_prompts?.length ?? 0),
    });
    if (count === 0) return summary;
    return `${summary} · ${count === 1 ? t("bot.receiveCopy.scripts.one") : t("bot.receiveCopy.scripts.many", { count })}`;
  };

  async function save(): Promise<void> {
    await runAction("save");
  }

  async function publish(): Promise<void> {
    await runAction("publish");
  }

  async function runAction(kind: "save" | "publish"): Promise<void> {
    if (!canSave() || working()) return;
    if (kind === "publish" && !showPublish()) return;
    const attemptRevision = revision();
    const command = props.commands;
    const bot = props.bot;
    const onSaved = props.onSaved;
    const onPublished = props.onPublished;
    const edited = buildEditedBotTemplate(source, {
      name: name(),
      description: description(),
      excludedGuidelines: excludedGuidelines(),
      excludedSkills: excludedSkills(),
      excludedPlugins: excludedPlugins(),
    });
    setWorking(true);
    if (kind === "publish") setPublishing(true);
    setActionError(null);
    setSavedName(null);
    try {
      // The Space validates and scans the upload; the export answer's warnings
      // are the authoritative scan for this exact revision.
      const uploaded = await uploadBotTemplateBytes(serializeBotTemplate(edited));
      const exported = await botTemplateExport(command, {
        bot,
        file: uploaded.file,
      });
      if (disposed || attemptRevision !== revision()) return;
      setWarnings(exported.warnings);
      if (hardTemplateWarnings(exported.warnings).length > 0) {
        setActionError(t("bot.template.warnings.hardBlocked"));
        return;
      }
      if (softTemplateWarnings(exported.warnings).length > 0 && !confirmed()) {
        // Show the new findings and wait for confirmation of this revision;
        // nothing downloads on this press.
        return;
      }
      if (kind === "publish") {
        // The Space stores the canonical file and publishes it as this Bot's
        // snapshot. The answer names no URL: read the shared status again so
        // the card, the panel, and this review show the live link together.
        await botTemplatePublish(command, { bot, file: exported.file });
        await onPublished?.();
        if (disposed || attemptRevision !== revision()) return;
        setPublishedDigest(exported.file);
        return;
      }
      const bytes = await downloadBotTemplateBytes(exported.file);
      if (disposed || attemptRevision !== revision()) return;
      await saveBotTemplateFile(exported.file_name, bytes);
      if (disposed || attemptRevision !== revision()) return;
      setSavedName(exported.file_name);
      onSaved?.(exported.file_name);
    } catch (reason) {
      if (disposed || attemptRevision !== revision()) return;
      setActionError(templateErrorText(reason));
    } finally {
      setPublishing(false);
      setWorking(false);
    }
  }

  return (
    <>
      <div class="dialog__body bot-share-copy__body" data-bot-copy data-bot-copy-review="ready">
        <Show when={linkLoaded()}>
          <Show when={activeLink()}>
            {(current) => (
              <section class="bot-share-copy__link" data-template-link="active">
                <h3 class="bot-share-copy__link-title">{t("bot.template.link.title")}</h3>
                <BotTemplateLink
                  url={current().url ?? ""}
                  publishedAt={current().published_at}
                  showQr={publishedForDraft()}
                />
              </section>
            )}
          </Show>
          <Show when={revokedLink()}>
            <section
              class="bot-share-copy__link bot-share-copy__link--revoked"
              data-template-link="revoked"
            >
              <h3 class="bot-share-copy__link-title">{t("bot.template.link.title")}</h3>
              <p class="bot-share-copy__link-status">{t("bot.template.link.revoked")}</p>
              <p class="bot-share-copy__hint">{t("bot.template.drawer.revokedHint")}</p>
            </section>
          </Show>
          <Show when={showPublish() && revokedLink() === null}>
            <p class="bot-share-copy__hint" data-template-publish-hint>
              {activeLink() !== null
                ? t("bot.template.drawer.updateHint")
                : t("bot.template.drawer.publishHint")}
            </p>
          </Show>
        </Show>
        <div class="bot-share-copy__identity">
          <BotAvatar name={shownName()} picture={picture()} size="lg" />
          <div class="bot-share-copy__who">
            <h3 class="bot-share-copy__name">{shownName()}</h3>
            <Show when={description().trim() !== ""}>
              <p class="bot-share-copy__description">{description()}</p>
            </Show>
          </div>
          <IconButton
            class="bot-share-copy__edit-toggle"
            icon="edit"
            label={t("bot.sendCopy.edit")}
            size="sm"
            ariaExpanded={editing()}
            ariaControls={editId}
            disabled={working()}
            data-bot-copy-edit
            onClick={() => setEditing((open) => !open)}
          />
        </div>
        <Show when={editing()}>
          <div class="bot-share-copy__edit" id={editId} data-bot-copy-edit-fields>
            <Field
              forId={nameId}
              label={t("setup.bot.name")}
              error={nameMissing() ? t("bots.new.nameRequired") : undefined}
            >
              <Input
                ref={(element) => {
                  nameInput = element;
                }}
                id={nameId}
                name="template_name"
                type="text"
                maxlength={MAX_TEMPLATE_NAME_CHARS}
                value={name()}
                disabled={working()}
                onInput={(event) => {
                  setName(event.currentTarget.value);
                  markEdited();
                }}
              />
            </Field>
            <Field forId={descriptionId} label={t("bot.settings.description")}>
              <Input
                id={descriptionId}
                name="template_description"
                type="text"
                maxlength={MAX_TEMPLATE_DESCRIPTION_CHARS}
                value={description()}
                disabled={working()}
                onInput={(event) => {
                  setDescription(event.currentTarget.value);
                  markEdited();
                }}
              />
            </Field>
          </div>
        </Show>
        <Show when={warnings().length > 0}>
          <BotTemplateWarnings warnings={warnings()} hardBlocked={hardBlocked()} />
        </Show>
        <Disclosure
          class="bot-share-copy__contents"
          summaryClass="bot-share-copy__contents-trigger"
          data-bot-copy-contents
          summary={
            <span class="bot-share-copy__contents-summary">
              <span class="bot-share-copy__contents-label">{t("bot.sendCopy.contents")}</span>
              <span class="bot-share-copy__contents-meta">{contentsSummary()}</span>
            </span>
          }
        >
          <div class="bot-share-copy__details">
            <BotTemplateScriptWarning count={scripts()} />
            <Show when={props.instructionsOnly}>
              <BotTemplateInstructionsOnlyNote />
            </Show>
            <Show when={hasExclusions()}>
              <p class="bot-share-copy__hint">{t("bot.template.drawer.excludeHint")}</p>
            </Show>
            <BotTemplateSections
              template={source}
              excludedGuidelines={excludedGuidelines()}
              excludedSkills={excludedSkills()}
              onToggleGuideline={(index, checked) => {
                setExcludedGuidelines((set) => toggleKey(set, index, checked));
                markEdited();
              }}
              onToggleSkill={(index, checked) => {
                setExcludedSkills((set) => toggleKey(set, index, checked));
                markEdited();
              }}
              disabled={working()}
            />
            <BotTemplateRecommendedPlugins
              plugins={source.recommended_plugins ?? []}
              excluded={excludedPlugins()}
              onToggle={(pluginId, checked) => {
                setExcludedPlugins((set) => toggleKey(set, pluginId, checked));
                markEdited();
              }}
              disabled={working()}
            />
          </div>
        </Disclosure>
        <Show when={props.fromRaw && props.onPrepare !== undefined}>
          <div class="bot-share-copy__polish">
            <Button
              variant="link"
              disabled={working()}
              data-bot-copy-prepare
              onClick={() => props.onPrepare?.()}
            >
              {t("bot.sendCopy.polish", { name: props.botName?.trim() || shownName() })}
            </Button>
          </div>
        </Show>
        <p class="bot-share-copy__privacy">
          <Icon name="lock" size="sm" />
          <span>{t("bot.sendCopy.private")}</span>
        </p>
      </div>
      <footer class="dialog__foot bot-share-copy__foot">
        <Show when={softWarnings().length > 0}>
          <Checkbox
            class="bot-share-copy__confirm"
            name="template_confirm"
            checked={confirmed()}
            disabled={working()}
            onChange={(checked) => setConfirmed(checked)}
          >
            <span>{t("bot.template.warnings.confirm")}</span>
          </Checkbox>
        </Show>
        <Show when={actionError()}>
          {(message) => (
            <p class="field__error bot-share-copy__error" role="alert" data-template-action-error>
              {message()}
            </p>
          )}
        </Show>
        <Show when={savedName()}>
          {(fileName) => (
            <p class="bot-share-copy__done" role="status" data-bot-copy-done>
              <Icon name="check" size="sm" />
              <span>{t("bot.sendCopy.saved", { name: fileName() })}</span>
            </p>
          )}
        </Show>
        <Show when={publishedDigest() !== null && activeLink() !== null}>
          <p class="bot-share-copy__done" role="status" data-template-published>
            <Icon name="check" size="sm" />
            <span>{t("bot.template.drawer.published")}</span>
          </p>
        </Show>
        <Show when={showPublish()}>
          <Button
            class="bot-share-copy__save"
            variant="primary"
            wide
            icon="link"
            loading={publishing()}
            disabled={!canSave()}
            data-template-publish
            onClick={() => void publish()}
          >
            {publishing()
              ? activeLink() !== null
                ? t("bot.template.drawer.updating")
                : t("bot.template.drawer.publishing")
              : activeLink() !== null
                ? t("bot.template.card.updateLink")
                : t("bot.template.card.publish")}
          </Button>
        </Show>
        <Button
          class="bot-share-copy__save"
          variant={showPublish() ? "quiet" : "primary"}
          wide
          icon="download"
          loading={working()}
          disabled={!canSave()}
          data-bot-copy-save
          onClick={() => void save()}
        >
          {working() && !publishing() ? t("bot.sendCopy.saving") : t("bot.sendCopy.save")}
        </Button>
      </footer>
    </>
  );
}

export default function BotTemplateDraftReview(props: BotTemplateDraftReviewProps) {
  return (
    <Show
      when={
        props.hardBlocked || hardTemplateWarnings(props.warnings).length > 0 ? null : props.template
      }
      fallback={<BlockedDraft warnings={props.warnings} />}
    >
      {(source) => (
        <DraftCopyReview
          bot={props.bot}
          botName={props.botName}
          commands={props.commands}
          source={source()}
          initialWarnings={props.warnings}
          picture={props.picture}
          instructionsOnly={props.instructionsOnly}
          onBusyChange={props.onBusyChange}
          onSaved={props.onSaved}
          file={props.file}
          fromRaw={props.fromRaw}
          onPrepare={props.onPrepare}
          publicPagesEnabled={props.publicPagesEnabled}
          templateLink={props.templateLink}
          onPublished={props.onPublished}
        />
      )}
    </Show>
  );
}
