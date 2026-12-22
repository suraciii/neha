import type { Accessor } from "solid-js";
import { createEffect, createSignal, For, Match, Show, Switch } from "solid-js";
import type { Skill, SkillUpdateInput } from "@/shared/api";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input, Textarea } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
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
  const errorId = () => `skill-edit-error-${props.skill.id}`;
  let scriptSequence = 0;
  let initialized = false;
  let descriptionField: HTMLInputElement | undefined;
  let alertField: HTMLDivElement | undefined;
  const scriptFields = new Map<number, HTMLTextAreaElement>();
  const scriptAlerts = new Map<number, HTMLDivElement>();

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
      setScripts(detail.scripts.map((script) => draft(script.name, script.content)));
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
          <Banner
            tone="error"
            role="alert"
            tabIndex={-1}
            ref={(field) => {
              alertField = field;
            }}
          >
            {props.read?.error ?? t("plugins.skills.failed")}
          </Banner>
          <Button variant="quiet" onClick={props.onRetry}>
            {t("common.retry")}
          </Button>
        </Match>
        <Match when={props.read?.status === "ready" && props.read.detail !== null}>
          <Field label={t("skills.description")}>
            <Input
              name="skill_edit_description"
              maxlength={1024}
              required
              disabled={props.busy || saving()}
              ariaInvalid={props.error !== null}
              ariaDescribedBy={props.error ? errorId() : undefined}
              ref={(field) => {
                descriptionField = field;
              }}
              value={description()}
              onInput={(event) => setDescription(event.currentTarget.value)}
            />
          </Field>
          <Field label={t("skills.instructions")}>
            <Textarea
              class="library__textarea"
              name="skill_edit_body"
              rows={6}
              disabled={props.busy || saving()}
              ariaInvalid={props.error !== null}
              ariaDescribedBy={props.error ? errorId() : undefined}
              value={body()}
              onInput={(event) => setBody(event.currentTarget.value)}
            />
          </Field>
          <div class="library__scripts">
            <Show when={props.read?.detail?.truncated}>
              <p class="muted">{t("plugins.skills.truncated")}</p>
            </Show>
            <div class="field plugin-skill-editor__script-modes">
              <span class="field__label">{t("skills.scripts")}</span>
              <Show when={props.read?.detail?.scripts.length}>
                <SegmentedControl<"keep" | "edit">
                  label={t("skills.scripts")}
                  value={editScripts() ? "edit" : "keep"}
                  disabled={props.busy || saving()}
                  items={[
                    { value: "keep", label: t("skills.edit.keepScripts") },
                    { value: "edit", label: t("skills.edit.editScripts") },
                  ]}
                  onChange={(mode) => setEditScripts(mode === "edit")}
                />
              </Show>
            </div>
            <Show when={editScripts()}>
              <For each={scripts()}>
                {(script, index) => (
                  <div
                    class="library__script"
                    data-script-id={script.id}
                    data-script-name={script.sourceName}
                  >
                    <Field label={t("skills.script.name")}>
                      <Input
                        class="mono"
                        name={`skill_edit_script_name_${index()}`}
                        maxlength={255}
                        required
                        disabled={props.busy || saving()}
                        ariaInvalid={props.error !== null}
                        ariaDescribedBy={props.error ? errorId() : undefined}
                        value={script.name}
                        onInput={(event) =>
                          updateScript(script.id, "name", event.currentTarget.value)
                        }
                      />
                    </Field>
                    <Show
                      when={script.content() !== undefined}
                      fallback={
                        <div class="field">
                          <span class="field__label">{t("skills.script.content")}</span>
                          <Button
                            variant="quiet"
                            ariaLabel={t("plugins.skills.loadScriptNamed", {
                              name: script.sourceName,
                            })}
                            disabled={props.busy || saving() || script.loading()}
                            onClick={() => void loadScript(script)}
                          >
                            {script.loading()
                              ? t("plugins.skills.loadingScript")
                              : t("plugins.skills.loadScript")}
                          </Button>
                          <Show when={script.error()}>
                            {(error) => (
                              <Banner
                                tone="error"
                                role="alert"
                                tabIndex={-1}
                                ref={(field) => {
                                  scriptAlerts.set(script.id, field);
                                }}
                              >
                                {error()}
                              </Banner>
                            )}
                          </Show>
                        </div>
                      }
                    >
                      <Field label={t("skills.script.content")}>
                        <Textarea
                          class="mono library__script__content"
                          name={`skill_edit_script_content_${index()}`}
                          rows={3}
                          disabled={props.busy || saving()}
                          ariaInvalid={props.error !== null}
                          ariaDescribedBy={props.error ? errorId() : undefined}
                          ref={(field) => {
                            scriptFields.set(script.id, field);
                          }}
                          value={script.content() ?? ""}
                          onInput={(event) =>
                            updateScript(script.id, "content", event.currentTarget.value)
                          }
                        />
                      </Field>
                    </Show>
                    <IconButton
                      icon="minus"
                      tone="danger-hover"
                      label={t("skills.script.remove")}
                      disabled={props.busy || saving()}
                      onClick={() =>
                        setScripts((current) =>
                          current.filter((candidate) => candidate.id !== script.id),
                        )
                      }
                    />
                  </div>
                )}
              </For>
              <Show
                when={editScripts() && scripts().some((script) => script.content() === undefined)}
              >
                <p class="muted">{t("skills.edit.loadAll")}</p>
              </Show>
              <div class="plugin-manual__actions">
                <Button
                  variant="quiet"
                  disabled={props.busy || saving() || scripts().length === 0}
                  onClick={() => setScripts([])}
                >
                  {t("skills.edit.clearScripts")}
                </Button>
                <Button
                  variant="quiet"
                  icon="plus"
                  disabled={props.busy || saving()}
                  onClick={() => setScripts((current) => [...current, draft("", "")])}
                >
                  {t("skills.addScript")}
                </Button>
              </div>
            </Show>
          </div>
          <Show when={props.error !== null}>
            <Banner
              tone="error"
              role="alert"
              id={errorId()}
              tabIndex={-1}
              ref={(field) => {
                alertField = field;
              }}
            >
              {props.error ?? t("skills.edit.failed")}
            </Banner>
          </Show>
          <SubpageFormFoot
            class="plugin-skill-editor__foot"
            cancelLabel={t("common.cancel")}
            busy={saving()}
            onCancel={props.onClose}
          >
            <Button
              variant="primary"
              type="submit"
              loading={saving()}
              disabled={props.busy || saving() || !ready()}
            >
              {saving() ? t("skills.edit.saving") : t("common.save")}
            </Button>
          </SubpageFormFoot>
        </Match>
      </Switch>
    </form>
  );
}
