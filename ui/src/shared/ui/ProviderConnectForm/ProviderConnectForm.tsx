import { createEffect, createSignal, For, Show } from "solid-js";
import type { CatalogVendor, ProviderProtocol, ThinkingLevel } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";

// How much thought a Model can give, cheapest first.
const LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

export interface ProviderConnectInput {
  vendor: string;
  apiKey: string;
  baseUrl: string | null;
  protocol: ProviderProtocol | null;
  thinking: ThinkingLevel | null;
}

export interface CustomProviderInput {
  baseUrl: string;
  apiKey: string;
  protocol: ProviderProtocol;
  model: string;
  contextLimit: number;
  maxOutput: number;
}

type ConnectMode = "catalog" | "custom";

export interface ProviderConnectFormProps {
  vendors: CatalogVendor[];
  busy: boolean;
  onConnect: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  onCancel: () => void;
  cancelInCustom?: boolean;
  submitLabel: string;
}

// The two ways of connecting a Provider. Settings and first run share the
// fields, mode choice, and secret-handling rules; each page owns the surface
// around them.
export default function ProviderConnectForm(props: ProviderConnectFormProps) {
  // Until the User chooses, the catalog wins as soon as its read lands. A
  // choice already made is never taken back by a late catalog answer.
  const [chosenMode, setChosenMode] = createSignal<ConnectMode | null>(null);
  const [vendor, setVendor] = createSignal("");
  const [apiKey, setApiKey] = createSignal("");
  const [catalogAdvanced, setCatalogAdvanced] = createSignal(false);
  const [catalogBaseUrl, setCatalogBaseUrl] = createSignal("");
  const [catalogProtocol, setCatalogProtocol] = createSignal("");
  const [thinking, setThinking] = createSignal("");
  const [customAdvanced, setCustomAdvanced] = createSignal(false);
  const [customBaseUrl, setCustomBaseUrl] = createSignal("");
  const [customProtocol, setCustomProtocol] = createSignal<ProviderProtocol>("chat_completions");
  const [model, setModel] = createSignal("");
  const [contextLimit, setContextLimit] = createSignal(128_000);
  const [maxOutput, setMaxOutput] = createSignal(8_192);
  const [error, setError] = createSignal<string | null>(null);

  const connectable = () => props.vendors.filter((entry) => entry.selectable);
  const known = () => props.vendors.find((entry) => entry.id === vendor());
  const mode = () => (connectable().length > 0 ? (chosenMode() ?? "catalog") : "custom");

  // A refreshed directory can remove the chosen vendor or the last catalog
  // entry. Neither a key nor an override may cross that change into a custom
  // endpoint. A custom form the User already chose keeps its own draft.
  createEffect(
    () => ({
      mode: mode(),
      vendor: vendor(),
      listed: connectable().some((entry) => entry.id === vendor()),
    }),
    (state, previous) => {
      if (previous === undefined) return;
      const modeChanged = state.mode !== previous.mode;
      const vendorRemoved =
        state.mode === "catalog" && previous.mode === "catalog" && previous.listed && !state.listed;
      if (!modeChanged && !vendorRemoved) return;
      setApiKey("");
      setVendor("");
      setError(null);
      if (modeChanged) clearCatalog();
      else clearCatalogOverrides();
    },
  );

  function clearCatalogOverrides() {
    setCatalogBaseUrl("");
    setCatalogProtocol("");
    setThinking("");
  }

  function clearCatalog() {
    setVendor("");
    clearCatalogOverrides();
    setCatalogAdvanced(false);
  }

  // The first keystroke in the custom form is a choice: a catalog answer that
  // lands after it must not replace the form or drop what was typed into it.
  function touchCustom() {
    setChosenMode("custom");
  }

  function chooseMode(next: ConnectMode) {
    if (props.busy || next === mode()) return;
    setChosenMode(next);
    // Neither mode lends its key to the other, and an error belongs to the
    // fields that were being answered.
    setApiKey("");
    setError(null);
    if (next === "catalog") clearCatalog();
  }

  function cancel() {
    setApiKey("");
    clearCatalog();
    setError(null);
    // First run's Cancel chooses the other way to connect. Settings supplies
    // an onCancel that closes its add form instead.
    setChosenMode("custom");
    props.onCancel();
  }

  async function connect(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy) return;
    const current = mode();
    if (current === "catalog") {
      if (
        vendor() === "" ||
        !connectable().some((entry) => entry.id === vendor()) ||
        apiKey().trim() === ""
      ) {
        setError(t("settings.providers.connect.required"));
        return;
      }
    } else if (customBaseUrl().trim() === "" || apiKey().trim() === "" || model().trim() === "") {
      setError(t("setup.provider.required"));
      return;
    }
    setError(null);
    const done =
      current === "catalog"
        ? await props.onConnect({
            vendor: vendor(),
            apiKey: apiKey(),
            baseUrl:
              catalogAdvanced() && catalogBaseUrl().trim() !== "" ? catalogBaseUrl().trim() : null,
            protocol:
              catalogAdvanced() && catalogProtocol() !== ""
                ? (catalogProtocol() as ProviderProtocol)
                : null,
            thinking: catalogAdvanced() && thinking() !== "" ? (thinking() as ThinkingLevel) : null,
          })
        : await props.onProvider({
            baseUrl: customBaseUrl().trim(),
            apiKey: apiKey(),
            protocol: customProtocol(),
            model: model().trim(),
            contextLimit: contextLimit(),
            maxOutput: maxOutput(),
          });
    // The key is never shown again, so the form starts over either way.
    setApiKey("");
    if (current === "catalog") {
      // A spent override is not kept for a retry; the vendor's protocol and
      // thinking choices remain until the vendor changes.
      setCatalogBaseUrl("");
      if (done) clearCatalog();
    }
  }

  return (
    <form class="provider-connect" onSubmit={(event) => void connect(event)}>
      <Show when={connectable().length > 0}>
        <fieldset class="provider-modes" aria-label={t("setup.provider.mode")}>
          <button
            class="provider-mode"
            type="button"
            aria-pressed={mode() === "catalog" ? "true" : "false"}
            onClick={() => chooseMode("catalog")}
          >
            {t("setup.provider.catalog")}
          </button>
          <button
            class="provider-mode"
            type="button"
            aria-pressed={mode() === "custom" ? "true" : "false"}
            onClick={() => chooseMode("custom")}
          >
            {t("setup.provider.custom")}
          </button>
        </fieldset>
      </Show>
      <Show when={mode() === "catalog"}>
        <p class="caption">{t("settings.providers.addHint")}</p>
      </Show>

      <Show
        when={mode() === "catalog"}
        fallback={
          <div class="field-row">
            <label class="field">
              <span class="field__label">{t("setup.baseUrl")}</span>
              <input
                class="input mono"
                name="base_url"
                inputmode="url"
                placeholder="http://127.0.0.1:8000/v1"
                required
                value={customBaseUrl()}
                onInput={(event) => {
                  touchCustom();
                  setCustomBaseUrl(event.currentTarget.value);
                }}
              />
              <span class="field__hint">{t("setup.baseUrl.hint")}</span>
            </label>
            <label class="field">
              <span class="field__label">{t("settings.providers.protocol")}</span>
              <select
                class="input"
                name="protocol"
                value={customProtocol()}
                onChange={(event) => {
                  touchCustom();
                  setCustomProtocol(event.currentTarget.value as ProviderProtocol);
                }}
              >
                <option value="chat_completions">{t("settings.protocol.chat_completions")}</option>
                <option value="openai_responses">{t("settings.protocol.openai_responses")}</option>
                <option value="anthropic_messages">
                  {t("settings.protocol.anthropic_messages")}
                </option>
              </select>
            </label>
          </div>
        }
      >
        <label class="field">
          <span class="field__label">{t("settings.providers.vendor")}</span>
          <select
            class="input"
            name="vendor"
            value={vendor()}
            onChange={(event) => {
              setVendor(event.currentTarget.value);
              setApiKey("");
              clearCatalogOverrides();
            }}
          >
            <option value="">{t("settings.providers.connect")}</option>
            <For each={connectable()}>
              {(entry) => <option value={entry.id}>{entry.name}</option>}
            </For>
          </select>
          <Show when={connectable().length === 0}>
            <span class="field__hint">{t("settings.providers.vendor.empty")}</span>
          </Show>
        </label>
      </Show>

      <label class="field">
        <span class="field__label">{t("setup.apiKey")}</span>
        <input
          class="input"
          name="api_key"
          type="password"
          autocomplete="off"
          required={mode() === "custom"}
          aria-invalid={error() !== null ? "true" : "false"}
          value={apiKey()}
          onInput={(event) => {
            if (mode() === "custom") touchCustom();
            setApiKey(event.currentTarget.value);
          }}
        />
        <span class="field__hint">{t("setup.apiKey.hint")}</span>
      </label>

      <Show when={mode() === "custom"}>
        <label class="field">
          <span class="field__label">{t("setup.model")}</span>
          <input
            class="input mono"
            name="model"
            placeholder="example-chat"
            required
            value={model()}
            onInput={(event) => {
              touchCustom();
              setModel(event.currentTarget.value);
            }}
          />
          <span class="field__hint">{t("setup.model.hint")}</span>
        </label>

        <button
          class="link-btn"
          type="button"
          aria-expanded={customAdvanced() ? "true" : "false"}
          onClick={() => {
            touchCustom();
            setCustomAdvanced((open) => !open);
          }}
        >
          <Icon name={customAdvanced() ? "chevron-up" : "chevron-down"} size="sm" />
          {t("setup.advanced")}
        </button>
        <Show when={customAdvanced()}>
          <div class="field-row">
            <label class="field">
              <span class="field__label">{t("setup.contextLimit")}</span>
              <input
                class="input mono"
                name="context_limit"
                type="number"
                min="1"
                value={contextLimit()}
                onInput={(event) => {
                  touchCustom();
                  setContextLimit(Number(event.currentTarget.value));
                }}
              />
            </label>
            <label class="field">
              <span class="field__label">{t("setup.maxOutput")}</span>
              <input
                class="input mono"
                name="max_output"
                type="number"
                min="1"
                value={maxOutput()}
                onInput={(event) => {
                  touchCustom();
                  setMaxOutput(Number(event.currentTarget.value));
                }}
              />
            </label>
          </div>
        </Show>
      </Show>

      <Show when={mode() === "catalog"}>
        <button
          class="link-btn"
          type="button"
          aria-expanded={catalogAdvanced() ? "true" : "false"}
          onClick={() => setCatalogAdvanced((open) => !open)}
        >
          <Icon name={catalogAdvanced() ? "chevron-up" : "chevron-down"} size="sm" />
          {t("setup.advanced")}
        </button>

        <Show when={catalogAdvanced()}>
          <div class="field-row">
            <label class="field">
              <span class="field__label">{t("settings.providers.baseUrl")}</span>
              <input
                class="input mono"
                name="connect_base_url"
                inputmode="url"
                placeholder={known()?.api ?? ""}
                value={catalogBaseUrl()}
                onInput={(event) => setCatalogBaseUrl(event.currentTarget.value)}
              />
            </label>
            <label class="field">
              <span class="field__label">{t("settings.providers.protocol")}</span>
              <select
                class="input"
                name="connect_protocol"
                value={catalogProtocol()}
                onChange={(event) => setCatalogProtocol(event.currentTarget.value)}
              >
                <option value="">{t("settings.providers.protocol.default")}</option>
                <option value="chat_completions">{t("settings.protocol.chat_completions")}</option>
                <option value="openai_responses">{t("settings.protocol.openai_responses")}</option>
                <option value="anthropic_messages">
                  {t("settings.protocol.anthropic_messages")}
                </option>
              </select>
            </label>
          </div>
          <label class="field">
            <span class="field__label">{t("settings.providers.thinking")}</span>
            <select
              class="input"
              name="connect_thinking"
              value={thinking()}
              onChange={(event) => setThinking(event.currentTarget.value)}
            >
              <option value="">{t("bot.model.default")}</option>
              <For each={LEVELS}>
                {(level) => <option value={level}>{t(`level.${level}`)}</option>}
              </For>
            </select>
          </label>
        </Show>
      </Show>

      <Show when={error()}>
        <p class="field__error" role="alert">
          {error()}
        </p>
      </Show>

      <div class="provider-connect__actions">
        <Show when={mode() === "catalog" || props.cancelInCustom === true}>
          <button class="btn btn--quiet" type="button" onClick={cancel}>
            {t("common.cancel")}
          </button>
        </Show>
        <button class="btn btn--primary" type="submit" disabled={props.busy}>
          {props.busy ? t("setup.connecting") : props.submitLabel}
          <Show when={mode() === "custom"}>
            <Icon name="arrow-right" size="sm" />
          </Show>
        </button>
      </div>
    </form>
  );
}
