// The template Card's dialog. A draft Card opens the compact draft review
// shared with the Share sheet's copy pane; an import Card opens the compact
// receiver review shared with New Bot. The Space validates and scans every
// upload, export, and import; this dialog only holds the reader's choices.

import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import type { BotTemplateStatusResult, Commands, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import DialogShell from "@/shared/ui/DialogShell";
import {
  type BotTemplate,
  type BotTemplateCardReference,
  type BotTemplateCardStatus,
  type BotTemplateImportResult,
  type BotTemplatePreviewResult,
  botTemplateImport,
  downloadBotTemplateBytes,
  hardTemplateWarnings,
  installedTemplatePlugins,
  parseBotTemplateBytes,
  previewBotTemplate,
  selectedTemplatePluginIds,
  softTemplateWarnings,
  type TemplateSecretHit,
  templateErrorText,
  templateLinkIsActive,
  unavailableTemplatePluginNames,
} from "../model/botTemplate";
import { newBotComputerAvailable, newBotComputers } from "../model/computer";
import BotTemplateDraftReview from "./BotTemplateDraftReview";
import BotTemplateImportReview from "./BotTemplateImportReview";
import "./BotTemplateDrawer.css";

// The template review surface. In a draft, the owner reviews and edits the
// newest or a superseded draft before saving the `.neha-bot` the Space
// re-validated. In import mode, the same contents are read-only while the
// name override, Computer, and plugin choices are made before the Space
// creates the new Bot.
export interface BotTemplateDrawerProps {
  reference: BotTemplateCardReference;
  // The Bot whose draft this is; `bot_template_export` checks ownership.
  bot: string;
  commands: Commands;
  // The receiver's own Computers, so a new Bot may land on another one.
  computers?: Computer[];
  // Whether the Space serves public template links. A Local or non-serving
  // Space keeps only the offline save action.
  publicPagesEnabled?: boolean;
  // The owner's shared link status for this Bot; null when it is not loaded
  // or this reader is not the owner.
  templateLink?: BotTemplateStatusResult | null;
  // The Card's status when opened from a Chat Card; published, replaced, and
  // revoked Cards open as Copy details rather than Share a copy.
  cardStatus?: BotTemplateCardStatus;
  // Re-reads the shared link status after a publish.
  onPublished?: () => Promise<void> | void;
  onClose: () => void;
  onImported?: (result: BotTemplateImportResult) => void;
  onSkippedPlugins?: (botId: string, plugins: readonly string[]) => void;
}

interface LoadedDraft {
  template: BotTemplate | null;
  warnings: TemplateSecretHit[];
  hardBlocked: boolean;
  instructionsOnly: boolean;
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
  const [draft, setDraft] = createSignal<LoadedDraft | null>(null);
  const [template, setTemplate] = createSignal<BotTemplate | null>(null);
  const [preview, setPreview] = createSignal<BotTemplatePreviewResult | null>(null);
  const [name, setName] = createSignal("");
  const [computer, setComputer] = createSignal("");
  const [selectedPlugins, setSelectedPlugins] = createSignal<ReadonlySet<string>>(
    new Set<string>(),
  );
  const [confirmed, setConfirmed] = createSignal(false);
  const [working, setWorking] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  let generation = 0;
  onCleanup(() => {
    generation += 1;
  });

  createEffect(
    () => ({
      mode: props.reference.mode,
      file: props.reference.file,
      commands: props.commands,
    }),
    ({ mode: currentMode, file, commands }) => {
      const current = ++generation;
      setLoading(true);
      setLoadError(null);
      setDraft(null);
      setTemplate(null);
      setPreview(null);
      setName("");
      setComputer("");
      setSelectedPlugins(new Set<string>());
      setConfirmed(false);
      setWorking(false);
      setActionError(null);
      void (async () => {
        try {
          // Read the file bytes and the Space's preview together: the bytes
          // carry the template for review, while the preview carries the scan
          // findings and the receiving Space's plugin states.
          const [bytes, checked] = await Promise.all([
            downloadBotTemplateBytes(file),
            previewBotTemplate(commands, file),
          ]);
          if (current !== generation) return;
          if (checked.file !== file) {
            setLoadError(t("bot.template.drawer.loadFailed"));
            return;
          }
          const parsed = parseBotTemplateBytes(bytes);
          if (parsed === null) {
            setLoadError(t("bot.template.drawer.loadFailed"));
            return;
          }
          const blocked = checked.hard_blocked || hardTemplateWarnings(checked.warnings).length > 0;
          if (currentMode === "draft") {
            // A hard-blocked scan hides every raw template field; only the
            // masked findings stay visible.
            setDraft({
              template: blocked ? null : parsed,
              warnings: checked.warnings,
              hardBlocked: blocked,
              instructionsOnly: checked.skills_instructions_only,
            });
            return;
          }
          setPreview(checked);
          if (blocked) {
            setTemplate(null);
            setName("");
            setSelectedPlugins(new Set<string>());
            return;
          }
          setTemplate(parsed);
          setName(parsed.name);
          setSelectedPlugins(installedTemplatePlugins(checked));
        } catch (reason) {
          if (current !== generation) return;
          setLoadError(templateErrorText(reason));
        } finally {
          if (current === generation) setLoading(false);
        }
      })();
    },
  );

  const warnings = () => preview()?.warnings ?? [];
  const softWarnings = () => softTemplateWarnings(warnings());
  const rawBlocked = () => {
    const checked = preview();
    return (
      checked !== null && (checked.hard_blocked || hardTemplateWarnings(warnings()).length > 0)
    );
  };
  const canImport = () => {
    if (
      loading() ||
      working() ||
      rawBlocked() ||
      template() === null ||
      preview()?.file !== props.reference.file
    ) {
      return false;
    }
    if (name().trim() === "") return false;
    if (softWarnings().length > 0 && !confirmed()) return false;
    return newBotComputerAvailable(newBotComputers(props.computers ?? []), computer());
  };

  function markEdited(): void {
    setConfirmed(false);
    setActionError(null);
  }

  async function runImport(): Promise<void> {
    const checked = preview();
    if (checked === null || !canImport()) return;
    const attempt = generation;
    const commands = props.commands;
    const onImported = props.onImported;
    const onClose = props.onClose;
    setWorking(true);
    setActionError(null);
    try {
      const result = await botTemplateImport(commands, {
        file: checked.file,
        name: name().trim(),
        computer: computer() === "" ? undefined : computer(),
        plugins: selectedTemplatePluginIds(checked, selectedPlugins()),
      });
      if (attempt !== generation) return;
      setWorking(false);
      const skipped = unavailableTemplatePluginNames(checked, result.skipped_plugins);
      if (skipped.length > 0) props.onSkippedPlugins?.(result.bot, skipped);
      onImported?.(result);
      onClose();
    } catch (reason) {
      if (attempt !== generation) return;
      setWorking(false);
      setActionError(templateErrorText(reason));
    }
  }

  const draftDialogTitle = () => {
    if (
      props.cardStatus === "published" ||
      props.cardStatus === "replaced" ||
      props.cardStatus === "revoked"
    ) {
      return t("bot.template.drawer.detailsTitle");
    }
    const link = props.templateLink ?? null;
    if (link !== null && templateLinkIsActive(link) && link.snapshot === props.reference.file) {
      return t("bot.template.drawer.detailsTitle");
    }
    return t("bot.template.drawer.draftTitle");
  };

  return (
    <Show
      when={mode() === "import"}
      fallback={
        <DialogShell
          title={draftDialogTitle()}
          closeLabel={t("common.close")}
          size="lg"
          class="bot-template-drawer"
          busy={working()}
          rawBody
          onClose={props.onClose}
        >
          <Show when={draft()}>
            {(loaded) => (
              <BotTemplateDraftReview
                bot={props.bot}
                commands={props.commands}
                template={loaded().template}
                warnings={loaded().warnings}
                hardBlocked={loaded().hardBlocked}
                instructionsOnly={loaded().instructionsOnly}
                picture={props.reference.summary.picture}
                onBusyChange={setWorking}
                file={props.reference.file}
                publicPagesEnabled={props.publicPagesEnabled}
                templateLink={props.templateLink}
                onPublished={props.onPublished}
              />
            )}
          </Show>
          <Show when={draft() === null}>
            <div class="dialog__body bot-template-drawer__body">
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
            </div>
          </Show>
        </DialogShell>
      }
    >
      <DialogShell
        title={t("bot.template.drawer.importTitle")}
        closeLabel={t("common.close")}
        size="lg"
        class="bot-template-drawer"
        busy={working()}
        onClose={props.onClose}
        onSubmit={(event) => {
          event.preventDefault();
          void runImport();
        }}
        footer={{
          cancel: { label: t("common.close"), onClick: props.onClose, disabled: working() },
          confirm: {
            label: working()
              ? t("bot.template.drawer.importing")
              : t("bot.template.drawer.importAction"),
            disabled: !canImport(),
          },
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
        <Show when={preview()}>
          {(checked) => (
            <BotTemplateImportReview
              template={template()}
              preview={checked()}
              file={props.reference.file}
              name={name()}
              onNameChange={(value) => {
                setName(value);
                markEdited();
              }}
              computers={props.computers ?? []}
              computer={computer()}
              onComputerChange={(value) => {
                setComputer(value);
                markEdited();
              }}
              selectedPlugins={selectedPlugins()}
              onTogglePlugin={(pluginId, value) => {
                setSelectedPlugins((set) => toggleSelected(set, pluginId, value));
                markEdited();
              }}
              confirmed={confirmed()}
              onConfirmedChange={setConfirmed}
              disabled={working()}
            />
          )}
        </Show>
        <Show when={actionError()}>
          {(message) => (
            <p class="field__error" role="alert" data-template-action-error>
              {message()}
            </p>
          )}
        </Show>
      </DialogShell>
    </Show>
  );
}
