import { createMemo, createSignal, Show } from "solid-js";
import type {
  CatalogPreview,
  CatalogVendor,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { modelEnabled } from "@/shared/lib/modelPresentation";
import Icon from "@/shared/ui/Icon";
import ProviderConnectForm, {
  type CustomProviderInput,
  type ProviderConnectInput,
  type ProviderPreviewInput,
} from "@/shared/ui/ProviderConnectForm";
import type { SettingsReadStatus } from "../../model/store";
import ConnectedProviderCards from "./ConnectedProviderCards";

// The Personal Models section: the Providers this User connected for their own
// private Bots. It uses the same Provider card as the Space list, so a reader
// learns one layout; a Personal Model has no Space default action.
export default function PersonalModelsSection(props: {
  shown: boolean;
  // The unified Models workbench owns the section heading.
  embedded?: boolean;
  providers: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  providersStatus: SettingsReadStatus;
  allowPersonalProviders: boolean;
  busy: boolean;
  failure?: string | null;
  onRefreshProviders: () => Promise<void>;
  onConnect: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  onRefresh: (provider: string) => Promise<"endpoint" | "metadata" | false>;
  onTest: (provider: string) => Promise<ProviderTestResult>;
  onTestProvider?: (input: {
    provider?: string;
    baseUrl?: string;
    apiKey?: string;
    protocol?: ProviderProtocol;
    model?: string;
  }) => Promise<ProviderTestResult>;
  onAddModels: (provider: string, names: string[]) => Promise<boolean>;
  onRemoveModel: (provider: string, model: string) => Promise<boolean>;
  onSetModelsEnabled: (provider: string, models: string[], enabled: boolean) => Promise<boolean>;
  onEdit: (
    provider: string,
    changes: {
      enabled?: boolean;
      name?: string;
      base_url?: string;
      protocol?: ProviderProtocol;
      metadata_vendor?: string;
      api_key?: string;
    },
  ) => Promise<boolean>;
  onRemove: (provider: string) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onPreviewCatalog: (vendor: string, protocol: ProviderProtocol | null) => Promise<CatalogPreview>;
  onPreviewProvider: (input: ProviderPreviewInput) => Promise<ProviderPreviewResult>;
}) {
  const [enabledOnly, setEnabledOnly] = createSignal<Map<string, boolean>>(new Map());
  const toggleEnabledOnly = (provider: string, enabled: boolean) =>
    setEnabledOnly((current) => {
      const next = new Map(current);
      next.set(provider, enabled);
      return next;
    });
  const isOnlyEnabled = (provider: string) => enabledOnly().get(provider) === true;
  const [adding, setAdding] = createSignal(false);
  const [armedRemove, setArmedRemove] = createSignal<string | null>(null);
  const [openProvider, setOpenProvider] = createSignal<string | null>(null);
  const toggleOpenProvider = (provider: string | null) => {
    if (provider !== null && !enabledOnly().has(provider)) {
      const list = modelsOf(provider);
      const active = list.filter((model) => modelEnabled(model)).length;
      toggleEnabledOnly(provider, active > 0 && active < list.length);
    }
    setOpenProvider(provider);
  };
  const [note, setNote] = createSignal<string | null>(null);

  const personalProviders = createMemo(() =>
    props.providers.filter((provider) => provider.scope === "personal"),
  );
  const modelsOf = (providerId: string) =>
    props.models.filter((model) => model.provider === providerId);

  async function refresh(providerId: string) {
    if (props.busy) return false;
    setNote(null);
    const outcome = await props.onRefresh(providerId);
    if (outcome === "endpoint") setNote(t("settings.providers.refreshed"));
    else if (outcome === "metadata") setNote(t("settings.providers.refreshed.metadata"));
    return outcome;
  }

  async function remove(providerId: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRemove(providerId)) {
      setArmedRemove(null);
      setNote(t("settings.providers.removed"));
    }
  }

  const content = () => (
    <>
      <Show when={!props.embedded}>
        <div class="model-head">
          <h2 class="settings-section__title">{t("settings.section.personal-models")}</h2>
        </div>
      </Show>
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
            disabled={props.busy || props.providersStatus === "loading"}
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
        <ConnectedProviderCards
          providers={personalProviders()}
          vendors={props.vendors}
          admin
          busy={props.busy}
          maintain={props.allowPersonalProviders}
          openProvider={openProvider()}
          onToggleProvider={toggleOpenProvider}
          armedRemove={armedRemove()}
          onArmRemove={setArmedRemove}
          onCancelRemove={() => setArmedRemove(null)}
          onRemove={remove}
          onRefresh={refresh}
          onTest={props.onTest}
          onAddModels={props.onAddModels}
          onRemoveModel={props.onRemoveModel}
          onSetModelsEnabled={props.onSetModelsEnabled}
          onTestProvider={props.onTestProvider}
          onEdit={props.onEdit}
          onSet={props.onSet}
          onReset={props.onReset}
          modelsFor={(id) => modelsOf(id)}
          totalFor={(id) => modelsOf(id).length}
          enabledFor={(id) => modelsOf(id).filter((model) => modelEnabled(model)).length}
          onlyEnabledFor={isOnlyEnabled}
          onToggleOnlyEnabled={toggleEnabledOnly}
        />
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
              personal
              failure={props.failure}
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
              onTestProvider={props.onTestProvider}
              onCancel={() => setAdding(false)}
              submitLabel={t("setup.connect")}
            />
          </div>
        </Show>
      </Show>
    </>
  );

  return (
    <Show when={props.shown}>
      <Show
        when={!props.embedded}
        fallback={<div class="settings-section settings-models">{content()}</div>}
      >
        <section
          class="settings-section settings-models"
          aria-label={t("settings.section.personal-models")}
        >
          {content()}
        </section>
      </Show>
    </Show>
  );
}
