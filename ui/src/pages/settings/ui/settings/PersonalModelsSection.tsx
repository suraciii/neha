import { createMemo, createSignal, For, Show } from "solid-js";
import type {
  CatalogPreview,
  CatalogVendor,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import ProviderConnectForm, { type CustomProviderInput } from "@/shared/ui/ProviderConnectForm";
import type { SettingsReadStatus } from "../../model/store";
import { ModelLine } from "../ModelSection";

function providerName(provider: Provider, vendors: CatalogVendor[]): string {
  const known = vendors.find((vendor) => vendor.id === provider.vendor);
  if (known) return known.name;
  try {
    return new URL(provider.base_url).host;
  } catch {
    return provider.base_url;
  }
}

export default function PersonalModelsSection(props: {
  shown: boolean;
  providers: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  providersStatus: SettingsReadStatus;
  allowPersonalProviders: boolean;
  busy: boolean;
  onRefreshProviders: () => Promise<void>;
  onConnect: (input: {
    vendor: string;
    apiKey: string;
    baseUrl: string | null;
    protocol: ProviderProtocol | null;
    thinking: ThinkingLevel | null;
    personal?: boolean;
  }) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  onRefresh: (provider: string) => Promise<boolean>;
  onReplaceKey: (provider: string, apiKey: string) => Promise<boolean>;
  onRemove: (provider: string) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onPreviewCatalog: (
    vendor: string,
    protocol: ProviderProtocol | null,
  ) => Promise<CatalogPreview | null>;
  onPreviewProvider: (input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    metadataVendor: string | null;
  }) => Promise<ProviderPreviewResult | null>;
}) {
  const [open, setOpen] = createSignal<string | null>(null);
  const [adding, setAdding] = createSignal(false);
  const [armedRemove, setArmedRemove] = createSignal<string | null>(null);
  const [replacing, setReplacing] = createSignal<string | null>(null);
  const [replacement, setReplacement] = createSignal("");
  const [note, setNote] = createSignal<string | null>(null);

  const personalProviders = createMemo(() =>
    props.providers.filter((provider) => provider.scope === "personal"),
  );
  const modelsOf = (providerId: string) =>
    props.models.filter((model) => model.provider === providerId);

  async function refresh(providerId: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRefresh(providerId)) setNote(t("settings.providers.refreshed"));
  }

  async function replaceKey(providerId: string) {
    if (props.busy || replacement().trim() === "") return;
    setNote(null);
    if (await props.onReplaceKey(providerId, replacement().trim())) {
      setReplacing(null);
      setReplacement("");
      setNote(t("settings.providers.keySaved"));
    }
  }

  async function remove(providerId: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRemove(providerId)) {
      setArmedRemove(null);
      setOpen(null);
      setNote(t("settings.providers.removed"));
    }
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section settings-models">
        <h2 class="settings-section__title">{t("settings.section.personal-models")}</h2>
        <p class="settings-section__meta">{t("settings.personalModels.hint")}</p>

        <Show when={!props.allowPersonalProviders}>
          <p class="panel__note">{t("settings.personalModels.disabled")}</p>
        </Show>

        <Show when={note()}>
          <p class="panel__note settings-models__note" role="status">
            {note()}
          </p>
        </Show>

        <Show when={props.providersStatus === "error"}>
          <div class="panel__foot panel__foot--end">
            <p class="panel__note">{t("settings.read.error")}</p>
            <button
              class="btn btn--quiet"
              type="button"
              onClick={() => void props.onRefreshProviders()}
            >
              {t("common.retry")}
            </button>
          </div>
        </Show>

        <Show
          when={personalProviders().length > 0}
          fallback={
            <Show when={props.providersStatus === "ready"}>
              <p class="rows__empty">{t("settings.personalModels.empty")}</p>
            </Show>
          }
        >
          <div class="rows">
            <For each={personalProviders()}>
              {(provider) => (
                <Show
                  when={open() === provider.id}
                  fallback={
                    <div class="row">
                      <span class="provider-line__name">
                        {providerName(provider, props.vendors)}
                      </span>
                      <Show when={armedRemove() !== provider.id}>
                        <button
                          class="row-action"
                          type="button"
                          aria-expanded="false"
                          onClick={() => {
                            setNote(null);
                            setOpen(provider.id);
                          }}
                        >
                          {t("settings.models.edit")}
                        </button>
                      </Show>
                      <InlineConfirm
                        armed={armedRemove() === provider.id}
                        label={t("settings.providers.remove")}
                        confirmLabel={t("settings.providers.remove.confirm")}
                        hint={t("settings.providers.remove.hint")}
                        disabled={props.busy}
                        actionClass="row-action row-action--danger"
                        onArm={() => setArmedRemove(provider.id)}
                        onCancel={() => setArmedRemove(null)}
                        onConfirm={() => remove(provider.id)}
                      />
                    </div>
                  }
                >
                  <div class="provider-open">
                    <div class="provider-line">
                      <span class="provider-line__name">
                        {providerName(provider, props.vendors)}
                      </span>
                      <button
                        class="row-action"
                        type="button"
                        aria-expanded="true"
                        onClick={() => setOpen(null)}
                      >
                        {t("settings.models.collapse")}
                      </button>
                    </div>
                    <div class="provider-group">
                      <span class="provider-key">
                        <span class="provider-key__label">{t("setup.apiKey")}</span>
                        <span class="key-state">
                          <span class="dot" />
                          {t("settings.providers.configured")}
                        </span>
                        <Show when={replacing() !== provider.id}>
                          <button
                            class="row-action"
                            type="button"
                            disabled={props.busy}
                            onClick={() => {
                              setNote(null);
                              setReplacement("");
                              setReplacing(provider.id);
                            }}
                          >
                            {t("settings.providers.replace")}
                          </button>
                        </Show>
                      </span>
                      <Show when={replacing() === provider.id}>
                        <form
                          class="provider-replace"
                          onSubmit={(event) => {
                            event.preventDefault();
                            void replaceKey(provider.id);
                          }}
                        >
                          <input
                            class="input"
                            name="replace_personal_api_key"
                            type="password"
                            autocomplete="off"
                            aria-label={t("settings.providers.replace.label")}
                            value={replacement()}
                            onInput={(event) => setReplacement(event.currentTarget.value)}
                          />
                          <button
                            class="btn btn--quiet"
                            type="button"
                            onClick={() => {
                              setReplacing(null);
                              setReplacement("");
                            }}
                          >
                            {t("common.cancel")}
                          </button>
                          <button
                            class="btn btn--primary"
                            type="submit"
                            disabled={props.busy || replacement().trim() === ""}
                          >
                            {props.busy ? t("common.working") : t("common.save")}
                          </button>
                        </form>
                      </Show>

                      <div class="provider-models__head">
                        <span class="provider-group__title">{t("settings.models.group")}</span>
                        <button
                          class="row-action"
                          type="button"
                          disabled={props.busy}
                          onClick={() => void refresh(provider.id)}
                        >
                          {props.busy ? t("common.working") : t("settings.providers.refresh")}
                        </button>
                      </div>

                      <For each={modelsOf(provider.id)}>
                        {(model) => (
                          <ModelLine
                            model={model}
                            vendors={props.vendors}
                            admin
                            vendor={provider.vendor}
                            protocol={provider.protocol}
                            busy={props.busy}
                            onSet={props.onSet}
                            onReset={props.onReset}
                          />
                        )}
                      </For>
                    </div>
                  </div>
                </Show>
              )}
            </For>
          </div>
        </Show>

        <Show when={props.allowPersonalProviders}>
          <Show
            when={adding()}
            fallback={
              <button
                class="btn btn--quiet btn--wide"
                type="button"
                onClick={() => {
                  setNote(null);
                  setOpen(null);
                  setAdding(true);
                }}
              >
                <Icon name="plus" size="sm" />
                {t("settings.personalModels.add")}
              </button>
            }
          >
            <div class="model-add">
              <span class="model-add__title">{t("settings.personalModels.add")}</span>
              <ProviderConnectForm
                vendors={props.vendors}
                busy={props.busy}
                cancelInCustom
                onConnect={async (input) => {
                  setNote(null);
                  const done = await props.onConnect({ ...input, personal: true });
                  if (done) {
                    setAdding(false);
                    setNote(t("settings.providers.added"));
                  }
                  return done;
                }}
                onProvider={async (input) => {
                  setNote(null);
                  const done = await props.onProvider({ ...input, personal: true });
                  if (done) {
                    setAdding(false);
                    setNote(t("settings.providers.added"));
                  }
                  return done;
                }}
                onPreviewCatalog={props.onPreviewCatalog}
                onPreviewProvider={props.onPreviewProvider}
                onCancel={() => setAdding(false)}
                submitLabel={t("setup.connect")}
              />
            </div>
          </Show>
        </Show>
      </section>
    </Show>
  );
}
