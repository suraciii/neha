import { createMemo, createSignal, Show } from "solid-js";
import type {
  CatalogPreview,
  CatalogVendor,
  Model,
  ModelDeclaration,
  ModelOverrideField,
  ModelOverrides,
  ModelSetEnabledResult,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTest,
  ProviderTestResult,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { modelEnabled } from "@/shared/lib/modelPresentation";
import Icon from "@/shared/ui/Icon";
import ProviderConnectForm, { type CustomProviderInput } from "@/shared/ui/ProviderConnectForm";
import type { ProviderEditChanges, ProviderEditOutcome } from "../../model/settings";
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
  onEdit: (
    provider: string,
    changes: { enabled?: boolean; name?: string; base_url?: string; protocol?: ProviderProtocol },
  ) => Promise<boolean>;
  onSave: (provider: string, changes: ProviderEditChanges) => Promise<ProviderEditOutcome>;
  onChangeModels: (
    provider: string,
    changes: { add_models?: ModelDeclaration[]; remove_models?: string[] },
  ) => Promise<string | null>;
  onSetModelsEnabled: (
    provider: string,
    models: string[],
    enabled: boolean,
  ) => Promise<ModelSetEnabledResult | null>;
  onTest: (input: ProviderTest) => Promise<ProviderTestResult>;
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
  const [adding, setAdding] = createSignal(false);
  const [armedRemove, setArmedRemove] = createSignal<string | null>(null);
  const [openProvider, setOpenProvider] = createSignal<string | null>(null);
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

  async function remove(providerId: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRemove(providerId)) {
      setArmedRemove(null);
      setNote(t("settings.providers.removed"));
    }
  }

  return (
    <Show when={props.shown}>
      <section
        class="settings-section settings-models"
        aria-label={t("settings.section.personal-models")}
      >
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
            onToggleProvider={setOpenProvider}
            armedRemove={armedRemove()}
            onArmRemove={setArmedRemove}
            onCancelRemove={() => setArmedRemove(null)}
            onRemove={remove}
            onRefresh={refresh}
            onEdit={props.onEdit}
            onSave={props.onSave}
            onChangeModels={props.onChangeModels}
            onSetModelsEnabled={props.onSetModelsEnabled}
            onTest={props.onTest}
            onNote={setNote}
            onSet={props.onSet}
            onReset={props.onReset}
            modelsFor={(id) => modelsOf(id)}
            totalFor={(id) => modelsOf(id).length}
            enabledFor={(id) => modelsOf(id).filter((model) => modelEnabled(model)).length}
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
                onTest={props.onTest}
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
