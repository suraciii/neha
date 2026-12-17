import { createEffect, createSignal, createUniqueId, For, Show } from "solid-js";
import type { Bot } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computerIdentity";
import { Field, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import SegmentedControl from "@/shared/ui/SegmentedControl";

export interface ManualAddProps {
  accountId: string;
  isAdmin: boolean;
  members: number;
  /** Whether the Deployment allows a Space Admin to add a custom MCP URL. */
  allowCustomMcpUrls: boolean;
  bots: Bot[];
  busy: boolean;
  onAddIntegration: (input: {
    name: string;
    url: string;
    scope: "space" | "user";
    token: string;
  }) => Promise<boolean>;
  onSignIn: (input: { name: string; url: string; scope: "space" | "user" }) => Promise<void>;
  onAddSkill: (input: {
    name: string;
    description: string;
    body: string;
    bot: string | null;
    scripts: { name: string; content: string }[];
  }) => Promise<boolean>;
  onPreviewSource: (source: string) => Promise<boolean>;
  onPreviewUrl: (input: { url: string; name?: string }) => Promise<boolean>;
  kind: ManualKind;
  onKind: (kind: ManualKind) => void;
  source: string;
  onSource: (source: string) => void;
}

export type ManualKind = "mcp" | "skill" | "source";

interface ScriptDraft {
  id: number;
  name: string;
  content: string;
}

function CustomMcp(props: {
  isAdmin: boolean;
  busy: boolean;
  allowCustomMcpUrls: boolean;
  onAdd: ManualAddProps["onAddIntegration"];
  onSignIn: ManualAddProps["onSignIn"];
  onPreviewUrl: ManualAddProps["onPreviewUrl"];
}) {
  const [name, setName] = createSignal("");
  const [url, setUrl] = createSignal("");
  const [scope, setScope] = createSignal<"space" | "user" | null>(null);
  const [token, setToken] = createSignal("");
  // An Admin adds a Space package by default, in a one-member Space too; a
  // Member's own server stays personal. The server enforces the same scope
  // rules, so this only states the choice the Space would make.
  const chosenScope = (): "space" | "user" => (props.isAdmin ? (scope() ?? "space") : "user");
  const spacePackage = () => props.isAdmin && chosenScope() === "space";
  const ready = () => name().trim() !== "" && url().trim() !== "";
  const urlReady = () => url().trim() !== "";

  createEffect(
    () => chosenScope(),
    () => {
      setToken("");
    },
  );

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy || !ready()) return;
    const credential = token();
    setToken("");
    void props
      .onAdd({
        name: name().trim(),
        url: url().trim(),
        scope: chosenScope(),
        token: credential,
      })
      .catch(() => undefined);
  }

  function signIn() {
    if (props.busy || !ready()) return;
    setToken("");
    void props
      .onSignIn({ name: name().trim(), url: url().trim(), scope: chosenScope() })
      .catch(() => undefined);
  }

  function previewUrl(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy || !urlReady()) return;
    const trimmed = name().trim();
    void props
      .onPreviewUrl({ url: url().trim(), ...(trimmed === "" ? {} : { name: trimmed }) })
      .catch(() => undefined);
  }

  return (
    <Show
      when={props.allowCustomMcpUrls}
      fallback={
        <p class="panel__note" data-mcp-url-disabled="">
          {t("plugins.manual.url.disabled")}
        </p>
      }
    >
      <Show when={props.isAdmin}>
        <div class="field">
          <span class="field__label">{t("plugins.connection.scope")}</span>
          <SegmentedControl<"space" | "user">
            label={t("plugins.connection.scope")}
            value={chosenScope()}
            items={[
              { value: "space", label: t("plugins.connection.scope.space") },
              { value: "user", label: t("plugins.connection.scope.user") },
            ]}
            onChange={setScope}
          />
        </div>
      </Show>
      <Show
        when={spacePackage()}
        fallback={
          <form data-form="mcp-add" onSubmit={submit}>
            <div class="field-row">
              <label class="field">
                <span class="field__label">{t("integrations.name")}</span>
                <input
                  class="input"
                  name="server_name"
                  maxlength={64}
                  required
                  value={name()}
                  onInput={(event) => setName(event.currentTarget.value)}
                />
              </label>
              <label class="field">
                <span class="field__label">{t("integrations.address")}</span>
                <input
                  class="input mono"
                  name="server_url"
                  inputmode="url"
                  placeholder="https://mcp.example.com"
                  required
                  value={url()}
                  onInput={(event) => setUrl(event.currentTarget.value)}
                />
              </label>
            </div>
            <label class="field">
              <span class="field__label">{t("integrations.token")}</span>
              <input
                class="input"
                name="server_token"
                type="password"
                autocomplete="off"
                value={token()}
                onInput={(event) => setToken(event.currentTarget.value)}
              />
            </label>
            <div class="plugin-manual__actions">
              <button
                class="btn btn--quiet"
                type="button"
                disabled={props.busy || !ready()}
                onClick={signIn}
              >
                {t("integrations.signInWithServer")}
              </button>
              <button class="btn btn--primary" type="submit" disabled={props.busy || !ready()}>
                <Icon name="plus" size="sm" />
                {t("integrations.add")}
              </button>
            </div>
          </form>
        }
      >
        <form data-form="mcp-url-preview" onSubmit={previewUrl}>
          <div class="field-row">
            <label class="field">
              <span class="field__label">{t("integrations.address")}</span>
              <input
                class="input mono"
                name="server_url"
                inputmode="url"
                placeholder="https://mcp.example.com/mcp"
                required
                value={url()}
                onInput={(event) => setUrl(event.currentTarget.value)}
              />
              <span class="field__hint">{t("plugins.manual.url.hint")}</span>
            </label>
            <label class="field">
              <span class="field__label">{t("plugins.manual.url.nameOptional")}</span>
              <input
                class="input"
                name="server_name"
                maxlength={64}
                value={name()}
                onInput={(event) => setName(event.currentTarget.value)}
              />
            </label>
          </div>
          <div class="plugin-manual__actions">
            <button class="btn btn--primary" type="submit" disabled={props.busy || !urlReady()}>
              <Icon name="search" size="sm" />
              {t("plugins.manual.url.preview")}
            </button>
          </div>
        </form>
      </Show>
    </Show>
  );
}

function CustomSkill(props: {
  accountId: string;
  isAdmin: boolean;
  bots: Bot[];
  busy: boolean;
  onAdd: ManualAddProps["onAddSkill"];
}) {
  const owned = () => props.bots.filter((bot) => bot.owner === props.accountId);
  const libraryId = createUniqueId();
  const [name, setName] = createSignal("");
  const [description, setDescription] = createSignal("");
  const [body, setBody] = createSignal("");
  const [library, setLibrary] = createSignal<string | null>(null);
  const [scripts, setScripts] = createSignal<ScriptDraft[]>([]);
  let scriptSequence = 0;
  const chosenLibrary = () => {
    const chosen = library();
    if (chosen === null || chosen === "space") {
      return props.isAdmin ? "space" : (owned()[0]?.id ?? "");
    }
    return owned().some((bot) => bot.id === chosen) ? chosen : (owned()[0]?.id ?? "");
  };
  const canAdd = () => props.isAdmin || owned().length > 0;
  const ready = () => name().trim() !== "" && description().trim() !== "" && chosenLibrary() !== "";

  function draft(): ScriptDraft {
    scriptSequence += 1;
    return { id: scriptSequence, name: "", content: "" };
  }

  function updateScript(id: number, field: "name" | "content", value: string) {
    const script = scripts().find((candidate) => candidate.id === id);
    if (script === undefined) return;
    // Keep the keyed row's object identity so typing in one field never
    // rebuilds the other field or moves focus away from it.
    script[field] = value;
    setScripts((current) => [...current]);
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy || !ready()) return;
    const chosen = chosenLibrary();
    void props
      .onAdd({
        name: name().trim(),
        description: description().trim(),
        body: body(),
        bot: chosen === "space" ? null : chosen,
        scripts: scripts()
          .filter((script) => script.name.trim() !== "")
          .map((script) => ({ name: script.name.trim(), content: script.content })),
      })
      .catch(() => undefined);
  }

  return (
    <Show when={canAdd()} fallback={<p class="muted">{t("skills.add.needBot")}</p>}>
      <form data-form="skill-add" onSubmit={submit}>
        <div class="field-row">
          <label class="field">
            <span class="field__label">{t("skills.name")}</span>
            <input
              class="input"
              name="skill_name"
              maxlength={64}
              required
              value={name()}
              onInput={(event) => setName(event.currentTarget.value)}
            />
            <span class="field__hint">{t("skills.nameHint")}</span>
          </label>
          <label class="field">
            <span class="field__label">{t("skills.description")}</span>
            <input
              class="input"
              name="skill_description"
              maxlength={1024}
              required
              value={description()}
              onInput={(event) => setDescription(event.currentTarget.value)}
            />
          </label>
        </div>
        <label class="field">
          <span class="field__label">{t("skills.instructions")}</span>
          <textarea
            class="input library__textarea"
            name="skill_body"
            rows={6}
            value={body()}
            onInput={(event) => setBody(event.currentTarget.value)}
          />
        </label>
        <Field forId={libraryId} label={t("skills.library")}>
          <Select
            id={libraryId}
            name="skill_library"
            value={chosenLibrary()}
            onChange={(event) => setLibrary(event.currentTarget.value)}
          >
            <Show when={props.isAdmin}>
              <option value="space">{t("skills.spaceOption")}</option>
            </Show>
            <For each={owned()}>
              {(bot) => <option value={bot.id}>{botDisplayName(bot, owned(), [])}</option>}
            </For>
          </Select>
        </Field>
        <div class="library__scripts">
          <span class="field__label">{t("skills.scripts")}</span>
          <For each={scripts()}>
            {(script, index) => (
              <div class="library__script" data-script-id={script.id}>
                <label class="field">
                  <span class="field__label">{t("skills.script.name")}</span>
                  <input
                    class="input mono"
                    name={`script_name_${index()}`}
                    maxlength={255}
                    value={script.name}
                    onInput={(event) => updateScript(script.id, "name", event.currentTarget.value)}
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("skills.script.content")}</span>
                  <textarea
                    class="input mono library__script__content"
                    name={`script_content_${index()}`}
                    rows={3}
                    value={script.content}
                    onInput={(event) =>
                      updateScript(script.id, "content", event.currentTarget.value)
                    }
                  />
                </label>
                <button
                  class="btn btn--quiet"
                  type="button"
                  aria-label={t("skills.script.remove")}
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
          <button
            class="link-btn"
            type="button"
            onClick={() => setScripts((current) => [...current, draft()])}
          >
            <Icon name="plus" size="sm" />
            {t("skills.addScript")}
          </button>
        </div>
        <div class="plugin-manual__actions">
          <span class="panel__note">{t("skills.add.scriptsNote")}</span>
          <button class="btn btn--primary" type="submit" disabled={props.busy || !ready()}>
            <Icon name="plus" size="sm" />
            {t("skills.add")}
          </button>
        </div>
      </form>
    </Show>
  );
}

function SourceInstall(props: {
  busy: boolean;
  source: string;
  onSource: (source: string) => void;
  onPreview: ManualAddProps["onPreviewSource"];
}) {
  const ready = () => props.source.trim() !== "";
  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy || !ready()) return;
    void props.onPreview(props.source.trim()).catch(() => undefined);
  }
  return (
    <form data-form="source-install" onSubmit={submit}>
      <label class="field">
        <span class="field__label">{t("plugins.manual.source.label")}</span>
        <input
          class="input mono"
          name="plugin_source"
          inputmode="url"
          placeholder="https://github.com/example/plugin@<commit>"
          required
          value={props.source}
          onInput={(event) => props.onSource(event.currentTarget.value)}
        />
        <span class="field__hint">{t("plugins.manual.source.hint")}</span>
      </label>
      <div class="plugin-manual__actions">
        <button class="btn btn--primary" type="submit" disabled={props.busy || !ready()}>
          {t("plugins.manual.source.review")}
        </button>
      </div>
    </form>
  );
}

// Manual add is a quiet inline panel. Members keep their own MCP and Bot Skill
// creation; only an Admin sees package installation from a repository or URL.
export default function ManualAdd(props: ManualAddProps) {
  const kind = () => props.kind;
  return (
    <section class="plugin-manual" data-manual-add>
      <SegmentedControl<ManualKind>
        class="plugin-manual__choices"
        label={t("plugins.manual.title")}
        value={kind()}
        items={[
          { value: "mcp", label: t("plugins.customMcp.title") },
          { value: "skill", label: t("plugins.customSkill.title") },
          ...(props.isAdmin
            ? [{ value: "source" as const, label: t("plugins.manual.source.title") }]
            : []),
        ]}
        onChange={props.onKind}
      />
      <Show when={kind() === "mcp"}>
        <CustomMcp
          isAdmin={props.isAdmin}
          busy={props.busy}
          allowCustomMcpUrls={props.allowCustomMcpUrls}
          onAdd={props.onAddIntegration}
          onSignIn={props.onSignIn}
          onPreviewUrl={props.onPreviewUrl}
        />
      </Show>
      <Show when={kind() === "skill"}>
        <CustomSkill
          accountId={props.accountId}
          isAdmin={props.isAdmin}
          bots={props.bots}
          busy={props.busy}
          onAdd={props.onAddSkill}
        />
      </Show>
      <Show when={kind() === "source" && props.isAdmin}>
        <SourceInstall
          busy={props.busy}
          source={props.source}
          onSource={props.onSource}
          onPreview={props.onPreviewSource}
        />
      </Show>
    </section>
  );
}
