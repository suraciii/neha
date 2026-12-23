// The Web search setting: how Bots look things up on the web and how they read
// a page, with a dedicated search backend, its key or SearXNG base URL, and a
// one-search Test. It stays folded to the current choice, so Models remains a
// list of Providers first; the read starts when the section appears, and a
// failed read never blocks the rest of the page.

import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type {
  CommandArgs,
  Commands,
  StoredWebSearchConfig,
  WebSearchConfigView,
  WebSearchMode,
  WebSearchProviderKind,
  WebSearchSettingsView,
  WebSearchTestResult,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input, Select } from "@/shared/ui/Field";
import Icon, { type IconName } from "@/shared/ui/Icon";
import PasswordInput from "@/shared/ui/PasswordInput";
import Radio from "@/shared/ui/Radio";
import { LoadingState } from "@/shared/ui/Spinner";
import type { SectionProps } from "./SectionProps";
import "./SettingsGroup.css";
import "./WebSearchSection.css";

export interface WebSearchSectionProps extends SectionProps {
  // The scope this section edits: the Space's configuration or the caller's
  // own. The server's edit permission decides whether the controls show.
  scope: "space" | "personal";
  // From the Models workbench. Standalone fixtures may omit it, and the
  // section then stays out of the way instead of offering a dead control.
  commands?: Commands;
}

const MODE_ORDER: WebSearchMode[] = ["auto", "prefer_native", "off"];
const MODE_LABEL: Record<WebSearchMode, MessageKey> = {
  auto: "settings.webSearch.mode.auto",
  prefer_native: "settings.webSearch.mode.preferNative",
  off: "settings.webSearch.mode.off",
};
const MODE_HINT: Record<WebSearchMode, MessageKey> = {
  auto: "settings.webSearch.mode.auto.hint",
  prefer_native: "settings.webSearch.mode.preferNative.hint",
  off: "settings.webSearch.mode.off.hint",
};
const MODE_ICON: Record<WebSearchMode, IconName> = {
  auto: "sparkles",
  prefer_native: "cpu",
  off: "wifi-off",
};
const PROVIDER_CHOICES: WebSearchProviderKind[] = [
  "auto",
  "deepseek",
  "tavily",
  "brave",
  "searxng",
];
const PROVIDER_LABEL: Record<WebSearchProviderKind, MessageKey> = {
  auto: "settings.webSearch.provider.auto",
  deepseek: "settings.webSearch.provider.deepseek",
  tavily: "settings.webSearch.provider.tavily",
  brave: "settings.webSearch.provider.brave",
  searxng: "settings.webSearch.provider.searxng",
};
const PROVIDER_HINT: Record<WebSearchProviderKind, MessageKey> = {
  auto: "settings.webSearch.provider.auto.hint",
  deepseek: "settings.webSearch.provider.deepseek.hint",
  tavily: "settings.webSearch.provider.tavily.hint",
  brave: "settings.webSearch.provider.brave.hint",
  searxng: "settings.webSearch.provider.searxng.hint",
};
const KEY_LABEL: Partial<Record<WebSearchProviderKind, MessageKey>> = {
  deepseek: "settings.webSearch.key.deepseek",
  tavily: "settings.webSearch.key.tavily",
  brave: "settings.webSearch.key.brave",
};
const KEY_PLACEHOLDER: Partial<Record<WebSearchProviderKind, MessageKey>> = {
  deepseek: "settings.webSearch.key.placeholder.deepseek",
  tavily: "settings.webSearch.key.placeholder.tavily",
  brave: "settings.webSearch.key.placeholder.brave",
};

const EMPTY_CONFIG: WebSearchConfigView = {
  mode: "auto",
  provider: "auto",
  has_api_key: false,
  has_dedicated_key: false,
};

function modeLabel(mode: WebSearchMode): string {
  return t(MODE_LABEL[mode]);
}

function providerLabel(provider: WebSearchProviderKind): string {
  const key = PROVIDER_LABEL[provider];
  return key === undefined ? provider : t(key);
}

// The dedicated backends that carry a key; SearXNG is keyless and Automatic
// reuses a DeepSeek Provider or the Deployment's hosted search.
function needsKey(provider: WebSearchProviderKind): boolean {
  return provider === "deepseek" || provider === "tavily" || provider === "brave";
}

// Mirrors the server's key slots: Automatic and DeepSeek Search share the
// DeepSeek Search slot, so switching between them keeps a saved key.
function keySlot(provider: WebSearchProviderKind): WebSearchProviderKind {
  return provider === "auto" || provider === "deepseek" ? "deepseek" : provider;
}

// Mirrors the server's rule for a SearXNG base URL: http or https, no
// credentials, no query, and no fragment.
function validateBaseUrl(raw: string): string | null {
  const value = raw.trim();
  if (value === "") return t("settings.webSearch.baseUrl.required");
  try {
    const url = new URL(value);
    const plain =
      (url.protocol === "http:" || url.protocol === "https:") &&
      url.hostname !== "" &&
      url.username === "" &&
      url.password === "" &&
      url.search === "" &&
      url.hash === "";
    return plain ? null : t("settings.webSearch.baseUrl.invalid");
  } catch {
    return t("settings.webSearch.baseUrl.invalid");
  }
}

// One line that names what is configured: the mode first, then the dedicated
// provider and its key presence or SearXNG base URL.
function configSummary(config: WebSearchConfigView): string {
  if (config.mode === "off") return t("settings.webSearch.mode.off");
  const parts = [modeLabel(config.mode)];
  if (config.provider !== "auto") {
    parts.push(providerLabel(config.provider));
    if (config.provider === "searxng") {
      parts.push(
        config.base_url !== undefined && config.base_url.trim() !== ""
          ? config.base_url
          : t("settings.webSearch.baseUrl.missingShort"),
      );
    } else {
      parts.push(
        !config.has_api_key
          ? t("settings.webSearch.key.missingShort")
          : config.has_dedicated_key
            ? t("settings.webSearch.key.savedShort")
            : t("settings.webSearch.key.reusedShort"),
      );
    }
  } else if (config.has_dedicated_key) {
    parts.push(t("settings.webSearch.key.savedShort"));
  }
  return parts.join(" · ");
}

// The draft's provider: the choices this client edits, falling back to
// Automatic when a record names a provider it cannot show.
function draftProvider(provider: WebSearchProviderKind): WebSearchProviderKind {
  return PROVIDER_CHOICES.includes(provider) ? provider : "auto";
}

export default function WebSearchSection(props: WebSearchSectionProps) {
  const [status, setStatus] = createSignal<"idle" | "loading" | "ready" | "error">("idle");
  const [view, setView] = createSignal<WebSearchSettingsView | null>(null);
  const [open, setOpen] = createSignal(false);
  const [mode, setMode] = createSignal<WebSearchMode>("auto");
  const [provider, setProvider] = createSignal<WebSearchProviderKind>("auto");
  const [baseUrl, setBaseUrl] = createSignal("");
  const [baseUrlError, setBaseUrlError] = createSignal<string | null>(null);
  const [apiKey, setApiKey] = createSignal("");
  const [clearKey, setClearKey] = createSignal(false);
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [testing, setTesting] = createSignal(false);
  const [testState, setTestState] = createSignal<"idle" | "ok" | "error">("idle");
  const [testResult, setTestResult] = createSignal<WebSearchTestResult | null>(null);
  const [testError, setTestError] = createSignal<string | null>(null);
  let generation = 0;
  let testGeneration = 0;

  // The stored configuration of this section's scope. The Space always has
  // one; a Personal scope without its own record reads as the default.
  const stored = (): WebSearchConfigView => {
    const current = view();
    if (current === null) return EMPTY_CONFIG;
    return props.scope === "personal" ? (current.personal ?? EMPTY_CONFIG) : current.space;
  };
  const editable = () => {
    const current = view();
    if (current === null) return false;
    return props.scope === "personal" ? current.can_edit_personal : current.can_edit_space;
  };
  const hasSavedKey = () => stored().has_api_key;
  const hasDedicatedKey = () => stored().has_dedicated_key;

  function resetTest() {
    testGeneration += 1;
    setTesting(false);
    setTestState("idle");
    setTestResult(null);
    setTestError(null);
  }

  // A draft reset reads the scope's stored value, so reopening the fold shows
  // what is saved instead of an abandoned edit.
  function resetDraft(current: WebSearchSettingsView | null) {
    const config =
      current === null
        ? EMPTY_CONFIG
        : props.scope === "personal"
          ? (current.personal ?? EMPTY_CONFIG)
          : current.space;
    setMode(config.mode);
    setProvider(draftProvider(config.provider));
    setBaseUrl(config.base_url ?? "");
    setBaseUrlError(null);
    setApiKey("");
    setClearKey(false);
    setSaveError(null);
    resetTest();
  }

  async function load() {
    const commands = props.commands;
    if (!commands) return;
    const current = ++generation;
    setStatus("loading");
    try {
      const answer = await commands.command("web_search_get");
      if (current !== generation) return;
      setView(answer);
      resetDraft(answer);
      setStatus("ready");
    } catch {
      if (current !== generation) return;
      setStatus("error");
    }
  }

  // A section shown for the first time reads its configuration once. The
  // scope components unmount when the reader leaves Models or switches scope,
  // so this is also the refresh after a return.
  let loaded = false;
  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown || loaded) return;
      loaded = true;
      void load();
    },
  );
  onCleanup(() => {
    generation += 1;
    testGeneration += 1;
  });

  function toggle(next: boolean) {
    setOpen(next);
    if (next) resetDraft(view());
  }

  // A provider or base URL change re-binds the key slot on the server, so the
  // draft must not carry a key typed for the previous backend.
  function chooseProvider(next: WebSearchProviderKind) {
    if (next === provider()) return;
    setProvider(next);
    setApiKey("");
    setClearKey(false);
    setBaseUrlError(null);
    resetTest();
  }

  const summary = createMemo(() => {
    if (view() === null) {
      return status() === "error" ? t("settings.webSearch.unavailable") : t("common.loading");
    }
    return configSummary(stored());
  });

  // The configuration Runs the reader starts here actually use; it differs
  // when a Personal choice overrides this Space, or the Deployment supplies
  // the search. The fold names it instead of silently showing another value.
  const effectiveLine = () => {
    const current = view();
    return current === null ? null : configSummary(current.effective);
  };
  const effectiveDiffers = () => {
    const current = view();
    if (current === null) return false;
    // Compare the lines the reader sees, so a difference that does not change
    // the display (such as a reused Provider key under Automatic) adds no
    // repeated "Runs you start here use: Automatic" note.
    return effectiveLine() !== configSummary(stored());
  };

  const providerHint = () => t(PROVIDER_HINT[provider()]);
  // A saved key belongs to the provider it was saved for; switching provider
  // drops it on save, so the hint says so before the reader saves.
  const keyRebinding = () =>
    hasDedicatedKey() && keySlot(stored().provider) !== keySlot(provider());

  const keyHint = () => {
    if (clearKey()) return t("settings.webSearch.key.hint.clear");
    if (keyRebinding()) return t("settings.webSearch.key.hint.rebound");
    return hasSavedKey()
      ? t("settings.webSearch.key.hint.saved")
      : t("settings.webSearch.key.hint.none");
  };

  async function save() {
    const commands = props.commands;
    if (!commands || saving() || !editable()) return;
    if (provider() === "searxng") {
      const invalid = validateBaseUrl(baseUrl());
      if (invalid !== null) {
        setBaseUrlError(invalid);
        return;
      }
    }
    const current = ++generation;
    const key = apiKey().trim();
    const clear = clearKey() && key === "";
    const config: StoredWebSearchConfig = {
      mode: mode(),
      provider: provider(),
      ...(provider() === "searxng" ? { base_url: baseUrl().trim() } : {}),
    };
    const args = {
      config,
      clear_api_key: clear,
      ...(key === "" ? {} : { api_key: key }),
    } satisfies CommandArgs<"space_web_search_set">;
    setSaving(true);
    setSaveError(null);
    props.onNote(null);
    try {
      const answer =
        props.scope === "personal"
          ? await commands.command("personal_web_search_set", args)
          : await commands.command("space_web_search_set", args);
      if (current !== generation) return;
      setView(answer);
      resetDraft(answer);
      setOpen(false);
      props.onNote("settings.webSearch.saved");
    } catch (error) {
      if (current !== generation) return;
      setSaveError(messageFor(error));
    } finally {
      if (current === generation) setSaving(false);
    }
  }

  // Test always reads the saved scope configuration, not the draft, and never
  // carries the key back into the page.
  async function runTest() {
    const commands = props.commands;
    if (!commands || testing() || saving() || !editable()) return;
    const current = ++testGeneration;
    setTesting(true);
    setTestState("idle");
    setTestResult(null);
    setTestError(null);
    try {
      const result = await commands.command("web_search_test", {
        personal: props.scope === "personal",
      });
      if (current !== testGeneration) return;
      if (result.ok) {
        setTestResult(result);
        setTestState("ok");
      } else {
        setTestError(result.error ?? t("settings.webSearch.test.error"));
        setTestState("error");
      }
    } catch (error) {
      if (current !== testGeneration) return;
      setTestError(messageFor(error));
      setTestState("error");
    } finally {
      if (current === testGeneration) setTesting(false);
    }
  }

  // Nothing to offer when the embedding surface has no command channel.
  if (props.commands === undefined) return null;

  return (
    <div class="settings-group web-search">
      <Disclosure
        class="settings-fold web-search__fold"
        summaryClass="settings-fold__summary"
        open={open()}
        onToggle={toggle}
        summary={
          <>
            <span class="settings-fold__text">
              <span class="settings-fold__label">{t("settings.webSearch.title")}</span>
            </span>
            <span class="settings-fold__value" data-web-search-summary={props.scope}>
              {summary()}
            </span>
          </>
        }
      >
        <Show when={open()}>
          <div class="web-search__body">
            <p class="field__hint">{t("settings.webSearch.intro")}</p>
            <Show when={status() === "loading" && view() === null}>
              <LoadingState class="rows__empty" label={t("common.loading")} />
            </Show>
            <Show when={status() === "error"}>
              <Banner
                tone="error"
                retryLabel={t("common.retry")}
                retryDisabled={status() === "loading"}
                onRetry={() => void load()}
              >
                {t("settings.webSearch.loadFailed")}
              </Banner>
            </Show>
            <Show when={view()}>
              {(settings) => (
                <Show
                  when={editable()}
                  fallback={
                    <div class="web-search__readonly">
                      <DetailRow
                        label={t("settings.webSearch.title")}
                        note={effectiveLine() ?? undefined}
                      >
                        <span class="web-search__value">{summary()}</span>
                      </DetailRow>
                      <p class="panel__note">
                        {props.scope === "personal" && settings().personal === undefined
                          ? t("settings.webSearch.personalUnavailable")
                          : t("settings.webSearch.readOnly")}
                      </p>
                    </div>
                  }
                >
                  <Show when={effectiveDiffers()}>
                    <p class="field__hint" role="note">
                      {t("settings.webSearch.effectiveDiffers", {
                        value: effectiveLine() ?? "",
                      })}
                    </p>
                  </Show>
                  <Field label={t("settings.webSearch.mode")}>
                    <div
                      class="rows web-search__choices"
                      role="radiogroup"
                      aria-label={t("settings.webSearch.mode")}
                    >
                      <For each={MODE_ORDER}>
                        {(choice) => (
                          <Radio
                            class="row settings-choice"
                            name={`web_search_mode_${props.scope}`}
                            value={choice}
                            checked={mode() === choice}
                            disabled={saving()}
                            onChange={() => setMode(choice)}
                          >
                            <span class="settings-choice__icon">
                              <Icon name={MODE_ICON[choice]} size="sm" />
                            </span>
                            <span class="row__text">
                              <span class="row__name">{t(MODE_LABEL[choice])}</span>
                              <span class="row__meta">{t(MODE_HINT[choice])}</span>
                            </span>
                          </Radio>
                        )}
                      </For>
                    </div>
                  </Field>
                  <Show when={mode() !== "off"}>
                    <Field label={t("settings.webSearch.provider")} hint={providerHint()}>
                      <Select
                        name="web_search_provider"
                        value={provider()}
                        disabled={saving()}
                        onChange={(event) =>
                          chooseProvider(event.currentTarget.value as WebSearchProviderKind)
                        }
                      >
                        <For each={PROVIDER_CHOICES}>
                          {(choice) => <option value={choice}>{t(PROVIDER_LABEL[choice])}</option>}
                        </For>
                      </Select>
                    </Field>
                    <Show when={provider() === "searxng"}>
                      <Field
                        label={t("settings.webSearch.baseUrl")}
                        hint={t("settings.webSearch.baseUrl.hint")}
                        error={baseUrlError() ?? undefined}
                      >
                        <Input
                          type="url"
                          name="web_search_base_url"
                          value={baseUrl()}
                          placeholder={t("settings.webSearch.baseUrl.placeholder")}
                          autocomplete="off"
                          spellcheck={false}
                          disabled={saving()}
                          onInput={(event) => {
                            setBaseUrl(event.currentTarget.value);
                            if (baseUrlError() !== null) setBaseUrlError(null);
                          }}
                        />
                      </Field>
                    </Show>
                    <Show
                      when={needsKey(provider()) || (provider() === "auto" && hasDedicatedKey())}
                    >
                      <Field
                        label={t(KEY_LABEL[provider()] ?? "settings.webSearch.key.deepseek")}
                        hint={keyHint()}
                      >
                        <PasswordInput
                          name="web_search_api_key"
                          value={apiKey()}
                          placeholder={t(
                            KEY_PLACEHOLDER[provider()] ??
                              "settings.webSearch.key.placeholder.deepseek",
                          )}
                          showLabel={t("common.showSecret")}
                          hideLabel={t("common.hideSecret")}
                          autocomplete="off"
                          spellcheck={false}
                          disabled={saving() || clearKey()}
                          onInput={(event) => {
                            setApiKey(event.currentTarget.value);
                            if (clearKey()) setClearKey(false);
                          }}
                        />
                      </Field>
                      <Show when={hasDedicatedKey() && !keyRebinding()}>
                        <Checkbox
                          class="web-search__clear"
                          checked={clearKey()}
                          disabled={saving()}
                          onChange={(checked) => {
                            setClearKey(checked);
                            if (checked) setApiKey("");
                          }}
                        >
                          {t("settings.webSearch.key.clear")}
                        </Checkbox>
                      </Show>
                    </Show>
                  </Show>
                  <Show when={saveError()}>{(why) => <Banner tone="error">{why()}</Banner>}</Show>
                  <div class="web-search__actions">
                    <Button
                      variant="primary"
                      size="sm"
                      loading={saving()}
                      disabled={saving()}
                      onClick={() => void save()}
                    >
                      {t("settings.webSearch.save")}
                    </Button>
                    <Button
                      variant="quiet"
                      size="sm"
                      loading={testing()}
                      disabled={saving() || testing()}
                      onClick={() => void runTest()}
                    >
                      {t("settings.webSearch.test")}
                    </Button>
                  </div>
                  <p class="field__hint">{t("settings.webSearch.test.hint")}</p>
                  <Show when={testState() === "ok" && testResult()}>
                    {(result) => (
                      <Banner tone="success" data-web-search-test="ok">
                        {result().result_count === 1
                          ? t("settings.webSearch.test.ok.one", {
                              provider: result().provider_name,
                            })
                          : t("settings.webSearch.test.ok.many", {
                              provider: result().provider_name,
                              count: result().result_count,
                            })}
                      </Banner>
                    )}
                  </Show>
                  <Show when={testState() === "error" && testError()}>
                    {(message) => (
                      <Banner tone="error" data-web-search-test="error">
                        {message()}
                      </Banner>
                    )}
                  </Show>
                </Show>
              )}
            </Show>
          </div>
        </Show>
      </Disclosure>
    </div>
  );
}
