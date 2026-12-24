// The receiving User's compact review of an imported `.neha-bot` file: the
// Bot's actual identity with one name control, the Computer that runs it, the
// template contents and script source to inspect, plugin choices, the source
// line with Replace, and the scan findings that need consent. Shared by the
// New Bot dialog and the Chat template drawer; the caller owns loading,
// previewing, creating, and the dialog chrome.

import { createUniqueId, For, Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import Disclosure from "@/shared/ui/Disclosure";
import { Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import {
  type BotTemplate,
  type BotTemplatePluginStatus,
  type BotTemplatePreviewResult,
  hardTemplateWarnings,
  MAX_TEMPLATE_NAME_CHARS,
  pluginSelectable,
  softTemplateWarnings,
  templateContents,
} from "../model/botTemplate";
import { computerLabel, newBotComputers } from "../model/computer";
import {
  BotTemplateImportPlugins,
  BotTemplateInstructionsOnlyNote,
  BotTemplateScriptWarning,
  BotTemplateSections,
  BotTemplateWarnings,
} from "./BotTemplateDetails";
import "./BotTemplateImportReview.css";

export interface BotTemplateImportReviewProps {
  /** The parsed template, or null when the preview is blocked or unreadable. */
  template: BotTemplate | null;
  /** The receiving Space's preview: plugin states, scan findings, script counts. */
  preview: BotTemplatePreviewResult;
  /** The digest the preview must be for; a mismatch hides every template field. */
  file: string;
  name: string;
  onNameChange: (name: string) => void;
  computers: Computer[];
  computer: string;
  onComputerChange: (computer: string) => void;
  selectedPlugins: ReadonlySet<string>;
  onTogglePlugin: (pluginId: string, checked: boolean) => void;
  confirmed: boolean;
  onConfirmedChange: (checked: boolean) => void;
  disabled: boolean;
  /** The source line shown under the review, with Replace when a picker exists. */
  originName?: string;
  onReplace?: () => void;
  /** Form control names, kept per caller (New Bot and the review drawer differ). */
  nameInputName?: string;
  computerSelectName?: string;
  /**
   * The New Bot import page: a larger picture, a visible Name label, the
   * Description and Instructions read out as their own sections, and no
   * default-Computer row when there is nothing to choose. The Chat drawer
   * keeps its compact review.
   */
  newBot?: boolean;
}

function pluginName(plugin: BotTemplatePluginStatus): string {
  const named = plugin.name.trim();
  return named === "" ? plugin.plugin_id : named;
}

export function BotTemplateImportReview(props: BotTemplateImportReviewProps) {
  const nameId = createUniqueId();
  const nameErrorId = createUniqueId();
  const computerId = createUniqueId();
  const computerHintId = createUniqueId();

  const template = () => props.template;
  const stale = () => props.preview.file !== props.file;
  const hardHits = () => hardTemplateWarnings(props.preview.warnings);
  const softHits = () => softTemplateWarnings(props.preview.warnings);
  const hardBlocked = () => props.preview.hard_blocked || hardHits().length > 0;
  // A blocked, unreadable, or stale preview keeps every raw template field out
  // of the DOM and leaves only the findings and source line.
  const blocked = () => stale() || template() === null || hardBlocked();
  const nameMissing = () => props.name.trim() === "";

  const machines = () => newBotComputers(props.computers);
  const offlineHint = () =>
    machines().some((known) => !known.online) ? t("bots.new.computer.offline") : undefined;
  // A chosen Computer stays visible even when it goes offline or is no longer
  // paired, so the reader can switch back to the Space Computer.
  const showComputer = () => machines().length > 0 || props.computer !== "";

  const pluginSummary = () => {
    const selected = props.selectedPlugins;
    const names = props.preview.plugins
      .filter((plugin) => selected.has(plugin.plugin_id) && pluginSelectable(plugin))
      .map(pluginName);
    return names.length === 0 ? t("bot.receiveCopy.plugins.none") : names.join(", ");
  };

  const scriptCount = () => props.preview.template.skill_scripts;
  // Guidelines, starters, skills, and setup notes are what remains in the
  // details fold once the New Bot page reads Instructions above it.
  const hasOtherContents = () => {
    const current = template();
    if (current === null) return false;
    return (
      (current.guidelines?.length ?? 0) +
        (current.starter_prompts?.length ?? 0) +
        (current.skills?.length ?? 0) +
        (current.setup_notes?.length ?? 0) >
      0
    );
  };
  const scripts = () =>
    (template()?.skills ?? []).flatMap((skill) =>
      (skill.scripts ?? []).map((script) => ({
        skill: skill.name,
        name: script.name,
        content: script.content,
      })),
    );

  const originLabel = () => props.originName?.trim() || "";
  const hasOrigin = () => originLabel() !== "" || props.onReplace !== undefined;

  const identity = () => {
    const current = template();
    if (current === null) return null;
    return (
      <div class="bot-import-review__identity">
        <BotAvatar
          name={props.name.trim() || current.name}
          picture={current.picture}
          size="lg"
          class="bot-import-review__avatar"
        />
        <div class="bot-import-review__identity-body">
          <label
            class={props.newBot ? "bot-import-review__name-field" : "bot-import-review__name"}
            for={nameId}
          >
            <span class={props.newBot === true ? "field__label" : "sr-only"}>
              {t("setup.bot.name")}
            </span>
            <Input
              id={nameId}
              name={props.nameInputName ?? "template_name"}
              type="text"
              maxlength={MAX_TEMPLATE_NAME_CHARS}
              value={props.name}
              disabled={props.disabled}
              ariaInvalid={nameMissing()}
              ariaDescribedBy={nameMissing() ? nameErrorId : undefined}
              onInput={(event) => props.onNameChange(event.currentTarget.value)}
            />
            <Show when={!props.newBot}>
              <Icon name="edit" size="sm" />
            </Show>
          </label>
          <Show when={nameMissing()}>
            <p class="field__error" id={nameErrorId} role="alert">
              {t("bots.new.nameRequired")}
            </p>
          </Show>
          <Show when={current.description.trim() !== "" && props.newBot !== true}>
            <p class="bot-import-review__description">{current.description}</p>
          </Show>
        </div>
      </div>
    );
  };

  // The New Bot page shows the description and instructions before the
  // collapsible details. Chat keeps the compact review.
  const readout = (label: string, text: string | null | undefined) => (
    <Show when={props.newBot === true && (text ?? "").trim() !== ""}>
      <section class="bot-import-review__readout">
        <h3 class="bot-import-review__readout-label">{label}</h3>
        <p class="bot-import-review__readout-text">{text}</p>
      </section>
    </Show>
  );

  const computerRow = () => (
    <div class="field bot-import-review__row bot-import-review__computer">
      <Show
        when={showComputer()}
        fallback={
          <>
            <span class="field__label bot-import-review__row-label">
              <Icon name="monitor" size="sm" />
              {t("bots.new.computer")}
            </span>
            <span class="bot-import-review__fold-meta">{t("computer.space")}</span>
          </>
        }
      >
        <label class="field__label bot-import-review__row-label" for={computerId}>
          <Icon name="monitor" size="sm" />
          <span>{t("bots.new.computer")}</span>
        </label>
        <Select
          id={computerId}
          name={props.computerSelectName ?? "template_computer"}
          class="bot-import-review__computer-select"
          value={props.computer}
          disabled={props.disabled}
          ariaDescribedBy={offlineHint() ? computerHintId : undefined}
          onChange={(event) => props.onComputerChange(event.currentTarget.value)}
        >
          <option value="">{t("computer.space")}</option>
          <Show
            when={props.computer !== "" && !machines().some((known) => known.id === props.computer)}
          >
            <option disabled value={props.computer}>
              {t("settings.computers.status.notPaired")}
            </option>
          </Show>
          <For each={machines()}>
            {(known) => (
              <option value={known.id} disabled={!known.online}>
                {computerLabel(known, props.computers)}
              </option>
            )}
          </For>
        </Select>
        <Show when={offlineHint()}>
          {(hint) => (
            <span class="field__hint" id={computerHintId}>
              {hint()}
            </span>
          )}
        </Show>
      </Show>
    </div>
  );

  const rows = () => {
    const current = template();
    if (current === null) return null;
    return (
      <div class="bot-import-review__rows">
        <Show when={props.newBot !== true || showComputer()}>{computerRow()}</Show>
        {/* The New Bot page reads Instructions above; its details fold only
            exists when there is something else to read. */}
        <Show when={props.newBot !== true || hasOtherContents()}>
          <Disclosure
            class="bot-import-review__fold bot-import-review__contents"
            summaryClass="bot-import-review__fold-trigger"
            summary={
              <span class="bot-import-review__fold-line">
                <Icon name="layers" size="sm" />
                <span class="bot-import-review__fold-label">{t("bot.receiveCopy.contents")}</span>
                <span class="bot-import-review__fold-meta">
                  {templateContents(props.preview.template)}
                </span>
              </span>
            }
          >
            <div class="bot-import-review__fold-body">
              <BotTemplateSections
                template={current}
                disabled={props.disabled}
                showScripts={false}
                hideInstructions={props.newBot === true}
              />
            </div>
          </Disclosure>
        </Show>
        <Show when={scriptCount() > 0}>
          <Disclosure
            class="bot-import-review__fold bot-import-review__scripts-fold"
            summaryClass="bot-import-review__fold-trigger"
            summary={
              <span class="bot-import-review__fold-line">
                <Icon name="terminal" size="sm" />
                <span class="bot-import-review__fold-label">
                  {scriptCount() === 1
                    ? t("bot.receiveCopy.scripts.one")
                    : t("bot.receiveCopy.scripts.many", { count: scriptCount() })}
                </span>
                <span class="bot-import-review__fold-meta">
                  {t("bot.receiveCopy.scripts.notRun")}
                </span>
              </span>
            }
          >
            <div class="bot-import-review__fold-body bot-import-review__scripts-body">
              <BotTemplateScriptWarning count={scriptCount()} />
              <For each={scripts()}>
                {(script) => (
                  <div class="bot-import-review__script">
                    <span class="bot-import-review__script-name">
                      {script.skill} / {script.name}
                    </span>
                    <pre class="bot-import-review__code">{script.content}</pre>
                  </div>
                )}
              </For>
            </div>
          </Disclosure>
        </Show>
        <Show when={props.preview.plugins.length > 0}>
          <Disclosure
            class="bot-import-review__fold bot-import-review__plugins-fold"
            summaryClass="bot-import-review__fold-trigger"
            defaultOpen={props.newBot === true}
            summary={
              <span class="bot-import-review__fold-line">
                <Icon name="extension" size="sm" />
                <span class="bot-import-review__fold-label">{t("bot.receiveCopy.plugins")}</span>
                <span class="bot-import-review__fold-meta">{pluginSummary()}</span>
              </span>
            }
          >
            <div class="bot-import-review__fold-body bot-import-review__plugins-body">
              <BotTemplateImportPlugins
                plugins={props.preview.plugins}
                canInstallPlugins={props.preview.can_install_plugins}
                selected={props.selectedPlugins}
                onToggle={props.onTogglePlugin}
                disabled={props.disabled}
                hideTitle
              />
            </div>
          </Disclosure>
        </Show>
      </div>
    );
  };

  const originRow = () => (
    <Show when={hasOrigin()}>
      <div class="bot-import-review__origin">
        <Icon name="file" size="sm" />
        <span class="bot-import-review__origin-name" title={props.originName ?? undefined}>
          {originLabel()}
        </span>
        <Show when={props.onReplace}>
          <Button
            variant="link"
            size="sm"
            class="bot-import-review__replace"
            ariaLabel={t("bot.receiveCopy.replaceFile")}
            disabled={props.disabled}
            onClick={() => props.onReplace?.()}
          >
            {t("bot.receiveCopy.replace")}
          </Button>
        </Show>
      </div>
    </Show>
  );

  return (
    <div
      class={["bot-import-review", props.newBot === true ? "bot-import-review--new-bot" : ""]
        .filter(Boolean)
        .join(" ")}
    >
      <Show when={blocked()}>
        <Show
          when={!stale() && hardBlocked()}
          fallback={
            <p class="bot-import-review__blocked-note" role="alert">
              {t("bot.receiveCopy.blocked.generic")}
            </p>
          }
        >
          <BotTemplateWarnings
            warnings={props.preview.warnings}
            hardBlocked={true}
            mode="receive"
          />
        </Show>
      </Show>
      <Show when={!blocked()}>
        {identity()}
        {readout(t("bots.new.description.label"), template()?.description)}
        {readout(t("bot.template.section.instructions"), template()?.instructions)}
        {rows()}
        <Show when={props.preview.skills_instructions_only}>
          <div class="bot-import-review__note">
            <BotTemplateInstructionsOnlyNote />
          </div>
        </Show>
      </Show>
      {originRow()}
      <Show when={!blocked() && softHits().length > 0}>
        <div class="bot-import-review__warnings">
          <BotTemplateWarnings warnings={props.preview.warnings} mode="receive" />
          <Checkbox
            class="bot-import-review__confirm"
            name="template_confirm"
            checked={props.confirmed}
            disabled={props.disabled}
            onChange={props.onConfirmedChange}
          >
            <span>{t("bot.template.warnings.confirm")}</span>
          </Checkbox>
        </div>
      </Show>
    </div>
  );
}

export default BotTemplateImportReview;
