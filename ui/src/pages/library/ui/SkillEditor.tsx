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
  onUpdate: (input: SkillUpdateInput) => Promise<boolean>;
  onClose: () => void;
}

interface ScriptDraft {
  name: string;
  content: string;
}

// The editor opens only for a custom Skill its reader may change. It starts
// from the authorized detail and keeps the Bot switches outside this form.
export default function SkillEditor(props: SkillEditorProps) {
  const [description, setDescription] = createSignal("");
  const [body, setBody] = createSignal("");
  const [scripts, setScripts] = createSignal<ScriptDraft[]>([]);
  const [editScripts, setEditScripts] = createSignal(false);
  const [saving, setSaving] = createSignal(false);
  let initialized = false;

  createEffect(
    () => props.read?.detail,
    (detail) => {
      if (initialized) return;
      if (detail === null || detail === undefined) return;
      initialized = true;
      setDescription(detail.description);
      setBody(detail.body);
      setScripts(detail.scripts.map((script) => ({ name: script.name, content: script.content })));
      setEditScripts(detail.scripts.length === 0);
    },
  );

  const ready = () =>
    description().trim() !== "" &&
    (!editScripts() || scripts().every((script) => script.name.trim() !== ""));

  function updateScript(index: number, field: keyof ScriptDraft, value: string) {
    setScripts((current) =>
      current.map((script, position) =>
        position === index ? { ...script, [field]: value } : script,
      ),
    );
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
        content: script.content,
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
      onSubmit={(event) => void submit(event)}
    >
      <Switch>
        <Match when={props.read === undefined || props.read.status === "loading"}>
          <p class="muted" role="status">
            {t("plugins.skills.loading")}
          </p>
        </Match>
        <Match when={props.read?.status === "error"}>
          <p class="banner banner--error" role="alert">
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
              value={body()}
              onInput={(event) => setBody(event.currentTarget.value)}
            />
          </label>
          <div class="library__scripts">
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
                  <div class="library__script">
                    <label class="field">
                      <span class="field__label">{t("skills.script.name")}</span>
                      <input
                        class="input mono"
                        name={`skill_edit_script_name_${index()}`}
                        maxlength={255}
                        required
                        disabled={props.busy || saving()}
                        value={script.name}
                        onInput={(event) =>
                          updateScript(index(), "name", event.currentTarget.value)
                        }
                      />
                    </label>
                    <label class="field">
                      <span class="field__label">{t("skills.script.content")}</span>
                      <textarea
                        class="input mono library__script__content"
                        name={`skill_edit_script_content_${index()}`}
                        rows={3}
                        disabled={props.busy || saving()}
                        value={script.content}
                        onInput={(event) =>
                          updateScript(index(), "content", event.currentTarget.value)
                        }
                      />
                    </label>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      aria-label={t("skills.script.remove")}
                      disabled={props.busy || saving()}
                      onClick={() =>
                        setScripts((current) =>
                          current.filter((_, position) => position !== index()),
                        )
                      }
                    >
                      <Icon name="minus" size="sm" />
                    </button>
                  </div>
                )}
              </For>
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
                  onClick={() => setScripts((current) => [...current, { name: "", content: "" }])}
                >
                  <Icon name="plus" size="sm" />
                  {t("skills.addScript")}
                </button>
              </div>
            </Show>
          </div>
          <Show when={props.error}>
            <p class="banner banner--error" role="alert">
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
