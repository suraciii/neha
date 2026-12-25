//! Operator Deployment hosted web-search settings: backend, SearXNG base
//! URL, per-1,000-call price (0 is Free), sealed API key management, and a
//! one-search Test. A Space without its own Web search setting uses this
//! backend, so the section sits beside Deployment Models.

import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import type {
  StoredWebSearchConfig,
  WebSearchMode,
  WebSearchProviderKind,
  WebSearchTestResult,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import {
  formatCreditsPer1k,
  MICRO_USD_PER_USD,
  milliCreditsToInput,
  parseCreditsInputToMilli,
} from "@/shared/lib/usage";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input, Select } from "@/shared/ui/Field";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PasswordInput from "@/shared/ui/PasswordInput";
import { LoadingState } from "@/shared/ui/Spinner";
import type { AdminBillingController } from "../model/adminBillingActions";

interface AdminWebSearchSectionProps {
  billing: AdminBillingController;
  busy: boolean;
}

const PROVIDER_CHOICES: WebSearchProviderKind[] = [
  "auto",
  "deepseek",
  "tavily",
  "brave",
  "searxng",
];

const MODE_CHOICES: WebSearchMode[] = ["auto", "prefer_native", "off"];

const MODE_LABEL: Record<WebSearchMode, MessageKey> = {
  auto: "console.admin.webSearch.mode.auto",
  prefer_native: "console.admin.webSearch.mode.preferNative",
  off: "console.admin.webSearch.mode.off",
};

const MODE_HINT: Record<WebSearchMode, MessageKey> = {
  auto: "console.admin.webSearch.mode.auto.hint",
  prefer_native: "console.admin.webSearch.mode.preferNative.hint",
  off: "console.admin.webSearch.mode.off.hint",
};

const PROVIDER_LABEL: Record<WebSearchProviderKind, MessageKey> = {
  auto: "console.admin.webSearch.provider.auto",
  deepseek: "console.admin.webSearch.provider.deepseek",
  tavily: "console.admin.webSearch.provider.tavily",
  brave: "console.admin.webSearch.provider.brave",
  searxng: "console.admin.webSearch.provider.searxng",
};

function providerNeedsKey(provider: WebSearchProviderKind): boolean {
  return provider === "deepseek" || provider === "tavily" || provider === "brave";
}

// Mirrors the server's rule for a SearXNG base URL: http or https, no
// credentials, no query, and no fragment.
function validateBaseUrl(raw: string): string | null {
  const value = raw.trim();
  if (value === "") return t("console.admin.webSearch.baseUrl.required");
  try {
    const url = new URL(value);
    const plain =
      (url.protocol === "http:" || url.protocol === "https:") &&
      url.hostname !== "" &&
      url.username === "" &&
      url.password === "" &&
      url.search === "" &&
      url.hash === "";
    return plain ? null : t("console.admin.webSearch.baseUrl.invalid");
  } catch {
    return t("console.admin.webSearch.baseUrl.invalid");
  }
}

export default function AdminWebSearchSection(props: AdminWebSearchSectionProps) {
  const [mode, setMode] = createSignal<WebSearchMode>("auto");
  const [provider, setProvider] = createSignal<WebSearchProviderKind>("auto");
  const [baseUrl, setBaseUrl] = createSignal("");
  const [priceInput, setPriceInput] = createSignal("");
  const [apiKey, setApiKey] = createSignal("");
  const [baseUrlError, setBaseUrlError] = createSignal<string | null>(null);
  const [priceError, setPriceError] = createSignal<string | null>(null);
  const [armedClearKey, setArmedClearKey] = createSignal(false);
  const [savingKey, setSavingKey] = createSignal(false);
  const [testing, setTesting] = createSignal(false);
  const [testState, setTestState] = createSignal<"idle" | "ok" | "error">("idle");
  const [testResult, setTestResult] = createSignal<WebSearchTestResult | null>(null);
  const [testError, setTestError] = createSignal<string | null>(null);
  let testGeneration = 0;

  const view = () => props.billing.webSearch();

  function resetTest() {
    testGeneration += 1;
    setTesting(false);
    setTestState("idle");
    setTestResult(null);
    setTestError(null);
  }

  // The saved configuration is the source of the draft. It changes after a
  // read, a save, or a key change, so the draft never keeps a stale backend.
  createEffect(
    () => view(),
    (current) => {
      if (current === null) return;
      setMode(current.mode);
      setProvider(current.provider);
      setBaseUrl(current.base_url ?? "");
      setPriceInput(
        current.price_per_1k_micro_usd === undefined
          ? ""
          : milliCreditsToInput(current.price_per_1k_micro_usd),
      );
      setApiKey("");
      setBaseUrlError(null);
      setPriceError(null);
      setArmedClearKey(false);
      resetTest();
    },
  );

  // The section reads its configuration once when the Models tab mounts it.
  createEffect(
    () => props.billing.loadAdminWebSearch,
    (load) => {
      void load();
    },
  );
  onCleanup(() => {
    testGeneration += 1;
  });

  // A key belongs to the saved backend; a draft provider change means the
  // Operator must save the backend before the key controls target it.
  const draftMatchesSaved = () => {
    const current = view();
    return current !== null && current.provider === provider();
  };
  const keyed = () => providerNeedsKey(provider());
  const savedKeyLabel = () => {
    switch (provider()) {
      case "deepseek":
        return t("console.admin.webSearch.key.deepseek");
      case "tavily":
        return t("console.admin.webSearch.key.tavily");
      case "brave":
        return t("console.admin.webSearch.key.brave");
      default:
        return t("console.admin.webSearch.key");
    }
  };
  const keyHint = () => {
    const current = view();
    if (current === null) return "";
    if (current.provider !== provider()) return t("console.admin.webSearch.key.hint.saveFirst");
    if (!current.has_api_key) return t("console.admin.webSearch.key.hint.none");
    if (!current.has_dedicated_key && current.provider === "deepseek") {
      return t("console.admin.webSearch.key.hint.reused");
    }
    return t("console.admin.webSearch.key.hint.saved");
  };
  const keyStatus = () => {
    const current = view();
    if (current === null || !keyed() || current.provider !== provider()) return null;
    if (!current.has_api_key) return t("console.admin.webSearch.key.status.missing");
    if (!current.has_dedicated_key && current.provider === "deepseek") {
      return t("console.admin.webSearch.key.status.reused");
    }
    return t("console.admin.webSearch.key.status.saved");
  };

  function chooseMode(next: WebSearchMode) {
    if (next === mode()) return;
    setMode(next);
    resetTest();
  }

  function chooseProvider(next: WebSearchProviderKind) {
    if (next === provider()) return;
    setProvider(next);
    setBaseUrlError(null);
    setPriceError(null);
    setArmedClearKey(false);
    resetTest();
  }

  async function saveConfig(event: SubmitEvent) {
    event.preventDefault();
    const current = view();
    if (current === null || props.busy) return;
    setBaseUrlError(null);
    setPriceError(null);
    // Off is the only change: keep the saved backend so the Operator can turn
    // search back on without re-entering the price, Base URL, or key.
    if (mode() === "off") {
      await props.billing.updateWebSearch({
        mode: "off",
        provider: current.provider,
        ...(current.base_url === undefined ? {} : { base_url: current.base_url }),
        ...(current.price_per_1k_micro_usd === undefined
          ? {}
          : { price_per_1k_micro_usd: current.price_per_1k_micro_usd }),
      });
      return;
    }
    let baseUrlValue: string | undefined;
    if (provider() === "searxng") {
      const invalid = validateBaseUrl(baseUrl());
      if (invalid !== null) {
        setBaseUrlError(invalid);
        return;
      }
      baseUrlValue = baseUrl().trim();
    }
    let price: number | undefined;
    if (provider() !== "auto") {
      const parsed = parseCreditsInputToMilli(priceInput());
      if (parsed === null || parsed > 1_000_000 * MICRO_USD_PER_USD) {
        setPriceError(t("console.admin.webSearch.price.invalid"));
        return;
      }
      price = parsed;
    }
    const config: StoredWebSearchConfig = {
      mode: mode(),
      provider: provider(),
      ...(baseUrlValue === undefined ? {} : { base_url: baseUrlValue }),
      ...(price === undefined ? {} : { price_per_1k_micro_usd: price }),
    };
    await props.billing.updateWebSearch(config);
  }

  async function saveKey(event: SubmitEvent) {
    event.preventDefault();
    const key = apiKey().trim();
    if (key === "" || savingKey() || props.busy || !draftMatchesSaved() || !keyed()) {
      return;
    }
    setSavingKey(true);
    try {
      await props.billing.setWebSearchKey(key);
    } finally {
      setSavingKey(false);
    }
  }

  async function clearKey() {
    setArmedClearKey(false);
    await props.billing.clearWebSearchKey();
  }

  async function runTest() {
    if (testing() || props.busy) return;
    const saved = view();
    if (saved !== null && saved.mode === "off") {
      setTestState("error");
      setTestResult(null);
      setTestError(t("console.admin.webSearch.test.off"));
      return;
    }
    const generation = ++testGeneration;
    setTesting(true);
    setTestState("idle");
    setTestResult(null);
    setTestError(null);
    try {
      const result = await props.billing.testWebSearch();
      if (generation !== testGeneration) return;
      if (result.ok) {
        setTestResult(result);
        setTestState("ok");
      } else {
        setTestError(result.error ?? t("console.admin.webSearch.test.error"));
        setTestState("error");
      }
    } catch (reason) {
      if (generation !== testGeneration) return;
      setTestError(messageFor(reason));
      setTestState("error");
    } finally {
      if (generation === testGeneration) setTesting(false);
    }
  }

  return (
    <div class="host__card host__web-search">
      <h3>{t("console.admin.webSearch.title")}</h3>
      <p class="host__muted">{t("console.admin.webSearch.hint")}</p>
      <Show when={props.billing.loadingWebSearch() && view() === null}>
        <LoadingState label={t("common.loading")} />
      </Show>
      <Show when={view() === null && !props.billing.loadingWebSearch()}>
        <Banner
          tone="error"
          retryLabel={t("common.retry")}
          retryDisabled={props.billing.loadingWebSearch()}
          onRetry={() => void props.billing.loadAdminWebSearch()}
        >
          {t("console.admin.webSearch.loadFailed")}
        </Banner>
      </Show>
      <Show when={view()}>
        {(current) => (
          <>
            <form
              id="deployment-web-search-form"
              class="host__billing-form"
              onSubmit={(event) => void saveConfig(event)}
            >
              <div class="host__billing-grid">
                <Field label={t("console.admin.webSearch.mode")} hint={t(MODE_HINT[mode()])}>
                  <Select
                    name="deployment_web_search_mode"
                    value={mode()}
                    disabled={props.busy}
                    onChange={(event) => chooseMode(event.currentTarget.value as WebSearchMode)}
                  >
                    <For each={MODE_CHOICES}>
                      {(choice) => <option value={choice}>{t(MODE_LABEL[choice])}</option>}
                    </For>
                  </Select>
                </Field>
                <Show when={mode() !== "off"}>
                  <Field
                    label={t("console.admin.webSearch.provider")}
                    hint={t(`console.admin.webSearch.provider.${provider()}.hint`)}
                  >
                    <Select
                      name="deployment_web_search_provider"
                      value={provider()}
                      disabled={props.busy}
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
                      label={t("console.admin.webSearch.baseUrl")}
                      hint={t("console.admin.webSearch.baseUrl.hint")}
                      error={baseUrlError() ?? undefined}
                    >
                      <Input
                        type="url"
                        name="deployment_web_search_base_url"
                        placeholder={t("console.admin.webSearch.baseUrl.placeholder")}
                        value={baseUrl()}
                        autocomplete="off"
                        spellcheck={false}
                        disabled={props.busy}
                        onInput={(event) => {
                          setBaseUrl(event.currentTarget.value);
                          if (baseUrlError() !== null) setBaseUrlError(null);
                        }}
                      />
                    </Field>
                  </Show>
                  <Show when={provider() !== "auto"}>
                    <Field
                      label={t("console.admin.webSearch.price")}
                      hint={t("console.admin.webSearch.price.hint")}
                      error={priceError() ?? undefined}
                    >
                      <Input
                        class="host__num"
                        type="text"
                        name="deployment_web_search_price_usd"
                        inputmode="decimal"
                        value={priceInput()}
                        disabled={props.busy}
                        onInput={(event) => {
                          setPriceInput(event.currentTarget.value);
                          if (priceError() !== null) setPriceError(null);
                        }}
                      />
                    </Field>
                  </Show>
                </Show>
              </div>
              <Show
                when={
                  mode() !== "off" &&
                  draftMatchesSaved() &&
                  current().price_per_1k_micro_usd !== undefined
                }
              >
                <p class="host__muted">
                  {current().price_per_1k_micro_usd === 0
                    ? t("console.admin.webSearch.price.free")
                    : t("console.admin.webSearch.price.current", {
                        price: formatCreditsPer1k(current().price_per_1k_micro_usd ?? 0),
                      })}
                </p>
              </Show>
            </form>

            <Show when={mode() !== "off" && keyed()}>
              <form class="host__billing-form" onSubmit={(event) => void saveKey(event)}>
                <div class="host__billing-grid">
                  <Field label={savedKeyLabel()} hint={keyHint()}>
                    <PasswordInput
                      name="deployment_web_search_key"
                      value={apiKey()}
                      placeholder={t("console.admin.webSearch.key.placeholder")}
                      showLabel={t("common.showSecret")}
                      hideLabel={t("common.hideSecret")}
                      autocomplete="off"
                      spellcheck={false}
                      disabled={props.busy || savingKey() || !draftMatchesSaved()}
                      onInput={(event) => setApiKey(event.currentTarget.value)}
                    />
                  </Field>
                </div>
                <Show when={keyStatus()}>{(status) => <p class="host__muted">{status()}</p>}</Show>
                <div class="host__billing-actions">
                  <Button
                    variant="quiet"
                    type="submit"
                    loading={savingKey()}
                    disabled={
                      props.busy || savingKey() || !draftMatchesSaved() || apiKey().trim() === ""
                    }
                  >
                    {t("console.admin.webSearch.key.save")}
                  </Button>
                  <Show when={draftMatchesSaved() && current().has_dedicated_key}>
                    <InlineConfirm
                      armed={armedClearKey()}
                      label={t("console.admin.webSearch.key.clear")}
                      confirmLabel={t("console.admin.webSearch.key.clearConfirm")}
                      hint={t("console.admin.webSearch.key.clearHint")}
                      tone="danger"
                      disabled={props.busy || savingKey()}
                      onArm={() => setArmedClearKey(true)}
                      onCancel={() => setArmedClearKey(false)}
                      onConfirm={clearKey}
                    />
                  </Show>
                </div>
              </form>
            </Show>

            <div class="host__billing-actions host__web-search-actions">
              <Button
                variant="primary"
                type="submit"
                form="deployment-web-search-form"
                disabled={props.busy}
              >
                {t("console.admin.webSearch.save")}
              </Button>
              <Button
                variant="quiet"
                type="button"
                loading={testing()}
                disabled={props.busy || testing()}
                onClick={() => void runTest()}
              >
                {t("console.admin.webSearch.test")}
              </Button>
            </div>
            <p class="host__muted">{t("console.admin.webSearch.test.hint")}</p>
            <Show when={testState() === "ok" && testResult()}>
              {(result) => (
                <Banner tone="success" data-web-search-test="ok">
                  {result().result_count === 1
                    ? t("console.admin.webSearch.test.ok.one", {
                        provider: result().provider_name,
                      })
                    : t("console.admin.webSearch.test.ok.many", {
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
          </>
        )}
      </Show>
    </div>
  );
}
