import { createSignal, For, Show } from "solid-js";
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

export interface ProviderConnectFormProps {
  vendors: CatalogVendor[];
  busy: boolean;
  onConnect: (input: ProviderConnectInput) => Promise<boolean>;
  onCancel: () => void;
  submitLabel: string;
}

// The catalog half of connecting a Provider. Settings and first run share the
// fields and the secret-handling rules; each page owns the surface around them.
export default function ProviderConnectForm(props: ProviderConnectFormProps) {
  const [vendor, setVendor] = createSignal("");
  const [apiKey, setApiKey] = createSignal("");
  const [advanced, setAdvanced] = createSignal(false);
  const [baseUrl, setBaseUrl] = createSignal("");
  const [protocol, setProtocol] = createSignal("");
  const [thinking, setThinking] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);

  const connectable = () => props.vendors.filter((entry) => entry.selectable);
  const known = () => props.vendors.find((entry) => entry.id === vendor());

  function clearSecretAndOverrides() {
    // A key and an override belong to the vendor they were given for.
    setApiKey("");
    setBaseUrl("");
    setProtocol("");
    setThinking("");
  }

  function cancel() {
    clearSecretAndOverrides();
    setVendor("");
    setAdvanced(false);
    setError(null);
    props.onCancel();
  }

  async function connect(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy) return;
    if (vendor() === "" || apiKey().trim() === "") {
      setError(t("settings.providers.connect.required"));
      return;
    }
    setError(null);
    const done = await props.onConnect({
      vendor: vendor(),
      apiKey: apiKey(),
      baseUrl: advanced() && baseUrl().trim() !== "" ? baseUrl().trim() : null,
      protocol: advanced() && protocol() !== "" ? (protocol() as ProviderProtocol) : null,
      thinking: advanced() && thinking() !== "" ? (thinking() as ThinkingLevel) : null,
    });
    // The key is never shown again, so the form starts over either way.
    setApiKey("");
    setBaseUrl("");
    if (done) {
      setVendor("");
      setProtocol("");
      setThinking("");
      setAdvanced(false);
    }
  }

  return (
    <form class="provider-connect" onSubmit={(event) => void connect(event)}>
      <label class="field">
        <span class="field__label">{t("settings.providers.vendor")}</span>
        <select
          class="input"
          name="vendor"
          value={vendor()}
          onChange={(event) => {
            setVendor(event.currentTarget.value);
            clearSecretAndOverrides();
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

      <label class="field">
        <span class="field__label">{t("setup.apiKey")}</span>
        <input
          class="input"
          name="api_key"
          type="password"
          autocomplete="off"
          aria-invalid={error() !== null ? "true" : "false"}
          value={apiKey()}
          onInput={(event) => setApiKey(event.currentTarget.value)}
        />
        <span class="field__hint">{t("setup.apiKey.hint")}</span>
      </label>

      <button
        class="link-btn"
        type="button"
        aria-expanded={advanced() ? "true" : "false"}
        onClick={() => setAdvanced((open) => !open)}
      >
        <Icon name={advanced() ? "chevron-up" : "chevron-down"} size="sm" />
        {t("setup.advanced")}
      </button>

      <Show when={advanced()}>
        <div class="field-row">
          <label class="field">
            <span class="field__label">{t("settings.providers.baseUrl")}</span>
            <input
              class="input mono"
              name="connect_base_url"
              inputmode="url"
              placeholder={known()?.api ?? ""}
              value={baseUrl()}
              onInput={(event) => setBaseUrl(event.currentTarget.value)}
            />
          </label>
          <label class="field">
            <span class="field__label">{t("settings.providers.protocol")}</span>
            <select
              class="input"
              name="connect_protocol"
              value={protocol()}
              onChange={(event) => setProtocol(event.currentTarget.value)}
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

      <Show when={error()}>
        <p class="field__error" role="alert">
          {error()}
        </p>
      </Show>

      <div class="provider-connect__actions">
        <button class="btn btn--quiet" type="button" onClick={cancel}>
          {t("common.cancel")}
        </button>
        <button class="btn btn--primary" type="submit" disabled={props.busy}>
          {props.busy ? t("setup.connecting") : props.submitLabel}
        </button>
      </div>
    </form>
  );
}
