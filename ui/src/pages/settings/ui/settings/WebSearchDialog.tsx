// The one dialog a reader uses to change how Bots find search results. It edits
// a draft, so nothing changes until Save. Test runs one search with what is
// saved; Save and test applies the draft first. A key belongs to the service it
// was saved for, so switching service asks before dropping it, and leaving with
// unsaved changes asks first too.
import { createSignal, createUniqueId, For, onCleanup, Show, untrack } from "solid-js";
import type {
  CommandArgs,
  Commands,
  StoredWebSearchConfig,
  WebSearchProviderKind,
  WebSearchSettingsView,
  WebSearchTestResult,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import PasswordInput from "@/shared/ui/PasswordInput";
import Radio from "@/shared/ui/Radio";
import type { SectionNote } from "./SectionProps";
import {
  EMPTY_CONFIG,
  KEY_LABEL,
  KEY_PLACEHOLDER,
  keySlot,
  METHOD_HINT,
  METHOD_LABEL,
  METHOD_ORDER,
  methodOf,
  needsKey,
  PROVIDER_LABEL,
  providerLabel,
  type SearchMethod,
  serviceChoices,
  serviceHintKey,
  serviceLabelKey,
  validateBaseUrl,
} from "./webSearchLabels";
import "./WebSearchSection.css";

// How the draft treats a saved key: keep it, or drop it on save.
type KeyDraft = "keep" | "remove";

const METHOD_ICON: Record<SearchMethod, "sparkles" | "cpu" | "globe"> = {
  auto: "sparkles",
  native: "cpu",
  direct: "globe",
};

// What one choice stores. Direct names one dedicated service and falls back to
// the first of them; Automatic stores no service at all, and Prefer native
// keeps whichever backup it was given.
function writeConfig(
  method: SearchMethod,
  provider: WebSearchProviderKind,
  baseUrl: string,
): StoredWebSearchConfig {
  if (method === "auto") return { mode: "auto", provider: "auto" };
  const service = method === "direct" && provider === "auto" ? "deepseek" : provider;
  return {
    mode: method === "native" ? "prefer_native" : "auto",
    provider: service,
    ...(service === "searxng" ? { base_url: baseUrl.trim() } : {}),
  };
}

export interface WebSearchDialogProps {
  scope: "space" | "personal";
  view: WebSearchSettingsView;
  commands: Commands;
  onClose: () => void;
  // The settings a save produced, so the row reports what is now stored.
  onSaved: (view: WebSearchSettingsView) => void;
  onNote: (note: SectionNote | null) => void;
}

export default function WebSearchDialog(props: WebSearchDialogProps) {
  const storedView = () =>
    props.scope === "personal" ? (props.view.personal ?? EMPTY_CONFIG) : props.view.space;
  const stored = (): StoredWebSearchConfig => {
    const config = storedView();
    return {
      mode: config.mode,
      provider: config.provider,
      ...(config.base_url === undefined ? {} : { base_url: config.base_url }),
    };
  };
  const editable = () =>
    props.scope === "personal" ? props.view.can_edit_personal : props.view.can_edit_space;

  // Opening the dialog snapshots what is stored: the draft starts from the
  // saved configuration, and a later save replaces it through `onSaved`.
  const initial = untrack(stored);
  const initialMethod = methodOf(initial);
  // Each method keeps its own service, so visiting another method never
  // rewrites the one the reader was configuring.
  const [method, setMethod] = createSignal<SearchMethod>(initialMethod);
  const [nativeChoice, setNativeChoice] = createSignal<WebSearchProviderKind>(
    initialMethod === "native" ? initial.provider : "auto",
  );
  const [directChoice, setDirectChoice] = createSignal<WebSearchProviderKind>(
    initialMethod === "direct" ? initial.provider : "deepseek",
  );
  const [baseUrl, setBaseUrl] = createSignal(
    initial.provider === "searxng" ? (initial.base_url ?? "") : "",
  );
  const [baseUrlError, setBaseUrlError] = createSignal<string | null>(null);
  const [apiKey, setApiKey] = createSignal("");
  const [keyDraft, setKeyDraft] = createSignal<KeyDraft>("keep");
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [testing, setTesting] = createSignal(false);
  const [testState, setTestState] = createSignal<"idle" | "ok" | "error">("idle");
  const [testResult, setTestResult] = createSignal<WebSearchTestResult | null>(null);
  const [testError, setTestError] = createSignal<string | null>(null);
  const [pending, setPending] = createSignal<"save" | "test" | null>(null);
  const [leaving, setLeaving] = createSignal(false);
  let saveGeneration = 0;
  let testGeneration = 0;
  const titleId = createUniqueId();

  onCleanup(() => {
    saveGeneration += 1;
    testGeneration += 1;
  });

  // The service the draft names: Automatic has none, Prefer native may name a
  // backup, and Direct names the one service that answers every search.
  const provider = (): WebSearchProviderKind => {
    if (method() === "auto") return "auto";
    return method() === "native" ? nativeChoice() : directChoice();
  };
  const savedSlot = () => keySlot(stored().provider);
  // The draft a stored configuration stands for, so a visit to another method
  // is not mistaken for an edit. A successful save moves it forward, which is
  // what makes Test after a save re-test the saved settings instead of writing
  // the same draft again.
  const [baseline, setBaseline] = createSignal<StoredWebSearchConfig>(
    writeConfig(initialMethod, initial.provider, initial.base_url ?? ""),
  );

  const dirty = () => {
    const next = writeConfig(method(), provider(), baseUrl());
    const saved = baseline();
    return (
      next.mode !== saved.mode ||
      next.provider !== saved.provider ||
      (next.base_url ?? "") !== (saved.base_url ?? "") ||
      apiKey() !== "" ||
      keyDraft() === "remove"
    );
  };

  // A saved dedicated key belongs to the service slot and base URL it was saved
  // with; switching either drops it, which the reader confirms before saving.
  const hasStoredKey = () => storedView().has_dedicated_key;
  const keyBound = () =>
    hasStoredKey() &&
    savedSlot() === keySlot(provider()) &&
    (stored().base_url ?? "") === (writeConfig(method(), provider(), baseUrl()).base_url ?? "");
  const keyUnbound = () => hasStoredKey() && !keyBound();
  // A key can be edited for a keyed service, and for Automatic when this scope
  // already stores the DeepSeek Search key Automatic falls back to.
  const keyService = (): "deepseek" | "tavily" | "brave" | null => {
    const named = provider();
    if (needsKey(named)) return named;
    return hasStoredKey() && savedSlot() === keySlot(named) ? "deepseek" : null;
  };
  const invalid = () => (provider() === "searxng" ? validateBaseUrl(baseUrl()) : null);
  const testLabel = () => {
    if (dirty()) return t("settings.webSearch.saveAndTest");
    if (testState() === "error") return t("settings.webSearch.testAgain");
    return t("settings.webSearch.test");
  };
  const keyHint = () => {
    if (keyDraft() === "remove") return t("settings.webSearch.key.hint.clear");
    if (apiKey() !== "") return t("settings.webSearch.key.hint.entered");
    if (keyBound()) return t("settings.webSearch.key.hint.saved");
    if (keyUnbound()) return t("settings.webSearch.key.hint.rebound");
    return t("settings.webSearch.key.hint.none");
  };

  // A change of method or service drops a key typed for the previous backend:
  // the server binds a key to the service and base URL it arrived with.
  function resetKey() {
    setApiKey("");
    setKeyDraft("keep");
    setBaseUrlError(null);
    setSaveError(null);
  }

  function resetTest() {
    testGeneration += 1;
    setTesting(false);
    setTestState("idle");
    setTestResult(null);
    setTestError(null);
  }

  function chooseMethod(choice: SearchMethod) {
    if (choice === method()) return;
    setMethod(choice);
    resetKey();
    resetTest();
  }

  function chooseService(service: WebSearchProviderKind) {
    if (service === provider()) return;
    if (method() === "native") setNativeChoice(service);
    else setDirectChoice(service);
    if (service === "searxng" && baseUrl() === "") setBaseUrl(stored().base_url ?? "");
    resetKey();
    resetTest();
  }

  function requestClose() {
    if (saving()) return;
    if (dirty()) {
      setLeaving(true);
      return;
    }
    props.onClose();
  }

  async function runTest() {
    const current = ++testGeneration;
    setTesting(true);
    setTestState("idle");
    setTestResult(null);
    setTestError(null);
    try {
      const result = await props.commands.command("web_search_test", {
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

  async function commit(test: boolean, confirmed = false) {
    if (saving() || testing() || !editable()) return;
    const invalidUrl = invalid();
    if (invalidUrl !== null) {
      setBaseUrlError(invalidUrl);
      return;
    }
    if (!dirty()) {
      if (test) await runTest();
      return;
    }
    if (keyUnbound() && !confirmed) {
      setPending(test ? "test" : "save");
      return;
    }
    setPending(null);
    const current = ++saveGeneration;
    const key = apiKey().trim();
    const args = {
      config: writeConfig(method(), provider(), baseUrl()),
      clear_api_key: keyDraft() === "remove",
      ...(key === "" ? {} : { api_key: key }),
    } satisfies CommandArgs<"space_web_search_set">;
    setSaving(true);
    setSaveError(null);
    props.onNote(null);
    try {
      const answer =
        props.scope === "personal"
          ? await props.commands.command("personal_web_search_set", args)
          : await props.commands.command("space_web_search_set", args);
      if (current !== saveGeneration) return;
      setBaseline(args.config);
      setApiKey("");
      setKeyDraft("keep");
      props.onSaved(answer);
      props.onNote("settings.webSearch.saved");
      if (!test) {
        props.onClose();
        return;
      }
      await runTest();
    } catch (error) {
      if (current !== saveGeneration) return;
      setSaveError(messageFor(error));
    } finally {
      if (current === saveGeneration) setSaving(false);
    }
  }

  return (
    <>
      <DialogShell
        size="md"
        class="web-search-dialog"
        title={t("settings.webSearch.mode")}
        titleId={titleId}
        closeLabel={t("common.close")}
        busy={saving()}
        onClose={requestClose}
        onEscape={() => {
          if (!dirty()) return true;
          setLeaving(true);
          return false;
        }}
        customFooter={
          <footer class="dialog__foot web-search-dialog__foot">
            <Button
              class="web-search-dialog__test"
              variant="link"
              disabled={saving() || testing()}
              loading={testing()}
              onClick={() => void commit(true)}
            >
              {testLabel()}
            </Button>
            <div class="web-search-dialog__actions">
              <Show
                when={dirty()}
                fallback={
                  <Button variant="quiet" disabled={saving()} onClick={() => props.onClose()}>
                    {t("settings.webSearch.done")}
                  </Button>
                }
              >
                <Button variant="quiet" disabled={saving()} onClick={requestClose}>
                  {t("common.cancel")}
                </Button>
                <Button
                  variant="primary"
                  disabled={saving() || testing()}
                  loading={saving()}
                  onClick={() => void commit(false)}
                >
                  {t("common.save")}
                </Button>
              </Show>
            </div>
          </footer>
        }
      >
        <div class="web-search-dialog__body">
          <div
            class="rows web-search-dialog__methods"
            role="radiogroup"
            aria-label={t("settings.webSearch.mode")}
          >
            <For each={METHOD_ORDER}>
              {(choice) => (
                <Radio
                  class="row settings-choice web-search-dialog__method"
                  name={`web_search_method_${props.scope}`}
                  value={choice}
                  checked={method() === choice}
                  disabled={saving()}
                  onChange={() => chooseMethod(choice)}
                >
                  <span class="settings-choice__icon" aria-hidden="true">
                    <Icon name={METHOD_ICON[choice]} size="sm" />
                  </span>
                  <span class="row__text">
                    <span class="row__name">{t(METHOD_LABEL[choice])}</span>
                    <span class="row__meta">{t(METHOD_HINT[choice])}</span>
                  </span>
                </Radio>
              )}
            </For>
          </div>
          <Show when={method() !== "auto"}>
            <Field label={t(serviceLabelKey(method()))} hint={t(serviceHintKey(provider()))}>
              <Select
                name={`web_search_provider_${props.scope}`}
                value={provider()}
                disabled={saving()}
                onChange={(event) =>
                  chooseService(event.currentTarget.value as WebSearchProviderKind)
                }
              >
                <For each={serviceChoices(method())}>
                  {(choice) => <option value={choice}>{t(PROVIDER_LABEL[choice])}</option>}
                </For>
              </Select>
            </Field>
          </Show>
          <Show when={provider() === "searxng"}>
            <Field
              label={t("settings.webSearch.baseUrl")}
              hint={t("settings.webSearch.baseUrl.hint")}
              error={baseUrlError() ?? undefined}
            >
              <Input
                type="url"
                name={`web_search_base_url_${props.scope}`}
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
          <Show when={keyService()}>
            {(service) => (
              <div class="web-search-dialog__key">
                <div class="web-search-dialog__key-head">
                  <span class="web-search-dialog__key-status">
                    <Icon name="key" size="sm" />
                    {keyHint()}
                  </span>
                  <Show when={keyBound() || keyDraft() === "remove"}>
                    <Button
                      variant="link"
                      disabled={saving()}
                      onClick={() => {
                        setKeyDraft(keyDraft() === "remove" ? "keep" : "remove");
                        setApiKey("");
                      }}
                    >
                      {keyDraft() === "remove"
                        ? t("settings.webSearch.key.undo")
                        : t("settings.webSearch.key.clear")}
                    </Button>
                  </Show>
                </div>
                <Field label={t(KEY_LABEL[service()])} hint={t(KEY_PLACEHOLDER[service()])}>
                  <PasswordInput
                    name={`web_search_api_key_${props.scope}`}
                    value={apiKey()}
                    showLabel={t("common.showSecret")}
                    hideLabel={t("common.hideSecret")}
                    autocomplete="off"
                    spellcheck={false}
                    disabled={saving() || keyDraft() === "remove"}
                    onInput={(event) => setApiKey(event.currentTarget.value)}
                  />
                </Field>
                <Show when={keyUnbound()}>
                  <p class="web-search-dialog__caution">
                    {t("settings.webSearch.key.reboundCaution", {
                      provider: providerLabel(savedSlot()),
                    })}
                  </p>
                </Show>
              </div>
            )}
          </Show>
          <Show when={saveError()}>
            {(why) => (
              <Banner
                tone="error"
                retryLabel={t("common.retry")}
                retryDisabled={saving()}
                onRetry={() => void commit(false)}
              >
                {why()}
              </Banner>
            )}
          </Show>
          <Show when={testState() === "ok" && testResult()}>
            {(result) => (
              <Banner tone="success" data-web-search-test="ok">
                {result().result_count === 1
                  ? t("settings.webSearch.test.ok.one", { provider: result().provider_name })
                  : t("settings.webSearch.test.ok.many", {
                      provider: result().provider_name,
                      count: result().result_count,
                    })}
              </Banner>
            )}
          </Show>
          <Show when={testState() === "error" && testError()}>
            {(message) => (
              <Banner
                tone="error"
                data-web-search-test="error"
                retryLabel={t("settings.webSearch.testAgain")}
                retryDisabled={saving() || testing()}
                onRetry={() => void commit(true)}
              >
                {message()}
              </Banner>
            )}
          </Show>
        </div>
      </DialogShell>
      <Show when={leaving()}>
        <ConfirmDialog
          title={t("settings.webSearch.discard.title")}
          message={t("settings.webSearch.discard.message")}
          tone="danger"
          cancelLabel={t("settings.webSearch.discard.keep")}
          confirmLabel={t("settings.webSearch.discard.confirm")}
          closeLabel={t("common.close")}
          onCancel={() => setLeaving(false)}
          onConfirm={() => {
            setLeaving(false);
            props.onClose();
          }}
        />
      </Show>
      <Show when={pending()}>
        {(which) => (
          <ConfirmDialog
            title={t("settings.webSearch.key.rebind.title")}
            message={t("settings.webSearch.key.rebind.message", {
              provider: providerLabel(savedSlot()),
            })}
            tone="danger"
            cancelLabel={t("settings.webSearch.key.rebind.back")}
            confirmLabel={
              which() === "test"
                ? t("settings.webSearch.key.rebind.saveAndTest")
                : t("settings.webSearch.key.rebind.save")
            }
            closeLabel={t("common.close")}
            busy={saving()}
            onCancel={() => setPending(null)}
            onConfirm={() => void commit(which() === "test", true)}
          />
        )}
      </Show>
    </>
  );
}
