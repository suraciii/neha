// The template's readable contents, shared by the review drawer and the New Bot
// import preview: instructions, guidelines, starter prompts, skills with their
// source, recommended plugins, setup notes, and the secret-scan findings. The
// caller owns what may be changed (checkboxes) and where the primary action is.

import { For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Badge from "@/shared/ui/Badge";
import Checkbox from "@/shared/ui/Checkbox";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import {
  type BotTemplate,
  type BotTemplatePlugin,
  type BotTemplatePluginStatus,
  hardTemplateWarnings,
  pluginSelectable,
  softTemplateWarnings,
  type TemplateSecretHit,
} from "../model/botTemplate";
import "./BotTemplateDetails.css";

export interface BotTemplateSectionsProps {
  template: BotTemplate;
  excludedGuidelines?: ReadonlySet<number>;
  excludedSkills?: ReadonlySet<number>;
  onToggleGuideline?: (index: number, checked: boolean) => void;
  onToggleSkill?: (index: number, checked: boolean) => void;
  /** Keep skill scripts out of the skill folds when a separate script review shows them. */
  showScripts?: boolean;
  /** Leave the Instructions out when the caller reads them above the fold. */
  hideInstructions?: boolean;
  disabled?: boolean;
}

// The template's text sections. When the caller passes a toggle the guideline
// and skill rows carry a checkbox; without one they read as plain text, as in
// the import preview where only plugin choices apply.
export function BotTemplateSections(props: BotTemplateSectionsProps) {
  const guidelines = () => props.template.guidelines ?? [];
  const starters = () => props.template.starter_prompts ?? [];
  const skills = () => props.template.skills ?? [];
  const notes = () => props.template.setup_notes ?? [];
  const instructions = () => {
    const text = props.template.instructions ?? "";
    return text.trim() === "" ? null : text;
  };
  return (
    <div class="bot-template-sections">
      <Show when={props.hideInstructions !== true}>
        <section class="bot-template-section">
          <h3 class="bot-template-section__title">{t("bot.template.section.instructions")}</h3>
          <Show
            when={instructions()}
            fallback={<p class="bot-template-section__empty">{t("bot.template.section.none")}</p>}
          >
            {(text) => <p class="bot-template-section__text">{text()}</p>}
          </Show>
        </section>
      </Show>

      <Show when={guidelines().length > 0}>
        <section class="bot-template-section">
          <h3 class="bot-template-section__title">{t("bot.template.section.guidelines")}</h3>
          <ul class="bot-template-section__list">
            <For each={guidelines()}>
              {(line, index) => (
                <li class="bot-template-section__item">
                  <Show
                    when={props.onToggleGuideline}
                    fallback={<p class="bot-template-section__text">{line}</p>}
                  >
                    <Checkbox
                      class="bot-template-section__check"
                      name={`template_guideline_${index()}`}
                      checked={!props.excludedGuidelines?.has(index())}
                      disabled={props.disabled}
                      onChange={(checked) => props.onToggleGuideline?.(index(), checked)}
                    >
                      <span class="bot-template-section__text">{line}</span>
                    </Checkbox>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </section>
      </Show>

      <Show when={starters().length > 0}>
        <section class="bot-template-section">
          <h3 class="bot-template-section__title">{t("bot.template.section.starters")}</h3>
          <ul class="bot-template-section__list">
            <For each={starters()}>
              {(prompt) => (
                <li class="bot-template-section__item">
                  <p class="bot-template-section__text">{prompt}</p>
                </li>
              )}
            </For>
          </ul>
        </section>
      </Show>

      <Show when={skills().length > 0}>
        <section class="bot-template-section">
          <h3 class="bot-template-section__title">{t("bot.template.section.skills")}</h3>
          <ul class="bot-template-section__list">
            <For each={skills()}>
              {(skill, index) => (
                <li class="bot-template-skill">
                  <Show
                    when={props.onToggleSkill}
                    fallback={
                      <div class="bot-template-skill__summary">
                        <span class="bot-template-skill__name">{skill.name}</span>
                        <span class="bot-template-skill__description">{skill.description}</span>
                      </div>
                    }
                  >
                    <Checkbox
                      class="bot-template-section__check"
                      name={`template_skill_${index()}`}
                      checked={!props.excludedSkills?.has(index())}
                      disabled={props.disabled}
                      onChange={(checked) => props.onToggleSkill?.(index(), checked)}
                    >
                      <span class="bot-template-skill__summary">
                        <span class="bot-template-skill__name">{skill.name}</span>
                        <span class="bot-template-skill__description">{skill.description}</span>
                      </span>
                    </Checkbox>
                  </Show>
                  <Disclosure
                    title={t("bot.template.drawer.skill.open", { name: skill.name })}
                    class="bot-template-skill__details"
                  >
                    <div class="bot-template-skill__body">
                      <p class="bot-template-section__text">{skill.body}</p>
                      <Show when={(skill.references?.length ?? 0) > 0}>
                        <h4 class="bot-template-skill__sub">
                          {t("bot.template.drawer.skill.references", {
                            count: skill.references?.length ?? 0,
                          })}
                        </h4>
                        <For each={skill.references ?? []}>
                          {(reference) => (
                            <div class="bot-template-skill__file">
                              <span class="bot-template-skill__file-name">{reference.name}</span>
                              <pre class="bot-template-skill__code">{reference.content}</pre>
                            </div>
                          )}
                        </For>
                      </Show>
                      <Show when={props.showScripts !== false && (skill.scripts?.length ?? 0) > 0}>
                        <h4 class="bot-template-skill__sub">
                          {t("bot.template.drawer.skill.scripts", {
                            count: skill.scripts?.length ?? 0,
                          })}
                        </h4>
                        <p class="bot-template-skill__warning" role="note">
                          <Icon name="alert" size="sm" />
                          <span>{t("bot.template.drawer.skill.scriptsWarning")}</span>
                        </p>
                        <For each={skill.scripts ?? []}>
                          {(script) => (
                            <div class="bot-template-skill__file">
                              <span class="bot-template-skill__file-name">{script.name}</span>
                              <pre class="bot-template-skill__code">{script.content}</pre>
                            </div>
                          )}
                        </For>
                      </Show>
                    </div>
                  </Disclosure>
                </li>
              )}
            </For>
          </ul>
        </section>
      </Show>

      <Show when={notes().length > 0}>
        <section class="bot-template-section">
          <h3 class="bot-template-section__title">{t("bot.template.section.setupNotes")}</h3>
          <ul class="bot-template-section__list">
            <For each={notes()}>
              {(note) => (
                <li class="bot-template-section__item">
                  <p class="bot-template-section__text">{note}</p>
                </li>
              )}
            </For>
          </ul>
        </section>
      </Show>
    </div>
  );
}

export interface BotTemplateRecommendedPluginsProps {
  plugins: BotTemplatePlugin[];
  excluded: ReadonlySet<string>;
  onToggle: (pluginId: string, checked: boolean) => void;
  disabled?: boolean;
}

// The draft's recommended plugins, each checkable so the reviewer can leave a
// plugin out of the shared template. Installing one is never part of a draft.
export function BotTemplateRecommendedPlugins(props: BotTemplateRecommendedPluginsProps) {
  return (
    <Show when={props.plugins.length > 0}>
      <section class="bot-template-section">
        <h3 class="bot-template-section__title">{t("bot.template.section.plugins")}</h3>
        <ul class="bot-template-section__list">
          <For each={props.plugins}>
            {(plugin) => (
              <li class="bot-template-section__item">
                <Checkbox
                  class="bot-template-section__check"
                  name={`template_plugin_${plugin.plugin_id}`}
                  checked={!props.excluded.has(plugin.plugin_id)}
                  disabled={props.disabled}
                  onChange={(checked) => props.onToggle(plugin.plugin_id, checked)}
                >
                  <span class="bot-template-plugin">
                    <span class="bot-template-plugin__name">
                      {plugin.name.trim() === "" ? plugin.plugin_id : plugin.name}
                    </span>
                    <Show when={plugin.reason.trim() !== ""}>
                      <span class="bot-template-plugin__reason">{plugin.reason}</span>
                    </Show>
                  </span>
                </Checkbox>
              </li>
            )}
          </For>
        </ul>
      </section>
    </Show>
  );
}

export interface BotTemplateImportPluginsProps {
  plugins: BotTemplatePluginStatus[];
  canInstallPlugins: boolean;
  selected: ReadonlySet<string>;
  onToggle: (pluginId: string, checked: boolean) => void;
  /** The compact receiver row names the section already. */
  hideTitle?: boolean;
  disabled?: boolean;
}

// The receiving Space's view of the recommended plugins. An installed plugin is
// enabled by default; an installed plugin the Space turned off stays listed
// with the note that an Admin must enable it, never as an install choice; an
// uninstalled official plugin is installable by an Admin; an unknown plugin
// stays visible with the reason the Bot is created without it.
export function BotTemplateImportPlugins(props: BotTemplateImportPluginsProps) {
  const disabledInstalled = (plugin: BotTemplatePluginStatus) =>
    plugin.state === "available" && plugin.installed_plugin != null && !plugin.can_install;
  const uninstalledAvailable = (plugin: BotTemplatePluginStatus) =>
    plugin.state === "available" && plugin.installed_plugin == null;
  const stateLabel = (plugin: BotTemplatePluginStatus) =>
    disabledInstalled(plugin)
      ? t("bot.template.plugin.state.disabled")
      : t(`bot.template.plugin.state.${plugin.state}`);
  const tone = (plugin: BotTemplatePluginStatus) =>
    plugin.state === "installed"
      ? "subtle"
      : plugin.state === "available" && !disabledInstalled(plugin)
        ? "accent"
        : "neutral";
  const unavailableNote = () =>
    !props.canInstallPlugins &&
    props.plugins.some((plugin) => plugin.state === "unknown" || uninstalledAvailable(plugin));
  function pluginContent(plugin: BotTemplatePluginStatus) {
    return (
      <span class="bot-template-plugin">
        <span class="bot-template-plugin__head">
          <span class="bot-template-plugin__name">
            {plugin.name.trim() === "" ? plugin.plugin_id : plugin.name}
          </span>
          <Badge tone={tone(plugin)}>{stateLabel(plugin)}</Badge>
        </span>
        <Show when={plugin.reason.trim() !== ""}>
          <span class="bot-template-plugin__reason">{plugin.reason}</span>
        </Show>
        <Show when={disabledInstalled(plugin)}>
          <span class="bot-template-plugin__hint" data-plugin-disabled-hint>
            {t("bot.template.plugin.disabledHint")}
          </span>
        </Show>
        <Show when={uninstalledAvailable(plugin) && plugin.can_install}>
          <span class="bot-template-plugin__hint">{t("bot.template.plugin.installNote")}</span>
        </Show>
        <Show when={uninstalledAvailable(plugin) && !plugin.can_install}>
          <span class="bot-template-plugin__hint">{t("bot.template.plugin.memberHint")}</span>
        </Show>
        <Show when={plugin.state === "unknown"}>
          <span class="bot-template-plugin__hint">{t("bot.template.plugin.unknownHint")}</span>
        </Show>
      </span>
    );
  }
  return (
    <Show when={props.plugins.length > 0}>
      <section class="bot-template-section">
        <Show when={!props.hideTitle}>
          <h3 class="bot-template-section__title">{t("bot.template.section.plugins")}</h3>
        </Show>
        <ul class="bot-template-section__list">
          <For each={props.plugins}>
            {(plugin) => (
              <li
                class="bot-template-section__item"
                data-plugin-state={plugin.state}
                data-plugin-id={plugin.plugin_id}
              >
                <Show when={!disabledInstalled(plugin)} fallback={pluginContent(plugin)}>
                  <Checkbox
                    class="bot-template-section__check"
                    name={`import_plugin_${plugin.plugin_id}`}
                    checked={props.selected.has(plugin.plugin_id)}
                    disabled={props.disabled || !pluginSelectable(plugin)}
                    onChange={(checked) => props.onToggle(plugin.plugin_id, checked)}
                  >
                    {pluginContent(plugin)}
                  </Checkbox>
                </Show>
              </li>
            )}
          </For>
        </ul>
        <Show when={unavailableNote()}>
          <p class="bot-template-section__note">{t("bot.template.plugin.unavailableNote")}</p>
        </Show>
      </section>
    </Show>
  );
}

// One scan finding as the reader sees it: the field path and the redacted
// snippet, never a copyable secret.
function WarningList(props: { hits: TemplateSecretHit[] }) {
  return (
    <ul class="bot-template-warnings__list">
      <For each={props.hits}>
        {(hit) => (
          <li class="bot-template-warnings__item">
            <code class="bot-template-warnings__path">{hit.path}</code>
            <span class="bot-template-warnings__snippet">{hit.snippet}</span>
          </li>
        )}
      </For>
    </ul>
  );
}

export function BotTemplateWarnings(props: {
  warnings: TemplateSecretHit[];
  hardBlocked?: boolean;
  /** Share review talks about sharing; the receiver talks about importing. */
  mode?: "share" | "receive";
}) {
  const hard = () => hardTemplateWarnings(props.warnings);
  const soft = () => softTemplateWarnings(props.warnings);
  const hardBlockedText = () =>
    props.mode === "receive"
      ? t("bot.receiveCopy.warnings.hardBlocked")
      : t("bot.template.warnings.hardBlocked");
  const softNote = () =>
    props.mode === "receive"
      ? t("bot.receiveCopy.warnings.softNote")
      : t("bot.template.warnings.softNote");
  return (
    <Show when={hard().length > 0 || soft().length > 0 || props.hardBlocked === true}>
      <section class="bot-template-warnings" aria-label={t("bot.template.warnings.heading")}>
        <h3 class="bot-template-section__title">{t("bot.template.warnings.heading")}</h3>
        <Show when={hard().length > 0 || props.hardBlocked === true}>
          <div class="bot-template-warnings__group" role="alert" data-template-hard-warnings>
            <p class="bot-template-warnings__title">{t("bot.template.warnings.hardHeading")}</p>
            <Show when={props.hardBlocked === true}>
              <p class="bot-template-warnings__text">{hardBlockedText()}</p>
            </Show>
            <WarningList hits={hard()} />
          </div>
        </Show>
        <Show when={soft().length > 0}>
          <div class="bot-template-warnings__group" data-template-soft-warnings>
            <p class="bot-template-warnings__title">{t("bot.template.warnings.softHeading")}</p>
            <p class="bot-template-warnings__text">{softNote()}</p>
            <WarningList hits={soft()} />
          </div>
        </Show>
      </section>
    </Show>
  );
}

// The quiet line that keeps script risk in view, used wherever a template with
// scripts is shown before the reader chooses to share or import it.
export function BotTemplateScriptWarning(props: { count: number }) {
  return (
    <Show when={props.count > 0}>
      <p class="bot-template-script-note bot-template-script-note--warn" role="note">
        <Icon name="alert" size="sm" />
        <span>{t("bot.template.drawer.scriptsWarning")}</span>
      </p>
    </Show>
  );
}

export function BotTemplateInstructionsOnlyNote() {
  return (
    <p class="bot-template-script-note" role="note">
      <Icon name="info" size="sm" />
      <span>{t("bot.template.drawer.instructionsOnly")}</span>
    </p>
  );
}
