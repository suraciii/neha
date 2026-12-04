import type { Accessor } from "solid-js";
import { createEffect, createSignal, For, Match, Show, Switch } from "solid-js";
import type { Skill, SkillUpdateInput } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import type { SkillDetailRead } from "../model/capabilities";

export interface SkillEditorProps {
  skill: Skill;
  read: SkillDetailRead | undefined;
  busy: boolean;
  error: string | null;
  onRetry: () => void;
  onLoadScript: (skill: string, script: string) => Promise<string>;
  onUpdate: (input: SkillUpdateInput) => Promise<boolean>;
  onClose: () => void;
}

interface ScriptDraft {
  id: number;
  sourceName: string;
  name: string;
  content: Accessor<string | undefined>;
  writeContent: (content: string | undefined) => void;
  loading: Accessor<boolean>;
  writeLoading: (loading: boolean) => void;
  error: Accessor<string | null>;
  writeError: (error: string | null) => void;
}

// The editor opens only for a custom Skill its reader may change. It starts
// from the authorized detail and keeps the Bot switches outside this form.
export default function SkillEditor(props: SkillEditorProps) {
  const [description, setDescription] = createSignal("");
  const [body, setBody] = createSignal("");
  const [scripts, setScripts] = createSignal<ScriptDraft[]>([]);
  const [editScripts, setEditScripts] = createSignal(false);
  const [saving, setSaving] = createSignal(false);
  const errorId = `skill-edit-error-${props.skill.id}`;
  let scriptSequence = 0;
  let initialized = false;
  let descriptionField: HTMLInputElement | undefined;
  let alertField: HTMLParagraphElement | undefined;
  const scriptFields = new Map<number, HTMLTextAreaElement>();
  const scriptAlerts = new Map<number, HTMLParagraphElement>();

  function draft(name = "", content?: string): ScriptDraft {
    scriptSequence += 1;
    const [readContent, writeContent] = createSignal(content);
    const [loading, writeLoading] = createSignal(false);
    const [error, writeError] = createSignal<string | null>(null);
    return {
      id: scriptSequence,
      sourceName: name,
      name,
      content: readContent,
      writeContent,
      loading,
      writeLoading,
      error,
      writeError,
    };
  }

  createEffect(
    () => props.read?.detail,
    (detail) => {
      if (initialized) return;
      if (detail === null || detail === undefined) return;
      initialized = true;
      setDescription(detail.description);
      setBody(detail.body);
      setScripts(
        detail.scripts.map((script) =>
          draft(script.name, script.has_content ? script.content : undefined),
        ),
      );
      setEditScripts(detail.scripts.length === 0);
      queueMicrotask(() => descriptionField?.focus());
    },
  );

  createEffect(
    () => [props.read?.status, props.error] as const,
    ([status, error]) => {
      if (status !== "error" && error === null) return;
      queueMicrotask(() => alertField?.focus());
    },
  );

  const ready = () =>
    description().trim() !== "" &&
    (!editScripts() ||
      scripts().every((script) => script.name.trim() !== "" && script.content() !== undefined));

  function updateScript(id: number, field: "name" | "content", value: string) {
    const script = scripts().find((candidate) => candidate.id === id);
    if (script === undefined) return;
    // Keep the row object's identity so Solid's keyed For keeps the input node
    // and its focus while the User types. Publishing a new array still renders
    // the changed value.
    if (field === "name") script.name = value;
    else script.writeContent(value);
    setScripts((current) => [...current]);
  }

  async function loadScript(script: ScriptDraft) {
    if (script.loading()) return;
    script.writeLoading(true);
    script.writeError(null);
    try {
      script.writeContent(await props.onLoadScript(props.skill.id, script.sourceName));
      queueMicrotask(() => scriptFields.get(script.id)?.focus());
    } catch {
      script.writeError(t("plugins.skills.scriptLoadFailed"));
      queueMicrotask(() => scriptAlerts.get(script.id)?.focus());
    } finally {
      script.writeLoading(false);
    }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy || saving() || !ready()) return;
    const input: SkillUpdateInput = {
      skill: props.skill.id,
      description: description().trim(),
      body: body(),
    };
    if (editScripts()) {
      input.scripts = scripts().map((script) => ({
        name: script.name.trim(),
        content: script.content() ?? "",
      }));
    }
    setSaving(true);
    try {
      if (await props.onUpdate(input)) props.onClose();
    } finally {
      setSaving(false);
    }
  }

  return (
    <form
      class="plugin-skill-editor"
      data-form="skill-edit"
      aria-label={t("skills.edit")}
      aria-busy={props.read?.status === "loading" ? "true" : undefined}
      onSubmit={(event) => void submit(event)}
    >
      <Switch>
        <Match when={props.read === undefined || props.read.status === "loading"}>
          <p class="muted" role="status">
            {t("plugins.skills.loading")}
          </p>
        </Match>
        <Match when={props.read?.status === "error"}>
          <p
            class="banner banner--error"
            role="alert"
            tabindex={-1}
            ref={(field) => {
              alertField = field;
            }}
          >
            {props.read?.error ?? t("plugins.skills.failed")}
          </p>
          <button class="btn btn--quiet" type="button" onClick={props.onRetry}>
            {t("common.retry")}
          </button>
        </Match>
        <Match when={props.read?.status === "ready" && props.read.detail !== null}>
          <label class="field">
            <span class="field__label">{t("skills.description")}</span>
            <input
              class="input"
              name="skill_edit_description"
              maxlength={1024}
              required
              disabled={props.busy || saving()}
              aria-invalid={props.error ? "true" : undefined}
              aria-describedby={props.error ? errorId : undefined}
              ref={(field) => {
                descriptionField = field;
              }}
              value={description()}
              onInput={(event) => setDescription(event.currentTarget.value)}
            />
          </label>
          <label class="field">
            <span class="field__label">{t("skills.instructions")}</span>
            <textarea
              class="input library__textarea"
              name="skill_edit_body"
              rows={6}
              disabled={props.busy || saving()}
              aria-invalid={props.error ? "true" : undefined}
              aria-describedby={props.error ? errorId : undefined}
              value={body()}
              onInput={(event) => setBody(event.currentTarget.value)}
            />
          </label>
          <div class="library__scripts">
            <Show when={props.read?.detail?.truncated}>
              <p class="muted">{t("plugins.skills.truncated")}</p>
            </Show>
            <fieldset class="plugin-skill-editor__script-modes">
              <legend class="field__label">{t("skills.scripts")}</legend>
              <div class="chips">
                <Show when={props.read?.detail?.scripts.length}>
                  <button
                    class={`chip chip--button${editScripts() ? "" : " is-active"}`}
                    type="button"
                    aria-pressed={editScripts() ? "false" : "true"}
                    disabled={props.busy || saving()}
                    onClick={() => setEditScripts(false)}
                  >
                    {t("skills.edit.keepScripts")}
                  </button>
                </Show>
                <button
                  class={`chip chip--button${editScripts() ? " is-active" : ""}`}
                  type="button"
                  aria-pressed={editScripts() ? "true" : "false"}
                  disabled={props.busy || saving()}
                  onClick={() => setEditScripts(true)}
                >
                  {t("skills.edit.editScripts")}
                </button>
              </div>
            </fieldset>
            <Show when={editScripts()}>
              <For each={scripts()}>
                {(script, index) => (
                  <div
                    class="library__script"
                    data-script-id={script.id}
                    data-script-name={script.sourceName}
                  >
                    <label class="field">
                      <span class="field__label">{t("skills.script.name")}</span>
                      <input
                        class="input mono"
                        name={`skill_edit_script_name_${index()}`}
                        maxlength={255}
                        required
                        disabled={props.busy || saving()}
                        aria-invalid={props.error ? "true" : undefined}
                        aria-describedby={props.error ? errorId : undefined}
                        value={script.name}
                        onInput={(event) =>
                          updateScript(script.id, "name", event.currentTarget.value)
                        }
                      />
                    </label>
                    <Show
                      when={script.content() !== undefined}
                      fallback={
                        <div class="field">
                          <span class="field__label">{t("skills.script.content")}</span>
                          <button
                            class="btn btn--quiet"
                            type="button"
                            aria-label={t("plugins.skills.loadScriptNamed", {
                              name: script.sourceName,
                            })}
                            disabled={props.busy || saving() || script.loading()}
                            onClick={() => void loadScript(script)}
                          >
                            {script.loading()
                              ? t("plugins.skills.loadingScript")
                              : t("plugins.skills.loadScript")}
                          </button>
                          <Show when={script.error()}>
                            {(error) => (
                              <p
                                class="banner banner--error"
                                role="alert"
                                tabindex={-1}
                                ref={(field) => {
                                  scriptAlerts.set(script.id, field);
                                }}
                              >
                                {error()}
                              </p>
                            )}
                          </Show>
                        </div>
                      }
                    >
                      <label class="field">
                        <span class="field__label">{t("skills.script.content")}</span>
                        <textarea
                          class="input mono library__script__content"
                          name={`skill_edit_script_content_${index()}`}
                          rows={3}
                          disabled={props.busy || saving()}
                          aria-invalid={props.error ? "true" : undefined}
                          aria-describedby={props.error ? errorId : undefined}
                          ref={(field) => {
                            scriptFields.set(script.id, field);
                          }}
                          value={script.content() ?? ""}
                          onInput={(event) =>
                            updateScript(script.id, "content", event.currentTarget.value)
                          }
                        />
                      </label>
                    </Show>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      aria-label={t("skills.script.remove")}
                      disabled={props.busy || saving()}
                      onClick={() =>
                        setScripts((current) =>
                          current.filter((candidate) => candidate.id !== script.id),
                        )
                      }
                    >
                      <Icon name="minus" size="sm" />
                    </button>
                  </div>
                )}
              </For>
              <Show
                when={editScripts() && scripts().some((script) => script.content() === undefined)}
              >
                <p class="muted">{t("skills.edit.loadAll")}</p>
              </Show>
              <div class="plugin-manual__actions">
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={props.busy || saving() || scripts().length === 0}
                  onClick={() => setScripts([])}
                >
                  {t("skills.edit.clearScripts")}
                </button>
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={props.busy || saving()}
                  onClick={() => setScripts((current) => [...current, draft("", "")])}
                >
                  <Icon name="plus" size="sm" />
                  {t("skills.addScript")}
                </button>
              </div>
            </Show>
          </div>
          <Show when={props.error !== null}>
            <p
              class="banner banner--error"
              role="alert"
              id={errorId}
              tabindex={-1}
              ref={(field) => {
                alertField = field;
              }}
            >
              {props.error ?? t("skills.edit.failed")}
            </p>
          </Show>
          <div class="plugin-manual__actions">
            <button
              class="btn btn--quiet"
              type="button"
              disabled={saving()}
              onClick={props.onClose}
            >
              {t("common.cancel")}
            </button>
            <button
              class="btn btn--primary"
              type="submit"
              disabled={props.busy || saving() || !ready()}
            >
              {saving() ? t("skills.edit.saving") : t("common.save")}
            </button>
          </div>
        </Match>
      </Switch>
    </form>
  );
}
