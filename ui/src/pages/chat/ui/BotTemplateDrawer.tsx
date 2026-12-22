import { createEffect, createSignal, createUniqueId, For, onCleanup, Show } from "solid-js";
import type { BotTemplateStatusResult, Commands, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { isCurrentComputer } from "@/shared/lib/computers";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input, Select } from "@/shared/ui/Field";
import {
  type BotTemplate,
  type BotTemplateCardReference,
  type BotTemplateImportResult,
  type BotTemplatePreviewResult,
  botTemplateExport,
  botTemplateImport,
  botTemplatePublish,
  buildEditedBotTemplate,
  countTemplateScripts,
  downloadBotTemplateBytes,
  hardTemplateWarnings,
  parseBotTemplateBytes,
  previewBotTemplate,
  saveBotTemplateFile,
  serializeBotTemplate,
  softTemplateWarnings,
  type TemplateSecretHit,
  templateErrorText,
  templateLinkIsActive,
  templateLinkIsRevoked,
  uploadBotTemplateBytes,
} from "../model/botTemplate";
import { computerIsOwnMachine, computerLabel } from "../model/computer";
import {
  BotTemplateImportPlugins,
  BotTemplateInstructionsOnlyNote,
  BotTemplateRecommendedPlugins,
  BotTemplateScriptWarning,
  BotTemplateSections,
  BotTemplateWarnings,
} from "./BotTemplateDetails";
import BotTemplateLink from "./BotTemplateLink";
import "./BotTemplateDrawer.css";

// The template review surface. In a draft, the owner edits the name and
// description, unchecks anything that should not be shared, confirms soft
// warnings, and downloads the `.neha-bot` the Space re-validated. In import
// mode, the same contents are read-only while the name override, Computer, and
// plugin choices are made before the Space creates the new Bot.
export interface BotTemplateDrawerProps {
  reference: BotTemplateCardReference;
  // The Bot whose draft this is; `bot_template_export` checks ownership.
  bot: string;
  commands: Commands;
  // The receiver's own Computers, so a new Bot may land on another one.
  computers?: Computer[];
  // Whether the Space serves public template links. A Local or non-serving
  // Space keeps the PR1 offline download and never renders a publish action.
  publicPagesEnabled?: boolean;
  // The owner's shared link status for this Bot, or null when it is not loaded
  // or this reader is not the owner.
  templateLink?: BotTemplateStatusResult | null;
  onClose: () => void;
  onImported?: (result: BotTemplateImportResult) => void;
  // Re-reads the shared link status after a publish. A rejected read keeps the
  // drawer open with the failure instead of reporting a link it cannot show.
  onPublished?: () => Promise<void>;
}

function toggleKey<T>(current: ReadonlySet<T>, key: T, checked: boolean): ReadonlySet<T> {
  const next = new Set(current);
  if (checked) next.delete(key);
  else next.add(key);
  return next;
}

function toggleSelected(
  current: ReadonlySet<string>,
  pluginId: string,
  checked: boolean,
): ReadonlySet<string> {
  const next = new Set(current);
  if (checked) next.add(pluginId);
  else next.delete(pluginId);
  return next;
}

export default function BotTemplateDrawer(props: BotTemplateDrawerProps) {
  const mode = () => props.reference.mode;
  const [loading, setLoading] = createSignal(true);
  const [loadError, setLoadError] = createSignal<string | null>(null);
  const [template, setTemplate] = createSignal<BotTemplate | null>(null);
  const [preview, setPreview] = createSignal<BotTemplatePreviewResult | null>(null);
  const [name, setName] = createSignal("");
  const [description, setDescription] = createSignal("");
  const [excludedGuidelines, setExcludedGuidelines] = createSignal<ReadonlySet<number>>(
    new Set<number>(),
  );
  const [excludedSkills, setExcludedSkills] = createSignal<ReadonlySet<number>>(new Set<number>());
  const [excludedPlugins, setExcludedPlugins] = createSignal<ReadonlySet<string>>(
    new Set<string>(),
  );
  const [selectedPlugins, setSelectedPlugins] = createSignal<ReadonlySet<string>>(
    new Set<string>(),
  );
  const [warnings, setWarnings] = createSignal<TemplateSecretHit[]>([]);
  const [rawBlocked, setRawBlocked] = createSignal(false);
  const [revision, setRevision] = createSignal(0);
  const [confirmedRevision, setConfirmedRevision] = createSignal<number | null>(null);
  const [working, setWorking] = createSignal(false);
  const [publishing, setPublishing] = createSignal(false);
  const [publishingUpdate, setPublishingUpdate] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [downloadedName, setDownloadedName] = createSignal<string | null>(null);
  const [publishedDigest, setPublishedDigest] = createSignal<string | null>(null);
  const [computer, setComputer] = createSignal("");
  const nameId = createUniqueId();
  const descriptionId = createUniqueId();
  const computerId = createUniqueId();

  let generation = 0;
  onCleanup(() => {
    generation += 1;
  });

  // Read the file bytes and the Space's preview together: the bytes carry the
  // template for review, while the preview carries the scan findings and the
  // receiving Space's plugin states.
  createEffect(
    () => ({ file: props.reference.file, commands: props.commands }),
    ({ file }) => {
      const current = ++generation;
      setLoading(true);
      setLoadError(null);
      setTemplate(null);
      setPreview(null);
      setWarnings([]);
      setRawBlocked(false);
      setRevision(0);
      setConfirmedRevision(null);
      setActionError(null);
      setDownloadedName(null);
      setPublishedDigest(null);
      setWorking(false);
      setPublishing(false);
      setPublishingUpdate(false);
      setExcludedGuidelines(new Set<number>());
      setExcludedSkills(new Set<number>());
      setExcludedPlugins(new Set<string>());
      setSelectedPlugins(new Set<string>());
      setComputer("");
      void (async () => {
        try {
          const [bytes, checked] = await Promise.all([
            downloadBotTemplateBytes(file),
            previewBotTemplate(props.commands, file),
          ]);
          if (current !== generation) return;
          const parsed = parseBotTemplateBytes(bytes);
          if (parsed === null) {
            setLoadError(t("bot.template.drawer.loadFailed"));
            return;
          }
          setPreview(checked);
          setWarnings(checked.warnings);
          const blocked = checked.hard_blocked || hardTemplateWarnings(checked.warnings).length > 0;
          setRawBlocked(blocked);
          if (blocked) {
            // A hard-blocked scan hides every raw template field; only the
            // masked findings stay visible.
            setTemplate(null);
            setName("");
            setDescription("");
            setSelectedPlugins(new Set<string>());
            return;
          }
          setTemplate(parsed);
          setName(parsed.name);
          setDescription(parsed.description);
          setSelectedPlugins(
            new Set<string>(
              checked.plugins
                .filter((plugin) => plugin.state === "installed")
                .map((plugin) => plugin.plugin_id),
            ),
          );
        } catch (reason) {
          if (current !== generation) return;
          setLoadError(templateErrorText(reason));
        } finally {
          if (current === generation) setLoading(false);
        }
      })();
    },
  );

  const hardBlocked = () => rawBlocked() || hardTemplateWarnings(warnings()).length > 0;
  // Raw template contents render only after an unblocked preview loaded. A
  // hard-blocked preview keeps them out of the DOM and shows the masked
  // findings and blocked state alone.
  const visibleTemplate = () => (rawBlocked() ? null : template());
  const softWarnings = () => softTemplateWarnings(warnings());
  const link = () => props.templateLink ?? null;
  // The publish flow exists only for a draft on a deployment that serves public
  // links and whose shared status was read for this owner.
  const linkLoaded = () =>
    mode() === "draft" && props.publicPagesEnabled === true && link() !== null;
  const activeLink = () => {
    const current = link();
    return linkLoaded() && current !== null && templateLinkIsActive(current) ? current : null;
  };
  const publishedForDraft = () => {
    const current = activeLink();
    if (current === null) return false;
    const digest = publishedDigest();
    return (
      current.snapshot === props.reference.file || (digest !== null && current.snapshot === digest)
    );
  };
  // A draft with no live snapshot matching it: Publish when no active link
  // exists, Update link when an active link serves a different snapshot.
  const showPublish = () => linkLoaded() && !publishedForDraft();
  const revokedLink = () => {
    const current = link();
    return linkLoaded() && current !== null && templateLinkIsRevoked(current) ? current : null;
  };

  // Any edit invalidates the scan and any earlier confirmation: the download
  // flow uploads and exports again so the Space's scan is authoritative for the
  // exact template the User sees now.
  function markEdited(): void {
    setRevision((value) => value + 1);
    setConfirmedRevision(null);
    setActionError(null);
    setDownloadedName(null);
    if (mode() === "draft") setWarnings([]);
  }
  const instructionsOnly = () => preview()?.skills_instructions_only === true;
  const scripts = () => {
    const checked = preview();
    if (checked !== null) return checked.template.skill_scripts;
    const current = template();
    return current === null ? 0 : countTemplateScripts(current);
  };
  // A new Bot may use another Computer its owner operates, the way the New Bot
  // form offers them; the Space's default stays the empty choice.
  const machines = () =>
    (props.computers ?? []).filter(
      (known) => !known.space && computerIsOwnMachine(known) && isCurrentComputer(known),
    );
  const unavailableComputer = () =>
    computer() !== "" && !machines().some((known) => known.id === computer() && known.online);
  const nameMissing = () => name().trim() === "";

  const canSubmit = () => {
    if (loading() || working() || rawBlocked() || template() === null) return false;
    if (mode() === "import" && preview() === null) return false;
    if (nameMissing()) return false;
    if (hardBlocked()) return false;
    if (softWarnings().length > 0 && confirmedRevision() !== revision()) return false;
    if (mode() === "import" && unavailableComputer()) return false;
    return true;
  };

  function editedTemplate(): BotTemplate | null {
    const current = template();
    if (current === null) return null;
    return buildEditedBotTemplate(current, {
      name: name(),
      description: description(),
      excludedGuidelines: excludedGuidelines(),
      excludedSkills: excludedSkills(),
      excludedPlugins: excludedPlugins(),
    });
  }

  function selectedPluginIds(): string[] {
    const checked = preview();
    if (checked === null) return [];
    const chosen = selectedPlugins();
    return checked.plugins
      .filter(
        (plugin) =>
          chosen.has(plugin.plugin_id) &&
          (plugin.state === "installed" || (plugin.state === "available" && plugin.can_install)),
      )
      .map((plugin) => plugin.plugin_id);
  }

  async function runDownload(): Promise<void> {
    const current = editedTemplate();
    if (current === null || working()) return;
    const attemptRevision = revision();
    setWorking(true);
    setActionError(null);
    setDownloadedName(null);
    try {
      // The Space validates and scans the upload; the export answer's warnings
      // are the authoritative scan for this exact revision.
      const uploaded = await uploadBotTemplateBytes(serializeBotTemplate(current));
      const exported = await botTemplateExport(props.commands, {
        bot: props.bot,
        file: uploaded.file,
      });
      if (attemptRevision !== revision()) return;
      setWarnings(exported.warnings);
      if (hardTemplateWarnings(exported.warnings).length > 0) {
        setActionError(t("bot.template.warnings.hardBlocked"));
        return;
      }
      if (
        softTemplateWarnings(exported.warnings).length > 0 &&
        confirmedRevision() !== attemptRevision
      ) {
        // Show the new findings and wait for confirmation of this revision;
        // nothing downloads on this press.
        return;
      }
      const bytes = await downloadBotTemplateBytes(exported.file);
      saveBotTemplateFile(exported.file_name, bytes);
      setDownloadedName(exported.file_name);
    } catch (reason) {
      setActionError(templateErrorText(reason));
    } finally {
      setWorking(false);
    }
  }

  async function runPublish(): Promise<void> {
    const current = editedTemplate();
    if (current === null || working()) return;
    const attemptRevision = revision();
    setPublishingUpdate(activeLink() !== null);
    setWorking(true);
    setPublishing(true);
    setActionError(null);
    setDownloadedName(null);
    try {
      // The upload validates and scans the edited template; the export answer
      // is the authoritative scan for this exact revision before publishing.
      const uploaded = await uploadBotTemplateBytes(serializeBotTemplate(current));
      const exported = await botTemplateExport(props.commands, {
        bot: props.bot,
        file: uploaded.file,
      });
      if (attemptRevision !== revision()) return;
      setWarnings(exported.warnings);
      if (hardTemplateWarnings(exported.warnings).length > 0) {
        setActionError(t("bot.template.warnings.hardBlocked"));
        return;
      }
      if (
        softTemplateWarnings(exported.warnings).length > 0 &&
        confirmedRevision() !== attemptRevision
      ) {
        // Show the new findings and wait for confirmation of this revision;
        // nothing publishes on this press.
        return;
      }
      await botTemplatePublish(props.commands, { bot: props.bot, file: exported.file });
      // The publish answer names no URL: read the shared status again so the
      // drawer, the Card, and the Bot panel show the live link together.
      await props.onPublished?.();
      if (attemptRevision !== revision()) return;
      setPublishedDigest(exported.file);
    } catch (reason) {
      setActionError(templateErrorText(reason));
    } finally {
      setPublishing(false);
      setPublishingUpdate(false);
      setWorking(false);
    }
  }

  async function runImport(): Promise<void> {
    if (working() || preview() === null) return;
    setWorking(true);
    setActionError(null);
    try {
      const result = await botTemplateImport(props.commands, {
        file: props.reference.file,
        name: name().trim(),
        computer: computer() === "" ? undefined : computer(),
        plugins: selectedPluginIds(),
      });
      setWorking(false);
      props.onImported?.(result);
      props.onClose();
    } catch (reason) {
      setWorking(false);
      setActionError(templateErrorText(reason));
    }
  }

  function submit(): void {
    if (!canSubmit()) return;
    if (mode() === "import") void runImport();
    else if (showPublish()) void runPublish();
    else void runDownload();
  }

  const title = () =>
    mode() === "import"
      ? t("bot.template.drawer.importTitle")
      : t("bot.template.drawer.draftTitle");
  const confirmLabel = () => {
    if (mode() === "import") {
      return working() ? t("bot.template.drawer.importing") : t("bot.template.drawer.importAction");
    }
    if (publishing()) {
      return publishingUpdate()
        ? t("bot.template.drawer.updating")
        : t("bot.template.drawer.publishing");
    }
    if (showPublish()) {
      return activeLink() !== null
        ? t("bot.template.card.updateLink")
        : t("bot.template.card.publish");
    }
    return working() ? t("bot.template.drawer.downloading") : t("bot.template.card.download");
  };

  return (
    <DialogShell
      title={title()}
      closeLabel={t("common.close")}
      size="lg"
      class="bot-template-drawer"
      bodyClass="bot-template-drawer__body"
      busy={working()}
      onClose={props.onClose}
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
      footer={{
        cancel: { label: t("common.close"), onClick: props.onClose, disabled: working() },
        confirm: { label: confirmLabel(), disabled: !canSubmit() },
      }}
    >
      <Show when={loading()}>
        <p class="bot-template-drawer__status" role="status">
          {t("bot.template.drawer.loading")}
        </p>
      </Show>
      <Show when={loadError()}>
        {(message) => (
          <p class="field__error" role="alert">
            {message()}
          </p>
        )}
      </Show>
      <Show when={rawBlocked()}>
        <BotTemplateWarnings warnings={warnings()} hardBlocked={true} />
      </Show>
      <Show when={mode() === "draft" && linkLoaded()}>
        <Show when={activeLink()}>
          {(current) => (
            <section class="bot-template-drawer__link" data-template-link="active">
              <h3 class="bot-template-drawer__link-title">{t("bot.template.link.title")}</h3>
              <BotTemplateLink url={current().url ?? ""} publishedAt={current().published_at} />
            </section>
          )}
        </Show>
        <Show when={revokedLink()}>
          <section
            class="bot-template-drawer__link bot-template-drawer__link--revoked"
            data-template-link="revoked"
          >
            <h3 class="bot-template-drawer__link-title">{t("bot.template.link.title")}</h3>
            <p class="bot-template-drawer__link-status">{t("bot.template.link.revoked")}</p>
            <p class="bot-template-drawer__hint">{t("bot.template.link.revokedHint")}</p>
          </section>
        </Show>
        <Show when={showPublish()}>
          <p class="bot-template-drawer__hint" data-template-publish-hint>
            {activeLink() !== null
              ? t("bot.template.drawer.updateHint")
              : t("bot.template.drawer.publishHint")}
          </p>
        </Show>
      </Show>
      <Show when={visibleTemplate()}>
        {(current) => (
          <>
            <Show when={mode() === "draft"}>
              <p class="bot-template-drawer__hint">{t("bot.template.drawer.excludeHint")}</p>
            </Show>
            <Field
              forId={nameId}
              label={t("setup.bot.name")}
              error={nameMissing() ? t("bots.new.nameRequired") : undefined}
            >
              <Input
                id={nameId}
                name="template_name"
                type="text"
                maxlength={120}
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
                maxlength={280}
                value={description()}
                readonly={mode() === "import"}
                disabled={working()}
                onInput={(event) => {
                  if (mode() === "draft") {
                    setDescription(event.currentTarget.value);
                    markEdited();
                  }
                }}
              />
            </Field>
            <Show when={mode() === "import"}>
              <Show when={machines().length > 0 || computer() !== ""}>
                <Field
                  forId={computerId}
                  label={t("bots.new.computer")}
                  error={unavailableComputer() ? t("bots.new.computer.offline") : undefined}
                >
                  <Select
                    id={computerId}
                    name="template_computer"
                    value={computer()}
                    disabled={working()}
                    onChange={(event) => setComputer(event.currentTarget.value)}
                  >
                    <option value="">{t("computer.space")}</option>
                    <For each={machines()}>
                      {(known) => (
                        <option value={known.id} disabled={!known.online}>
                          {computerLabel(known, props.computers ?? [])}
                        </option>
                      )}
                    </For>
                  </Select>
                </Field>
              </Show>
            </Show>
            <BotTemplateScriptWarning count={scripts()} />
            <Show when={instructionsOnly()}>
              <BotTemplateInstructionsOnlyNote />
            </Show>
            <BotTemplateSections
              template={current()}
              excludedGuidelines={excludedGuidelines()}
              excludedSkills={excludedSkills()}
              onToggleGuideline={
                mode() === "draft"
                  ? (index, checked) => {
                      setExcludedGuidelines((set) => toggleKey(set, index, checked));
                      markEdited();
                    }
                  : undefined
              }
              onToggleSkill={
                mode() === "draft"
                  ? (index, checked) => {
                      setExcludedSkills((set) => toggleKey(set, index, checked));
                      markEdited();
                    }
                  : undefined
              }
              disabled={working()}
            />
            <Show when={mode() === "draft"}>
              <BotTemplateRecommendedPlugins
                plugins={current().recommended_plugins ?? []}
                excluded={excludedPlugins()}
                onToggle={(pluginId, checked) => {
                  setExcludedPlugins((set) => toggleKey(set, pluginId, checked));
                  markEdited();
                }}
                disabled={working()}
              />
            </Show>
            <Show when={mode() === "import" ? preview() : null}>
              {(checked) => (
                <BotTemplateImportPlugins
                  plugins={checked().plugins}
                  canInstallPlugins={checked().can_install_plugins}
                  selected={selectedPlugins()}
                  onToggle={(pluginId, checked) => {
                    setSelectedPlugins((set) => toggleSelected(set, pluginId, checked));
                    markEdited();
                  }}
                  disabled={working()}
                />
              )}
            </Show>
            <BotTemplateWarnings warnings={warnings()} hardBlocked={hardBlocked()} />
            <Show when={softWarnings().length > 0}>
              <Checkbox
                class="bot-template-drawer__confirm"
                name="template_confirm"
                checked={confirmedRevision() === revision()}
                disabled={working()}
                onChange={(checked) => setConfirmedRevision(checked ? revision() : null)}
              >
                <span>{t("bot.template.warnings.confirm")}</span>
              </Checkbox>
            </Show>
            <Show when={mode() === "draft" && showPublish()}>
              <div class="bot-template-drawer__secondary">
                <Button
                  variant="quiet"
                  size="sm"
                  icon="download"
                  disabled={!canSubmit()}
                  onClick={() => void runDownload()}
                >
                  {working() && !publishing()
                    ? t("bot.template.drawer.downloading")
                    : t("bot.template.card.download")}
                </Button>
              </div>
            </Show>
            <Show when={actionError()}>
              {(message) => (
                <p class="field__error" role="alert" data-template-action-error>
                  {message()}
                </p>
              )}
            </Show>
            <Show when={downloadedName()}>
              {(fileName) => (
                <p class="bot-template-drawer__done" role="status">
                  {t("bot.template.drawer.downloaded", { name: fileName() })}
                </p>
              )}
            </Show>
            <Show when={publishedDigest() !== null && activeLink() !== null}>
              <p class="bot-template-drawer__done" role="status" data-template-published>
                {t("bot.template.drawer.published")}
              </p>
            </Show>
          </>
        )}
      </Show>
    </DialogShell>
  );
}
