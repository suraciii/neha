import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import type { Bot, Computer, McpUrlPreviewView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName, detectLocalMcpInput, supportsComputerMcp } from "@/shared/lib/computers";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input, Select, Textarea } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import PasswordInput from "@/shared/ui/PasswordInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";

export interface ManualAddProps {
  accountId: string;
  isAdmin: boolean;
  members: number;
  // In a personal Local Deployment the single owner IS the Space Admin, so
  // Manual add hides the Space/personal scope choice while keeping the full
  // URL preview and synthesized Plugin flow.
  soloLocal?: boolean;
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
  /** Probes a remote MCP URL for a personal (user-scope) connection. */
  onPreviewPersonalUrl?: (input: { url: string; name?: string }) => Promise<boolean>;
  personalPreview?: McpUrlPreviewView | null;
  onClearPersonalPreview?: () => void;
  /** A browser-blocked sign-in URL the add form offers inline. */
  signInFallback?: string | null;
  /** Hide the Manual add category switcher when previewing a public directory entry. */
  catalogPreviewOnly?: boolean;
  /** Owned Computers, used to route pasted local commands (`npx` / JSON) to Computer MCP. */
  computers?: Computer[];
  /** Whether Hosted Computers in this Space run in worker containers with a daemon. */
  computeSupported?: boolean;
  /** Opens a Personal Computer's MCP editor with an optional pasted snippet. */
  onOpenComputerMcp?: (computerId: string, snippet?: string) => void;
  /** Opens the Settings pairing flow when the user has no eligible Computer yet. */
  onOpenComputerPairing?: () => void;
  kind: ManualKind;
  onKind: (kind: ManualKind) => void;
  source: string;
  onSource: (source: string) => void;
}

export type ManualKind = "mcp" | "skill" | "source";

// A personal raw MCP server's name is the server key itself, which the Space
// admits up to 32 bytes. A Space package synthesizes `<name>-mcp` as its
// server key, so its plugin name is capped at 28 bytes to fit that suffix.
const RAW_MCP_NAME_MAX_LENGTH = 32;
const PACKAGE_NAME_MAX_LENGTH = 28;

interface ScriptDraft {
  id: number;
  name: string;
  content: string;
}

function CustomMcp(props: {
  accountId: string;
  isAdmin: boolean;
  soloLocal: boolean;
  busy: boolean;
  allowCustomMcpUrls: boolean;
  computers: Computer[];
  computeSupported: boolean;
  onAdd: ManualAddProps["onAddIntegration"];
  onSignIn: ManualAddProps["onSignIn"];
  onPreviewUrl: ManualAddProps["onPreviewUrl"];
  onPreviewPersonalUrl?: ManualAddProps["onPreviewPersonalUrl"];
  personalPreview?: McpUrlPreviewView | null;
  onClearPersonalPreview?: () => void;
  /** Hide the Manual add category switcher when previewing a public directory entry. */
  catalogPreviewOnly?: boolean;
  onOpenComputerMcp?: (computerId: string, snippet?: string) => void;
  onOpenComputerPairing?: () => void;
}) {
  const [name, setName] = createSignal("");
  const [url, setUrl] = createSignal("");
  // Preserves raw multi-line clipboard text (such as fenced JSON or shell line
  // continuations) that `<input>` strips newlines from on paste.
  const [pastedLocalSnippet, setPastedLocalSnippet] = createSignal<string | null>(null);
  const [scope, setScope] = createSignal<"space" | "user" | null>(null);
  const [token, setToken] = createSignal("");
  const [authExtraOpen, setAuthExtraOpen] = createSignal(false);
  const [localPickerOpen, setLocalPickerOpen] = createSignal(false);
  const [selectedComputerId, setSelectedComputerId] = createSignal<string>("");
  const localSelectId = createUniqueId();
  // An Admin adds a Space package by default, including in a personal Local
  // Deployment where the single owner IS the Admin (so the scope toggle stays
  // hidden without downgrading to the raw form). A non-Admin Member stays
  // personal.
  const chosenScope = (): "space" | "user" =>
    !props.isAdmin ? "user" : props.soloLocal ? "space" : (scope() ?? "space");
  const spacePackage = () => props.isAdmin && chosenScope() === "space";
  const personalPreview = () => (spacePackage() ? null : (props.personalPreview ?? null));
  const usePersonalPreview = () => !spacePackage() && props.onPreviewPersonalUrl !== undefined;
  const ready = () => name().trim() !== "" && url().trim() !== "";
  const urlReady = () => url().trim() !== "";
  const localInputCandidate = () => pastedLocalSnippet() ?? url();
  const localMatch = createMemo(() => detectLocalMcpInput(localInputCandidate()));
  const canRouteLocal = () =>
    props.onOpenComputerMcp !== undefined || props.onOpenComputerPairing !== undefined;
  const eligibleComputers = createMemo(() => {
    const owned = props.computers.filter((computer) => {
      if (computer.owner !== props.accountId) return false;
      if ((computer.missing_capabilities ?? []).includes("computer_mcp")) return false;
      return supportsComputerMcp(computer, props.computeSupported);
    });
    return [...owned].sort((left, right) => {
      const score = (computer: Computer) =>
        (computer.online ? 0 : 2) + (computer.kind === "local" ? 0 : 1);
      return score(left) - score(right);
    });
  });

  function handleUrlInput(value: string) {
    setPastedLocalSnippet(null);
    setUrl(value);
  }

  function handleUrlPaste(event: ClipboardEvent) {
    const raw = event.clipboardData?.getData("text") ?? "";
    if (/[\r\n]/.test(raw) && detectLocalMcpInput(raw) !== null) {
      // Prevent `<input>` from performing its default newline-stripping paste
      // and firing `onInput`, which would immediately wipe the preserved snippet.
      event.preventDefault();
      setPastedLocalSnippet(raw);
      setUrl(raw.replace(/\s+/g, " ").trim());
    } else {
      setPastedLocalSnippet(null);
    }
  }
  const chosenComputer = createMemo(() => {
    const list = eligibleComputers();
    if (list.length === 0) return null;
    const picked = selectedComputerId();
    return list.find((computer) => computer.id === picked) ?? list[0] ?? null;
  });

  function computerOptionLabel(computer: Computer): string {
    const kind =
      computer.kind === "local"
        ? t("chat.localComputer")
        : t("plugins.manual.local.hostedContainer");
    const status = computer.online ? t("chat.online") : t("chat.offline");
    return `${computer.name} · ${kind} · ${status}`;
  }

  function continueToComputerMcp(snippet?: string) {
    const target = chosenComputer();
    if (target === null) {
      props.onOpenComputerPairing?.();
      return;
    }
    props.onOpenComputerMcp?.(target.id, snippet);
  }

  function renderLocalGuide(detected: boolean) {
    return (
      <div class="plugin-manual__local-guide" data-local-mcp-guide="">
        <p class="plugin-manual__local-title">
          {detected
            ? t("plugins.manual.local.detectedTitle")
            : t("plugins.manual.local.manualTitle")}
        </p>
        <p class="panel__note">
          {eligibleComputers().length === 0
            ? t("plugins.manual.local.noComputer")
            : t("plugins.manual.local.explain")}
        </p>
        <Show when={eligibleComputers().length > 1}>
          <Field forId={localSelectId} label={t("plugins.manual.local.selectComputer")}>
            <Select
              id={localSelectId}
              name="local_mcp_computer"
              value={chosenComputer()?.id ?? ""}
              onChange={(event) => setSelectedComputerId(event.currentTarget.value)}
            >
              <For each={eligibleComputers()}>
                {(computer) => <option value={computer.id}>{computerOptionLabel(computer)}</option>}
              </For>
            </Select>
          </Field>
        </Show>
        <div class="plugin-manual__local-actions">
          <Show when={!detected}>
            <Button variant="quiet" size="sm" onClick={() => setLocalPickerOpen(false)}>
              {t("common.cancel")}
            </Button>
          </Show>
          <Show
            when={eligibleComputers().length > 0}
            fallback={
              <Show when={props.onOpenComputerPairing !== undefined}>
                <Button variant="quiet" size="sm" onClick={() => props.onOpenComputerPairing?.()}>
                  {t("plugins.manual.local.pairAction")}
                </Button>
              </Show>
            }
          >
            <Show when={props.onOpenComputerMcp !== undefined}>
              <Button
                variant="primary"
                size="sm"
                onClick={() => continueToComputerMcp(detected ? localInputCandidate() : undefined)}
              >
                {eligibleComputers().length === 1
                  ? t("plugins.manual.local.continueOn", {
                      name: eligibleComputers()[0]?.name ?? "",
                    })
                  : t("plugins.manual.local.continueSelected")}
              </Button>
            </Show>
          </Show>
        </div>
      </div>
    );
  }

  createEffect(
    () => chosenScope(),
    (_, previous) => {
      if (previous === undefined) return;
      setToken("");
      setAuthExtraOpen(false);
      setPastedLocalSnippet(null);
      props.onClearPersonalPreview?.();
    },
  );

  createEffect(
    () => personalPreview(),
    (preview) => {
      if (preview === null) return;
      setName(preview.name);
      setUrl(preview.url);
      setToken("");
      setAuthExtraOpen(false);
    },
  );

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy || !ready() || !props.allowCustomMcpUrls) return;
    const credential = token();
    if (personalPreview()?.auth_required && credential.trim() === "") {
      signIn();
      return;
    }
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
    if (props.busy || !ready() || !props.allowCustomMcpUrls) return;
    setToken("");
    void props
      .onSignIn({ name: name().trim(), url: url().trim(), scope: chosenScope() })
      .catch(() => undefined);
  }

  function previewUrl(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy || !urlReady() || localMatch() !== null) return;
    const trimmed = name().trim();
    void props
      .onPreviewUrl({ url: url().trim(), ...(trimmed === "" ? {} : { name: trimmed }) })
      .catch(() => undefined);
  }

  function previewPersonalUrl(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy || !urlReady() || localMatch() !== null || !props.onPreviewPersonalUrl) return;
    const trimmed = name().trim();
    void props
      .onPreviewPersonalUrl({ url: url().trim(), ...(trimmed === "" ? {} : { name: trimmed }) })
      .catch(() => undefined);
  }

  function resetPersonalPreview() {
    setToken("");
    setAuthExtraOpen(false);
    setPastedLocalSnippet(null);
    props.onClearPersonalPreview?.();
  }

  return (
    <Show
      when={props.allowCustomMcpUrls || personalPreview() !== null}
      fallback={
        <>
          <p class="panel__note" data-mcp-url-disabled="">
            {t("plugins.manual.url.disabled")}
          </p>
          <Show when={canRouteLocal()}>
            <Show
              when={localPickerOpen()}
              fallback={
                <div class="plugin-manual__local-link">
                  <Button
                    variant="link"
                    size="sm"
                    onClick={() => {
                      if (eligibleComputers().length === 1 && props.onOpenComputerMcp) {
                        continueToComputerMcp(undefined);
                      } else {
                        setLocalPickerOpen(true);
                      }
                    }}
                  >
                    {t("plugins.manual.local.entryLink")}
                  </Button>
                </div>
              }
            >
              {renderLocalGuide(false)}
            </Show>
          </Show>
        </>
      }
    >
      <Show when={props.isAdmin && !props.soloLocal}>
        <Field label={t("plugins.connection.scope")}>
          <SegmentedControl<"space" | "user">
            label={t("plugins.connection.scope")}
            value={chosenScope()}
            items={[
              { value: "space", label: t("plugins.connection.scope.space") },
              { value: "user", label: t("plugins.connection.scope.user") },
            ]}
            onChange={setScope}
          />
        </Field>
      </Show>
      <Show
        when={spacePackage()}
        fallback={
          <Show
            when={usePersonalPreview()}
            fallback={
              <form data-form="mcp-add" onSubmit={submit}>
                <div class="field-row">
                  <Field label={t("integrations.name")}>
                    <Input
                      name="server_name"
                      maxlength={RAW_MCP_NAME_MAX_LENGTH}
                      required
                      value={name()}
                      onInput={(event) => setName(event.currentTarget.value)}
                    />
                  </Field>
                  <Field label={t("integrations.address")}>
                    <Input
                      class="mono"
                      name="server_url"
                      inputmode="url"
                      placeholder="https://mcp.example.com"
                      required
                      value={url()}
                      onInput={(event) => setUrl(event.currentTarget.value)}
                    />
                  </Field>
                </div>
                <Field label={t("integrations.token")}>
                  <PasswordInput
                    name="server_token"
                    autocomplete="off"
                    value={token()}
                    onInput={(event) => setToken(event.currentTarget.value)}
                    showLabel={t("common.showSecret")}
                    hideLabel={t("common.hideSecret")}
                  />
                </Field>
                <div class="plugin-manual__actions">
                  <Button variant="quiet" disabled={props.busy || !ready()} onClick={signIn}>
                    {t("integrations.signInWithServer")}
                  </Button>
                  <Button variant="primary" type="submit" disabled={props.busy || !ready()}>
                    {t("integrations.add")}
                  </Button>
                </div>
              </form>
            }
          >
            <Show
              when={personalPreview()}
              fallback={
                <form data-form="mcp-personal-preview" onSubmit={previewPersonalUrl}>
                  <div class="field-row">
                    <Field
                      label={t("integrations.address")}
                      hint={t("plugins.manual.personal.hint")}
                    >
                      <Input
                        class="mono"
                        name="server_url"
                        inputmode="url"
                        placeholder="https://mcp.example.com/mcp"
                        required
                        value={url()}
                        onPaste={handleUrlPaste}
                        onInput={(event) => handleUrlInput(event.currentTarget.value)}
                      />
                    </Field>
                    <Field label={t("plugins.manual.url.nameOptional")}>
                      <Input
                        name="server_name"
                        maxlength={RAW_MCP_NAME_MAX_LENGTH}
                        value={name()}
                        onInput={(event) => setName(event.currentTarget.value)}
                      />
                    </Field>
                  </div>
                  <div class="plugin-manual__actions">
                    <Button
                      variant={localMatch() !== null ? "quiet" : "primary"}
                      type="submit"
                      disabled={props.busy || !urlReady() || localMatch() !== null}
                    >
                      {t("plugins.manual.url.preview")}
                    </Button>
                  </div>
                </form>
              }
            >
              {(preview) => (
                <form
                  class="plugin-manual__preview"
                  data-form="mcp-add"
                  data-personal-mcp-preview=""
                  onSubmit={submit}
                >
                  <div class="plugin-manual__preview-head">
                    <div class="plugin-manual__preview-title">
                      <h2>{preview().title ?? preview().name}</h2>
                      <StatePill
                        state={preview().auth_required ? "attention" : "connected"}
                        label={
                          preview().auth_required
                            ? t("plugins.connection.authRequired")
                            : t("plugins.manual.personal.public")
                        }
                      />
                    </div>
                    <p class="mono plugin-manual__preview-url">{preview().url}</p>
                    <Show when={preview().description}>
                      {(desc) => <p class="library__description">{desc()}</p>}
                    </Show>
                    <Show when={preview().resource_name}>
                      {(res) => (
                        <p class="panel__note">
                          {t("plugins.manual.personal.resource", { name: res() })}
                        </p>
                      )}
                    </Show>
                    <Show
                      when={
                        preview().resource_documentation &&
                        /^https?:\/\//i.test(preview().resource_documentation ?? "")
                          ? preview().resource_documentation
                          : null
                      }
                    >
                      {(doc) => (
                        <p class="panel__note">
                          <a href={doc()} target="_blank" rel="noopener noreferrer">
                            {doc()}
                          </a>
                        </p>
                      )}
                    </Show>
                    <Show when={preview().tool_count > 0}>
                      <div class="plugin-manual__preview-tools">
                        <span class="field__label">
                          {preview().tool_count === 1
                            ? t("plugins.manual.personal.toolsCount.one")
                            : t("plugins.manual.personal.toolsCount.many", {
                                count: preview().tool_count,
                              })}
                        </span>
                        <ul class="plugin-manual__tool-list">
                          <For each={preview().tools.slice(0, 6)}>
                            {(tool) => (
                              <li>
                                <span class="mono">{tool.name}</span>
                                <Show when={tool.description !== ""}>
                                  <span class="muted"> — {tool.description}</span>
                                </Show>
                              </li>
                            )}
                          </For>
                        </ul>
                        <Show when={preview().tool_count > 6}>
                          <p class="panel__note">
                            {preview().tool_count - 6 === 1
                              ? t("plugins.manual.personal.toolsMore.one")
                              : t("plugins.manual.personal.toolsMore.other", {
                                  count: preview().tool_count - 6,
                                })}
                          </p>
                        </Show>
                      </div>
                    </Show>
                  </div>

                  <Show
                    when={props.allowCustomMcpUrls}
                    fallback={
                      <>
                        <p class="panel__note" data-personal-mcp-admin-only="">
                          {t("plugins.manual.personal.adminInstallRequired")}
                        </p>
                        <div class="plugin-manual__actions">
                          <Button
                            variant="quiet"
                            disabled={props.busy}
                            onClick={resetPersonalPreview}
                          >
                            {t("common.back")}
                          </Button>
                        </div>
                      </>
                    }
                  >
                    <Field label={t("integrations.name")}>
                      <Input
                        name="server_name"
                        maxlength={RAW_MCP_NAME_MAX_LENGTH}
                        required
                        value={name()}
                        onInput={(event) => setName(event.currentTarget.value)}
                      />
                    </Field>

                    <Show
                      when={preview().auth_required}
                      fallback={
                        <>
                          <Disclosure
                            title={t("plugins.manual.personal.optionalAuth")}
                            open={authExtraOpen()}
                            onToggle={setAuthExtraOpen}
                          >
                            <div class="plugin-manual__optional-auth">
                              <Field label={t("integrations.token")}>
                                <PasswordInput
                                  name="server_token"
                                  autocomplete="off"
                                  value={token()}
                                  onInput={(event) => setToken(event.currentTarget.value)}
                                  showLabel={t("common.showSecret")}
                                  hideLabel={t("common.hideSecret")}
                                />
                              </Field>
                              <Button
                                variant="quiet"
                                size="sm"
                                disabled={props.busy || !ready()}
                                onClick={signIn}
                              >
                                {t("integrations.signInWithServer")}
                              </Button>
                            </div>
                          </Disclosure>
                          <div class="plugin-manual__actions">
                            <Button
                              variant="quiet"
                              disabled={props.busy}
                              onClick={resetPersonalPreview}
                            >
                              {props.catalogPreviewOnly
                                ? t("common.back")
                                : t("plugins.manual.personal.changeUrl")}
                            </Button>
                            <Button
                              variant="primary"
                              type="submit"
                              disabled={props.busy || !ready()}
                            >
                              {t("integrations.add")}
                            </Button>
                          </div>
                        </>
                      }
                    >
                      <Field label={t("integrations.token")}>
                        <PasswordInput
                          name="server_token"
                          autocomplete="off"
                          value={token()}
                          onInput={(event) => setToken(event.currentTarget.value)}
                          showLabel={t("common.showSecret")}
                          hideLabel={t("common.hideSecret")}
                        />
                      </Field>
                      <div class="plugin-manual__actions">
                        <Button
                          variant="quiet"
                          disabled={props.busy}
                          onClick={resetPersonalPreview}
                        >
                          {props.catalogPreviewOnly
                            ? t("common.back")
                            : t("plugins.manual.personal.changeUrl")}
                        </Button>
                        <Show
                          when={token().trim() !== ""}
                          fallback={
                            <Button
                              variant="primary"
                              disabled={props.busy || !ready()}
                              onClick={signIn}
                            >
                              {t("integrations.signInWithServer")}
                            </Button>
                          }
                        >
                          <Button variant="primary" type="submit" disabled={props.busy || !ready()}>
                            {t("integrations.connect")}
                          </Button>
                        </Show>
                      </div>
                    </Show>
                  </Show>
                </form>
              )}
            </Show>
          </Show>
        }
      >
        <form data-form="mcp-url-preview" onSubmit={previewUrl}>
          <div class="field-row">
            <Field label={t("integrations.address")} hint={t("plugins.manual.url.hint")}>
              <Input
                class="mono"
                name="server_url"
                inputmode="url"
                placeholder="https://mcp.example.com/mcp"
                required
                value={url()}
                onPaste={handleUrlPaste}
                onInput={(event) => handleUrlInput(event.currentTarget.value)}
              />
            </Field>
            <Field label={t("plugins.manual.url.nameOptional")}>
              <Input
                name="server_name"
                maxlength={PACKAGE_NAME_MAX_LENGTH}
                value={name()}
                onInput={(event) => setName(event.currentTarget.value)}
              />
            </Field>
          </div>
          <div class="plugin-manual__actions">
            <Button
              variant={localMatch() !== null ? "quiet" : "primary"}
              type="submit"
              disabled={props.busy || !urlReady() || localMatch() !== null}
            >
              {t("plugins.manual.url.preview")}
            </Button>
          </div>
        </form>
      </Show>
      <Show when={canRouteLocal() && personalPreview() === null}>
        <Show
          when={localMatch() !== null}
          fallback={
            <Show
              when={localPickerOpen()}
              fallback={
                <div class="plugin-manual__local-link">
                  <Button
                    variant="link"
                    size="sm"
                    onClick={() => {
                      if (eligibleComputers().length === 1 && props.onOpenComputerMcp) {
                        continueToComputerMcp(undefined);
                      } else {
                        setLocalPickerOpen(true);
                      }
                    }}
                  >
                    {t("plugins.manual.local.entryLink")}
                  </Button>
                </div>
              }
            >
              {renderLocalGuide(false)}
            </Show>
          }
        >
          {renderLocalGuide(true)}
        </Show>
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
          <Field label={t("skills.name")} hint={t("skills.nameHint")}>
            <Input
              name="skill_name"
              maxlength={64}
              required
              value={name()}
              onInput={(event) => setName(event.currentTarget.value)}
            />
          </Field>
          <Field label={t("skills.description")}>
            <Input
              name="skill_description"
              maxlength={1024}
              required
              value={description()}
              onInput={(event) => setDescription(event.currentTarget.value)}
            />
          </Field>
        </div>
        <Field label={t("skills.instructions")}>
          <Textarea
            class="library__textarea"
            name="skill_body"
            rows={6}
            value={body()}
            onInput={(event) => setBody(event.currentTarget.value)}
          />
        </Field>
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
                <Field label={t("skills.script.name")}>
                  <Input
                    class="mono"
                    name={`script_name_${index()}`}
                    maxlength={255}
                    value={script.name}
                    onInput={(event) => updateScript(script.id, "name", event.currentTarget.value)}
                  />
                </Field>
                <Field label={t("skills.script.content")}>
                  <Textarea
                    class="mono library__script__content"
                    name={`script_content_${index()}`}
                    rows={3}
                    value={script.content}
                    onInput={(event) =>
                      updateScript(script.id, "content", event.currentTarget.value)
                    }
                  />
                </Field>
                <IconButton
                  icon="minus"
                  size="md"
                  tone="danger-hover"
                  label={t("skills.script.remove")}
                  onClick={() =>
                    setScripts((current) =>
                      current.filter((candidate) => candidate.id !== script.id),
                    )
                  }
                />
              </div>
            )}
          </For>
          <Button
            variant="link"
            size="sm"
            icon="plus"
            onClick={() => setScripts((current) => [...current, draft()])}
          >
            {t("skills.addScript")}
          </Button>
        </div>
        <div class="plugin-manual__actions">
          <span class="panel__note">{t("skills.add.scriptsNote")}</span>
          <Button variant="primary" type="submit" disabled={props.busy || !ready()}>
            {t("skills.add")}
          </Button>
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
      <Field label={t("plugins.manual.source.label")} hint={t("plugins.manual.source.hint")}>
        <Input
          class="mono"
          name="plugin_source"
          inputmode="url"
          placeholder="https://github.com/example/plugin@<commit>"
          required
          value={props.source}
          onInput={(event) => props.onSource(event.currentTarget.value)}
        />
      </Field>
      <div class="plugin-manual__actions">
        <Button variant="primary" type="submit" disabled={props.busy || !ready()}>
          {t("plugins.manual.source.review")}
        </Button>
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
      <Show when={!props.catalogPreviewOnly}>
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
      </Show>
      <Show when={kind() === "mcp" && props.signInFallback}>
        {(address) => (
          <p class="plugin-manual__fallback" role="status" data-sign-in-fallback>
            <span>{t("integrations.signInBlocked")}</span>{" "}
            <a href={address()} target="_blank" rel="noopener noreferrer">
              {address()}
            </a>
          </p>
        )}
      </Show>
      <Show when={kind() === "mcp"}>
        <CustomMcp
          accountId={props.accountId}
          isAdmin={props.isAdmin}
          soloLocal={props.soloLocal === true}
          busy={props.busy}
          allowCustomMcpUrls={props.allowCustomMcpUrls}
          catalogPreviewOnly={props.catalogPreviewOnly === true}
          computers={props.computers ?? []}
          computeSupported={props.computeSupported === true}
          onAdd={props.onAddIntegration}
          onSignIn={props.onSignIn}
          onPreviewUrl={props.onPreviewUrl}
          onPreviewPersonalUrl={props.onPreviewPersonalUrl}
          personalPreview={props.personalPreview}
          onClearPersonalPreview={props.onClearPersonalPreview}
          onOpenComputerMcp={props.onOpenComputerMcp}
          onOpenComputerPairing={props.onOpenComputerPairing}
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
