import { createSignal, For, Show } from "solid-js";
import type { CatalogVendor, Provider, ProviderProtocol, ProviderTestResult } from "@/shared/api";
import { t } from "@/shared/i18n";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import ProviderConnectionTest from "@/shared/ui/ProviderConnectionTest";
import type { ProviderEditChanges, ProviderEditOutcome } from "../../model/settings";

// The one dialog that edits a Provider's own fields. A catalog Provider keeps
// its address and Models; a custom Provider may move its endpoint and choose
// which catalog supplies the inherited metadata. The API key is optional: an
// empty field keeps the saved key and the Space never shows it back.
export default function ProviderEditDialog(props: {
  provider: Provider;
  vendors: CatalogVendor[];
  busy: boolean;
  onClose: () => void;
  onSave: (changes: ProviderEditChanges) => Promise<ProviderEditOutcome>;
  onTest: (input: {
    provider?: string;
    base_url?: string;
    protocol?: ProviderProtocol;
    api_key?: string;
    metadata_vendor?: string;
  }) => Promise<ProviderTestResult>;
}) {
  const custom = () => props.provider.vendor === null;
  const [name, setName] = createSignal(props.provider.name ?? "");
  const [apiKey, setApiKey] = createSignal("");
  const [showKey, setShowKey] = createSignal(false);
  const [baseUrl, setBaseUrl] = createSignal(props.provider.base_url);
  const [protocol, setProtocol] = createSignal<ProviderProtocol>(
    props.provider.protocol as ProviderProtocol,
  );
  const [metadataVendor, setMetadataVendor] = createSignal(props.provider.metadata_vendor ?? "");
  const [advanced, setAdvanced] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  const connectable = () => props.vendors.filter((vendor) => vendor.selectable);

  const addressChanged = () =>
    custom() &&
    (baseUrl().trim() !== props.provider.base_url ||
      protocol() !== (props.provider.protocol as ProviderProtocol));
  const needsKeyForTest = () => addressChanged() && apiKey().trim() === "";

  function testInput() {
    const key = apiKey().trim();
    if (key === "") return { provider: props.provider.id };
    if (custom()) {
      return {
        base_url: baseUrl().trim(),
        protocol: protocol(),
        api_key: key,
      };
    }
    return {
      base_url: props.provider.base_url,
      protocol: props.provider.protocol as ProviderProtocol,
      api_key: key,
    };
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy) return;
    const changes: ProviderEditChanges = {};
    const nextName = name().trim();
    if (nextName !== (props.provider.name?.trim() ?? "")) changes.name = nextName;
    if (custom()) {
      const nextBaseUrl = baseUrl().trim();
      if (nextBaseUrl === "") {
        setError(t("settings.providers.edit.baseUrlRequired"));
        return;
      }
      if (nextBaseUrl !== props.provider.base_url) changes.base_url = nextBaseUrl;
      if (protocol() !== props.provider.protocol) changes.protocol = protocol();
      if (metadataVendor() !== (props.provider.metadata_vendor ?? "")) {
        changes.metadata_vendor = metadataVendor();
      }
    }
    const key = apiKey().trim();
    if (key !== "") changes.api_key = key;
    if (Object.keys(changes).length === 0) {
      props.onClose();
      return;
    }
    setError(null);
    const outcome = await props.onSave(changes);
    if (outcome.ok) props.onClose();
    else setError(outcome.message ?? t("settings.providers.edit.failed"));
  }

  return (
    <DialogShell
      title={t("settings.providers.edit")}
      closeLabel={t("common.close")}
      size="md"
      busy={props.busy}
      onClose={props.onClose}
      onSubmit={(event) => void save(event)}
      footer={{
        cancel: {
          label: t("common.cancel"),
          onClick: props.onClose,
          disabled: props.busy,
        },
        confirm: {
          label: props.busy ? t("common.working") : t("common.save"),
          disabled: props.busy,
        },
      }}
    >
      <div class="provider-edit">
        <label class="field">
          <span class="field__label">{t("settings.providers.rename.label")}</span>
          <input
            class="input"
            name="provider_edit_name"
            type="text"
            autocomplete="off"
            value={name()}
            onInput={(event) => setName(event.currentTarget.value)}
          />
          <span class="field__hint">{t("settings.providers.rename.clearHint")}</span>
        </label>

        <div class="field">
          <label class="field__label" for="provider_edit_api_key">
            {t("settings.providers.edit.apiKey")}
          </label>
          <div class="provider-key-field">
            <input
              id="provider_edit_api_key"
              class="input"
              name="provider_edit_api_key"
              type={showKey() ? "text" : "password"}
              autocomplete="off"
              value={apiKey()}
              onInput={(event) => setApiKey(event.currentTarget.value)}
            />
            <button
              class="icon-btn provider-key-field__toggle"
              type="button"
              aria-label={showKey() ? t("setup.apiKey.hide") : t("setup.apiKey.show")}
              title={showKey() ? t("setup.apiKey.hide") : t("setup.apiKey.show")}
              aria-pressed={showKey() ? "true" : "false"}
              onClick={() => setShowKey((shown) => !shown)}
            >
              <Icon name={showKey() ? "eye-off" : "eye"} size="sm" />
            </button>
          </div>
          <span class="field__hint">{t("settings.providers.edit.apiKey.keep")}</span>
        </div>

        <Show when={custom()}>
          <div class="field-row">
            <label class="field">
              <span class="field__label">{t("settings.providers.edit.baseUrl")}</span>
              <input
                class="input mono"
                name="provider_edit_base_url"
                inputmode="url"
                value={baseUrl()}
                onInput={(event) => setBaseUrl(event.currentTarget.value)}
              />
            </label>
            <label class="field">
              <span class="field__label">{t("settings.providers.protocol")}</span>
              <select
                class="input"
                name="provider_edit_protocol"
                value={protocol()}
                onChange={(event) => setProtocol(event.currentTarget.value as ProviderProtocol)}
              >
                <option value="chat_completions">{t("settings.protocol.chat_completions")}</option>
                <option value="openai_responses">{t("settings.protocol.openai_responses")}</option>
                <option value="anthropic_messages">
                  {t("settings.protocol.anthropic_messages")}
                </option>
              </select>
            </label>
          </div>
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
            <label class="field">
              <span class="field__label">{t("settings.providers.metadataVendor")}</span>
              <select
                class="input"
                name="provider_edit_metadata_vendor"
                value={metadataVendor()}
                onChange={(event) => setMetadataVendor(event.currentTarget.value)}
              >
                <option value="">{t("settings.providers.metadataVendor.none")}</option>
                <For each={connectable()}>
                  {(entry) => <option value={entry.id}>{entry.name}</option>}
                </For>
              </select>
              <span class="field__hint">{t("settings.providers.metadataVendor.hint")}</span>
            </label>
          </Show>
        </Show>

        <ProviderConnectionTest
          disabled={(custom() && baseUrl().trim() === "") || needsKeyForTest()}
          resetKey={[
            apiKey(),
            baseUrl(),
            protocol(),
            metadataVendor(),
            custom() ? "custom" : "catalog",
          ].join("|")}
          onTest={() => props.onTest(testInput())}
        />
        <p class="caption">
          {needsKeyForTest()
            ? t("settings.providers.edit.testNeedsKey")
            : t("settings.providers.edit.testHint")}
        </p>

        <Show when={error()}>
          <p class="field__error" role="alert">
            {error()}
          </p>
        </Show>
      </div>
    </DialogShell>
  );
}
